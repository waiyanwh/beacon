//! tus 1.0 server (core + creation + termination).
//! The size of the .part file on disk is the single source of truth for the offset,
//! so a crash or dropped connection can never make client and server disagree.

use std::path::PathBuf;

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use futures_util::StreamExt;
use rusqlite::OptionalExtension;
use tokio::io::AsyncWriteExt;

use crate::app::{now, AppResult, AppState};
use crate::media;

const TUS_VERSION: &str = "1.0.0";

fn tus_headers(mut res: Response) -> Response {
    let h = res.headers_mut();
    h.insert("tus-resumable", HeaderValue::from_static(TUS_VERSION));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res
}

fn err(status: StatusCode, msg: impl Into<String>) -> Response {
    tus_headers((status, msg.into()).into_response())
}

fn hdr_u64(h: &HeaderMap, k: &str) -> Option<u64> {
    h.get(k)?.to_str().ok()?.trim().parse().ok()
}

fn parse_metadata(h: &HeaderMap) -> std::collections::HashMap<String, String> {
    let mut out = std::collections::HashMap::new();
    if let Some(v) = h.get("upload-metadata").and_then(|v| v.to_str().ok()) {
        for pair in v.split(',') {
            let mut it = pair.trim().splitn(2, ' ');
            let k = it.next().unwrap_or("").to_string();
            let val = it
                .next()
                .and_then(|b| base64::engine::general_purpose::STANDARD.decode(b.trim()).ok())
                .and_then(|b| String::from_utf8(b).ok())
                .unwrap_or_default();
            if !k.is_empty() {
                out.insert(k, val);
            }
        }
    }
    out
}

pub fn free_disk(path: &std::path::Path) -> Option<u64> {
    use std::ffi::CString;
    let c = CString::new(path.to_str()?).ok()?;
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::statvfs(c.as_ptr(), &mut s) };
    (rc == 0).then(|| s.f_bavail as u64 * s.f_frsize as u64)
}

fn part_path(st: &AppState, id: &str) -> PathBuf {
    st.cfg.tmp_dir().join(format!("{id}.part"))
}

fn valid_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

pub async fn options() -> Response {
    let mut res = tus_headers(StatusCode::NO_CONTENT.into_response());
    let h = res.headers_mut();
    h.insert("tus-version", HeaderValue::from_static(TUS_VERSION));
    h.insert("tus-extension", HeaderValue::from_static("creation,termination"));
    res
}

const ALLOWED_EXT: &[&str] = &["mp4", "mov", "m4v", "webm", "mkv", "jpg", "jpeg", "png", "webp"];

pub async fn create(State(st): State<AppState>, headers: HeaderMap) -> AppResult<Response> {
    let Some(len) = hdr_u64(&headers, "upload-length") else {
        return Ok(err(StatusCode::BAD_REQUEST, "Upload-Length required"));
    };
    let meta = parse_metadata(&headers);
    let filename = meta
        .get("filename")
        .or_else(|| meta.get("name"))
        .cloned()
        .unwrap_or_else(|| "upload".into());
    let filename: String = filename.chars().filter(|c| !c.is_control()).take(200).collect();
    let ext = filename.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    if !ALLOWED_EXT.contains(&ext.as_str()) {
        return Ok(err(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            format!("Only videos (mp4, mov, webm, mkv) and images (jpg, png, webp) are supported, not .{ext}"),
        ));
    }
    if len == 0 {
        return Ok(err(StatusCode::BAD_REQUEST, "File is empty"));
    }

    let free = free_disk(&st.cfg.data_dir).unwrap_or(u64::MAX);
    if len.saturating_add(st.cfg.disk_reserve_bytes) > free {
        return Ok(err(
            StatusCode::INSUFFICIENT_STORAGE,
            format!(
                "Not enough disk space on the server: file is {}, free is {} (keeping {} spare).",
                crate::app::filesize(len as i64),
                crate::app::filesize(free as i64),
                crate::app::filesize(st.cfg.disk_reserve_bytes as i64)
            ),
        ));
    }

    let id = crate::app::random_hex(16);
    let path = part_path(&st, &id);
    tokio::fs::File::create(&path).await?;
    let (id2, path2, t) = (id.clone(), path.to_string_lossy().to_string(), now());
    st.db
        .call(move |c| {
            c.execute(
                "INSERT INTO media(id,filename,path,size,state,created_at,updated_at) VALUES(?1,?2,?3,?4,'uploading',?5,?5)",
                rusqlite::params![id2, filename, path2, len as i64, t],
            )?;
            Ok(())
        })
        .await?;

    let mut res = tus_headers(StatusCode::CREATED.into_response());
    res.headers_mut().insert(header::LOCATION, format!("/api/uploads/{id}").parse().unwrap());
    res.headers_mut().insert("upload-offset", HeaderValue::from_static("0"));
    Ok(res)
}

