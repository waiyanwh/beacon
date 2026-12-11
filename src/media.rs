use std::path::{Path as FsPath, PathBuf};

use axum::extract::{Path, Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use rusqlite::OptionalExtension;
use serde::Serialize;
use serde_json::json;
use tokio::io::AsyncReadExt;
use tower::ServiceExt;

use crate::app::{is_htmx, now, AppError, AppResult, AppState};

#[derive(Serialize, Clone, Debug)]
pub struct Media {
    pub id: String,
    pub filename: String,
    pub path: String,
    pub size: i64,
    pub mime: Option<String>,
    pub kind: String,
    pub duration: Option<f64>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub has_thumb: bool,
    pub state: String,
    pub error: Option<String>,
    pub created_at: i64,
    pub in_use: i64,
}

const COLS: &str = "m.id,m.filename,m.path,m.size,m.mime,m.kind,m.duration,m.width,m.height,m.thumb_path,m.state,m.error,m.created_at,
  (SELECT COUNT(*) FROM posts p WHERE p.media_id=m.id OR p.thumbnail_media_id=m.id)";

fn row(r: &rusqlite::Row) -> rusqlite::Result<Media> {
    Ok(Media {
        id: r.get(0)?,
        filename: r.get(1)?,
        path: r.get(2)?,
        size: r.get(3)?,
        mime: r.get(4)?,
        kind: r.get(5)?,
        duration: r.get(6)?,
        width: r.get(7)?,
        height: r.get(8)?,
        has_thumb: r.get::<_, Option<String>>(9)?.is_some(),
        state: r.get(10)?,
        error: r.get(11)?,
        created_at: r.get(12)?,
        in_use: r.get(13)?,
    })
}

pub async fn get(st: &AppState, id: &str) -> anyhow::Result<Option<Media>> {
    let id = id.to_string();
    st.db
        .call(move |c| {
            Ok(c.query_row(&format!("SELECT {COLS} FROM media m WHERE m.id=?1"), [id], row)
                .optional()?)
        })
        .await
}

pub async fn list(st: &AppState, kind: Option<&str>) -> anyhow::Result<Vec<Media>> {
    let kind = kind.map(|s| s.to_string());
    st.db
        .call(move |c| {
            let mut stmt = c.prepare(&format!(
                "SELECT {COLS} FROM media m WHERE m.state IN ('ready','failed') AND (?1 IS NULL OR m.kind=?1) ORDER BY m.created_at DESC LIMIT 500"
            ))?;
            let v = stmt.query_map([kind], row)?.collect::<Result<Vec<_>, _>>()?;
            Ok(v)
        })
        .await
}

/// Called when the last byte of a tus upload lands.
pub async fn finalize_upload(st: &AppState, id: &str) -> anyhow::Result<()> {
    let part = st.cfg.tmp_dir().join(format!("{id}.part"));
    let mut head = vec![0u8; 8192];
    let n = {
        let mut f = tokio::fs::File::open(&part).await?;
        f.read(&mut head).await?
    };
    head.truncate(n);
    let detected = infer::get(&head);
    let (mime, ext, kind) = match detected.map(|t| t.mime_type()) {
        Some("video/mp4") => ("video/mp4", "mp4", "video"),
        Some("video/quicktime") => ("video/quicktime", "mov", "video"),
        Some("video/x-m4v") => ("video/mp4", "mp4", "video"),
        Some("video/webm") => ("video/webm", "webm", "video"),
        Some("video/x-matroska") => ("video/x-matroska", "mkv", "video"),
        Some("image/jpeg") => ("image/jpeg", "jpg", "image"),
        Some("image/png") => ("image/png", "png", "image"),
        Some("image/webp") => ("image/webp", "webp", "image"),
        other => {
            let msg = format!(
                "Not a supported video or image (detected: {}).",
                other.unwrap_or("unknown")
            );
            let _ = tokio::fs::remove_file(&part).await;
            let (id2, t) = (id.to_string(), now());
            st.db
                .call(move |c| {
                    c.execute(
                        "UPDATE media SET state='failed', error=?2, updated_at=?3 WHERE id=?1",
                        rusqlite::params![id2, msg, t],
                    )?;
                    Ok(())
                })
                .await?;
            return Ok(());
        }
    };

    let dest = st.cfg.media_dir().join(format!("{id}.{ext}"));
    tokio::fs::rename(&part, &dest).await?;
    let (id2, dest_s, t) = (id.to_string(), dest.to_string_lossy().to_string(), now());
    st.db
        .call(move |c| {
            c.execute(
                "UPDATE media SET state='ready', path=?2, mime=?3, kind=?4, updated_at=?5 WHERE id=?1",
                rusqlite::params![id2, dest_s, mime, kind, t],
            )?;
            Ok(())
        })
        .await?;

    let st2 = st.clone();
    let id = id.to_string();
    tokio::spawn(async move {
        if let Err(e) = enrich(&st2, &id, &dest, kind).await {
            tracing::warn!("media {id}: enrich failed: {e:#}");
        }
    });
    Ok(())
}

#[derive(Default)]
struct Probe {
    duration: Option<f64>,
    width: Option<i64>,
    height: Option<i64>,
}

async fn ffprobe(path: &FsPath) -> Option<Probe> {
    let out = tokio::process::Command::new("ffprobe")
        .args(["-v", "error", "-print_format", "json", "-show_format", "-show_streams"])
        .arg(path)
        .output()
        .await
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
    let mut p = Probe {
        duration: v["format"]["duration"].as_str().and_then(|s| s.parse().ok()),
        ..Default::default()
    };
    if let Some(s) = v["streams"]
        .as_array()
        .and_then(|a| a.iter().find(|s| s["codec_type"] == "video"))
    {
        p.width = s["width"].as_i64();
        p.height = s["height"].as_i64();
        // Phone videos store rotation as side data; swap so portrait reads as portrait.
        let rot = s["side_data_list"]
            .as_array()
            .and_then(|l| l.iter().find_map(|d| d["rotation"].as_i64()))
            .or_else(|| s["tags"]["rotate"].as_str().and_then(|r| r.parse().ok()))
            .unwrap_or(0);
        if rot.abs() == 90 || rot.abs() == 270 {
            std::mem::swap(&mut p.width, &mut p.height);
        }
    }
    Some(p)
}

/// Writes a small JPEG preview. `at` is the seek point for videos; pass None for
/// still images, where any seek makes ffmpeg skip the only frame and write nothing.
async fn make_thumb(src: &FsPath, dest: &FsPath, at: Option<f64>) -> bool {
    // Write beside the target and rename, so a reader never sees half a file.
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = dest.with_extension(format!("{n}.part.jpg"));
    let mut cmd = tokio::process::Command::new("ffmpeg");
    cmd.args(["-v", "error", "-y"]);
    if let Some(at) = at {
        cmd.args(["-ss", &format!("{at:.2}")]);
    }
    let ok = cmd
        .arg("-i")
        .arg(src)
        .args(["-frames:v", "1", "-update", "1", "-vf", "scale='min(640,iw)':-2", "-q:v", "4"])
        .arg(&tmp)
        .status()
        .await
        .map(|s| s.success())
        .unwrap_or(false);
    // ffmpeg can exit 0 without writing a frame, so trust the file, not the exit code.
    let written = ok && tokio::fs::metadata(&tmp).await.map(|m| m.len() > 0).unwrap_or(false);
    if written && tokio::fs::rename(&tmp, dest).await.is_ok() {
        return true;
    }
    let _ = tokio::fs::remove_file(&tmp).await;
    false
}

async fn sha256_file(path: PathBuf) -> anyhow::Result<String> {
    tokio::task::spawn_blocking(move || {
        use sha2::Digest;
        use std::io::Read;
        let mut f = std::fs::File::open(path)?;
        let mut h = sha2::Sha256::new();
        let mut buf = vec![0u8; 1 << 20];
        loop {
            let n = f.read(&mut buf)?;
            if n == 0 {
                break;
            }
            h.update(&buf[..n]);
        }
        Ok(hex::encode(h.finalize()))
    })
    .await?
}

async fn enrich(st: &AppState, id: &str, path: &FsPath, kind: &str) -> anyhow::Result<()> {
    let probe = ffprobe(path).await.unwrap_or_default();
    let thumb = st.cfg.thumb_dir().join(format!("{id}.jpg"));
    let at = (kind == "video").then(|| probe.duration.map(|d| (d / 3.0).min(2.0)).unwrap_or(0.0));
    let thumb_ok = make_thumb(path, &thumb, at).await;
    let (id2, t) = (id.to_string(), now());
    let thumb_s = thumb_ok.then(|| thumb.to_string_lossy().to_string());
    st.db
        .call(move |c| {
            c.execute(
                "UPDATE media SET duration=?2, width=?3, height=?4, thumb_path=?5, updated_at=?6 WHERE id=?1",
                rusqlite::params![id2, probe.duration, probe.width, probe.height, thumb_s, t],
            )?;
            Ok(())
        })
        .await?;
    let sum = sha256_file(path.to_path_buf()).await?;
    let id2 = id.to_string();
    st.db
        .call(move |c| {
            c.execute("UPDATE media SET sha256=?2 WHERE id=?1", rusqlite::params![id2, sum])?;
            Ok(())
        })
        .await?;
    Ok(())
}

// ---------- HTTP handlers ----------

pub async fn page(State(st): State<AppState>, headers: HeaderMap) -> AppResult<Response> {
    let items = list(&st, None).await?;
    let free = crate::tus::free_disk(&st.cfg.data_dir).unwrap_or(0) as i64;
    let used: i64 = items.iter().filter(|m| m.state == "ready").map(|m| m.size).sum();
    let tpl = if is_htmx(&headers) && headers.get("hx-target").is_some_and(|v| v == "media-grid") {
        "media_grid.html"
    } else {
        "media.html"
    };
    Ok(st
        .render(tpl, json!({ "page": "media", "items": items, "free": free, "used": used }))?
        .into_response())
}

/// Library picker used inside the post editor.
pub async fn picker(State(st): State<AppState>) -> AppResult<Response> {
    let items = list(&st, None).await?;
    Ok(st.render("media_picker.html", json!({ "items": items }))?.into_response())
}

#[derive(serde::Deserialize)]
pub struct CardQuery {
    role: Option<String>,
}

pub async fn card(
    State(st): State<AppState>,
    Path(id): Path<String>,
    axum::extract::Query(q): axum::extract::Query<CardQuery>,
) -> AppResult<Response> {
    let m = get(&st, &id).await?.ok_or_else(|| AppError::new(StatusCode::NOT_FOUND, "No such media"))?;
    let role = if q.role.as_deref() == Some("thumb") { "thumb" } else { "video" };
    // The main slot takes a video or a photo (photos only go to Facebook).
    if role == "thumb" && m.kind != "image" {
        return Err(AppError::new(StatusCode::BAD_REQUEST, "Thumbnails must be images (jpg or png)."));
    }
    Ok(st.render("media_card.html", json!({ "m": m, "role": role }))?.into_response())
}

pub async fn thumb(State(st): State<AppState>, Path(id): Path<String>, req: Request) -> AppResult<Response> {
    let Some(m) = get(&st, &id).await? else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let path = st.cfg.thumb_dir().join(format!("{}.jpg", m.id));
    let exists = tokio::fs::metadata(&path).await.map(|f| f.len() > 0).unwrap_or(false);
    // Rebuild a preview that is missing (older versions could record one that was never written).
    if !exists && m.has_thumb && m.state == "ready" {
        let at = (m.kind == "video").then(|| m.duration.map(|d| (d / 3.0).min(2.0)).unwrap_or(0.0));
        if !make_thumb(FsPath::new(&m.path), &path, at).await && m.kind == "image" {
            // Last resort for a photo: show the photo itself.
            return file(State(st), Path(id), req).await;
        }
    }
    let mut res = tower_http::services::ServeFile::new(&path).oneshot(req).await?.into_response();
    if res.status().is_success() {
        res.headers_mut().insert(
            axum::http::header::CACHE_CONTROL,
            axum::http::HeaderValue::from_static("private, max-age=300"),
        );
    }
    Ok(res)
}

/// Streams the original file with Range support (for previews in the browser).
pub async fn file(State(st): State<AppState>, Path(id): Path<String>, req: Request) -> AppResult<Response> {
    let m = get(&st, &id).await?.ok_or_else(|| AppError::new(StatusCode::NOT_FOUND, "No such media"))?;
    if m.state != "ready" {
        return Err(AppError::new(StatusCode::NOT_FOUND, "Not ready"));
    }
    let mut res = tower_http::services::ServeFile::new(&m.path).oneshot(req).await?.into_response();
    if let Some(mime) = m.mime.as_deref().and_then(|v| v.parse().ok()) {
        res.headers_mut().insert(axum::http::header::CONTENT_TYPE, mime);
    }
    Ok(res)
}

pub async fn delete(State(st): State<AppState>, Path(id): Path<String>) -> AppResult<Response> {
    let m = get(&st, &id).await?.ok_or_else(|| AppError::new(StatusCode::NOT_FOUND, "No such media"))?;
    let id2 = id.clone();
    let busy: i64 = st
        .db
        .call(move |c| {
            Ok(c.query_row(
                "SELECT COUNT(*) FROM post_targets t JOIN posts p ON p.id=t.post_id
                 WHERE (p.media_id=?1 OR p.thumbnail_media_id=?1)
                   AND t.state IN ('scheduled','uploading','publishing','processing')",
                [id2],
                |r| r.get(0),
            )?)
        })
        .await?;
    if busy > 0 {
        return Err(AppError::new(
            StatusCode::CONFLICT,
            "This file is used by a scheduled post. Delete or finish that post first.",
        ));
    }
    remove_files(&st, &m).await;
    st.db
        .call(move |c| {
            c.execute("DELETE FROM media WHERE id=?1", [id])?;
            Ok(())
        })
        .await?;
    Ok(([("hx-trigger", "media-changed")], "").into_response())
}

pub async fn remove_files(st: &AppState, m: &Media) {
    let _ = tokio::fs::remove_file(&m.path).await;
    let _ = tokio::fs::remove_file(st.cfg.thumb_dir().join(format!("{}.jpg", m.id))).await;
}