async fn upload_row(st: &AppState, id: &str) -> anyhow::Result<Option<(u64, String)>> {
    let id = id.to_string();
    st.db
        .call(move |c| {
            Ok(c.query_row("SELECT size, state FROM media WHERE id=?1", [id], |r| {
                Ok((r.get::<_, i64>(0)? as u64, r.get::<_, String>(1)?))
            })
            .optional()?)
        })
        .await
}

pub async fn head(State(st): State<AppState>, Path(id): Path<String>) -> AppResult<Response> {
    if !valid_id(&id) {
        return Ok(err(StatusCode::NOT_FOUND, ""));
    }
    let Some((len, state)) = upload_row(&st, &id).await? else {
        return Ok(err(StatusCode::NOT_FOUND, ""));
    };
    let offset = if state == "uploading" {
        match tokio::fs::metadata(part_path(&st, &id)).await {
            Ok(m) => m.len(),
            Err(_) => return Ok(err(StatusCode::GONE, "")),
        }
    } else if state == "ready" {
        len
    } else {
        return Ok(err(StatusCode::GONE, ""));
    };
    let mut res = tus_headers(StatusCode::OK.into_response());
    res.headers_mut().insert("upload-offset", offset.into());
    res.headers_mut().insert("upload-length", len.into());
    Ok(res)
}

struct LockGuard {
    st: AppState,
    id: String,
}
impl Drop for LockGuard {
    fn drop(&mut self) {
        let st = self.st.clone();
        let id = std::mem::take(&mut self.id);
        tokio::spawn(async move {
            st.upload_locks.lock().await.remove(&id);
        });
    }
}

pub async fn patch(
    State(st): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> AppResult<Response> {
    if !valid_id(&id) {
        return Ok(err(StatusCode::NOT_FOUND, ""));
    }
    if headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()) != Some("application/offset+octet-stream") {
        return Ok(err(StatusCode::UNSUPPORTED_MEDIA_TYPE, "Content-Type must be application/offset+octet-stream"));
    }
    let Some(client_offset) = hdr_u64(&headers, "upload-offset") else {
        return Ok(err(StatusCode::BAD_REQUEST, "Upload-Offset required"));
    };
    let Some((len, state)) = upload_row(&st, &id).await? else {
        return Ok(err(StatusCode::NOT_FOUND, ""));
    };
    if state != "uploading" {
        return Ok(err(StatusCode::GONE, "Upload already finished"));
    }

    // One writer per upload; tus clients retry on 423.
    {
        let mut locks = st.upload_locks.lock().await;
        if !locks.insert(id.clone()) {
            return Ok(err(StatusCode::LOCKED, "Upload busy"));
        }
    }
    let _guard = LockGuard { st: st.clone(), id: id.clone() };

    let path = part_path(&st, &id);
    let on_disk = match tokio::fs::metadata(&path).await {
        Ok(m) => m.len(),
        Err(_) => return Ok(err(StatusCode::GONE, "Upload data missing")),
    };
    if on_disk != client_offset {
        return Ok(err(StatusCode::CONFLICT, format!("Offset mismatch: server has {on_disk}")));
    }

    let mut file = tokio::fs::OpenOptions::new().append(true).open(&path).await?;
    let mut written: u64 = 0;
    let mut stream = body.into_data_stream();
    let mut failed = None;
    while let Some(chunk) = stream.next().await {
        match chunk {
            Ok(bytes) => {
                if on_disk + written + bytes.len() as u64 > len {
                    failed = Some(err(StatusCode::PAYLOAD_TOO_LARGE, "More data than Upload-Length"));
                    break;
                }
                if written + bytes.len() as u64 > st.cfg.max_patch_bytes {
                    failed = Some(err(StatusCode::PAYLOAD_TOO_LARGE, "Chunk too large"));
                    break;
                }
                file.write_all(&bytes).await?;
                written += bytes.len() as u64;
            }
            Err(e) => {
                // Client went away mid-chunk. Keep what arrived; HEAD reports it.
                tracing::info!("upload {id}: connection dropped after {written} bytes: {e}");
                break;
            }
        }
    }
    file.flush().await?;
    let offset = on_disk + written;
    if let Some(r) = failed {
        // Roll back this PATCH so the file never holds bytes past Upload-Length.
        file.set_len(on_disk).await?;
        return Ok(r);
    }
    file.sync_data().await?;
    drop(file);

    if offset == len {
        media::finalize_upload(&st, &id).await?;
    }

    let mut res = tus_headers(StatusCode::NO_CONTENT.into_response());
    res.headers_mut().insert("upload-offset", offset.into());
    Ok(res)
}

pub async fn delete(State(st): State<AppState>, Path(id): Path<String>) -> AppResult<Response> {
    if !valid_id(&id) {
        return Ok(err(StatusCode::NOT_FOUND, ""));
    }
    let id2 = id.clone();
    let was = st
        .db
        .call(move |c| {
            Ok(c.execute("DELETE FROM media WHERE id=?1 AND state='uploading'", [id2])? > 0)
        })
        .await?;
    if was {
        let _ = tokio::fs::remove_file(part_path(&st, &id)).await;
    }
    Ok(tus_headers(StatusCode::NO_CONTENT.into_response()))
}
