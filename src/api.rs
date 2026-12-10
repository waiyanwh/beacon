//! API keys (for agents / MCP) and the bearer-authenticated upload endpoints.
//!
//! PUT  /api/v1/media?filename=clip.mp4   raw body → media id (curl -T file)
//! POST /api/v1/media/import {"url": ...} server downloads the file itself

use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use futures_util::StreamExt;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::io::AsyncWriteExt;

use crate::app::{now, random_hex, sha256_hex, AppResult, AppState};

pub const KEY_PREFIX: &str = "pk_";

fn unauthorized(msg: &str) -> Response {
    (StatusCode::UNAUTHORIZED, [(header::WWW_AUTHENTICATE, "Bearer")], Json(json!({ "error": msg }))).into_response()
}

/// Checks `Authorization: Bearer pk_…` against stored key hashes.
pub async fn check_bearer(st: &AppState, headers: &HeaderMap) -> Result<(), Response> {
    let Some(tok) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer ").or_else(|| v.strip_prefix("bearer ")))
        .map(|s| s.trim().to_string())
    else {
        return Err(unauthorized("Missing API key. Create one in Beacon → Settings → API keys, then send Authorization: Bearer <key>."));
    };
    let h = sha256_hex(&tok);
    let ok = st
        .db
        .call(move |c| Ok(c.execute("UPDATE api_keys SET last_used_at=?2 WHERE key_hash=?1", rusqlite::params![h, now()])? > 0))
        .await
        .unwrap_or(false);
    if ok {
        Ok(())
    } else {
        Err(unauthorized("Invalid API key."))
    }
}

#[derive(serde::Serialize)]
pub struct ApiKey {
    pub id: i64,
    pub name: String,
    pub prefix: String,
    pub created_at: i64,
    pub last_used_at: Option<i64>,
}

pub async fn list_keys(st: &AppState) -> anyhow::Result<Vec<ApiKey>> {
    st.db
        .call(|c| {
            let mut s = c.prepare("SELECT id,name,prefix,created_at,last_used_at FROM api_keys ORDER BY id DESC")?;
            let rows = s
                .query_map([], |r| Ok(ApiKey { id: r.get(0)?, name: r.get(1)?, prefix: r.get(2)?, created_at: r.get(3)?, last_used_at: r.get(4)? }))?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(rows)
        })
        .await
}

#[derive(Deserialize)]
pub struct NewKey {
    name: String,
}

/// Settings → create key. The key is shown exactly once.
pub async fn create_key(State(st): State<AppState>, axum::Form(f): axum::Form<NewKey>) -> AppResult<Response> {
    let name = f.name.trim().chars().take(60).collect::<String>();
    let name = if name.is_empty() { "Agent".to_string() } else { name };
    let key = format!("{KEY_PREFIX}{}", random_hex(24));
    let (h, prefix) = (sha256_hex(&key), key[..10].to_string());
    let n2 = name.clone();
    st.db
        .call(move |c| {
            c.execute("INSERT INTO api_keys(name,key_hash,prefix,created_at) VALUES(?1,?2,?3,?4)", rusqlite::params![n2, h, prefix, now()])?;
            Ok(())
        })
        .await?;
    let html = st.render("api_key_new.html", json!({ "key": key, "name": name, "base_url": st.cfg.base_url }))?;
    Ok(([("HX-Trigger", "keys-changed")], html).into_response())
}

pub async fn delete_key(State(st): State<AppState>, Path(id): Path<i64>) -> AppResult<Response> {
    st.db
        .call(move |c| {
            c.execute("DELETE FROM api_keys WHERE id=?1", [id])?;
            Ok(())
        })
        .await?;
    Ok(([("HX-Refresh", "true")], "").into_response())
}

pub const SKILL_MD: &str = include_str!("../skill/beacon/SKILL.md");

/// The MCP page (left-panel icon): keys, connection commands, tool list.
pub async fn page(State(st): State<AppState>) -> AppResult<Response> {
    let tools: Vec<Value> = crate::mcp::tools()
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .map(|t| json!({ "name": t["name"], "title": t["title"], "description": t["description"], "write": t["annotations"]["readOnlyHint"] != true }))
        .collect();
    let keys = list_keys(&st).await?;
    Ok(st.render("agent.html", json!({ "page": "agent", "keys": keys, "base_url": st.cfg.base_url, "tools": tools }))?.into_response())
}

/// The agent skill, for agents other than this machine's Claude Code.
pub async fn skill() -> Response {
    (
        [(header::CONTENT_TYPE, "text/markdown; charset=utf-8"), (header::CONTENT_DISPOSITION, "attachment; filename=\"SKILL.md\"")],
        SKILL_MD,
    )
        .into_response()
}

// ---------- media ingest shared by the HTTP API and MCP ----------

async fn new_media_row(st: &AppState, filename: &str, size: i64) -> anyhow::Result<(String, std::path::PathBuf)> {
    let ext = filename.rsplit('.').next().unwrap_or("").to_lowercase();
    anyhow::ensure!(
        ["mp4", "mov", "m4v", "webm", "mkv", "jpg", "jpeg", "png", "webp"].contains(&ext.as_str()),
        "Only videos (mp4, mov, webm, mkv) and images (jpg, png, webp) are supported; the file name must end with one of those."
    );
    if size > 0 {
        let free = crate::tus::free_disk(&st.cfg.data_dir).unwrap_or(u64::MAX);
        anyhow::ensure!((size as u64).saturating_add(st.cfg.disk_reserve_bytes) <= free, "Not enough free disk space on the server for this file.");
    }
    let id = random_hex(16);
    let part = st.cfg.tmp_dir().join(format!("{id}.part"));
    let (id2, fname, p2, t) = (id.clone(), filename.to_string(), part.to_string_lossy().to_string(), now());
    st.db
        .call(move |c| {
            c.execute(
                "INSERT INTO media(id,filename,path,size,state,created_at,updated_at) VALUES(?1,?2,?3,?4,'uploading',?5,?5)",
                rusqlite::params![id2, fname, p2, size, t],
            )?;
            Ok(())
        })
        .await?;
    Ok((id, part))
}

async fn fail_media(st: &AppState, id: &str, msg: String) {
    let _ = tokio::fs::remove_file(st.cfg.tmp_dir().join(format!("{id}.part"))).await;
    let id = id.to_string();
    let _ = st
        .db
        .call(move |c| {
            c.execute("UPDATE media SET state='failed', error=?2, updated_at=?3 WHERE id=?1", rusqlite::params![id, msg, now()])?;
            Ok(())
        })
        .await;
}

async fn finish_media(st: &AppState, id: &str, written: u64) -> anyhow::Result<()> {
    let id2 = id.to_string();
    st.db
        .call(move |c| {
            c.execute("UPDATE media SET size=?2 WHERE id=?1", rusqlite::params![id2, written as i64])?;
            Ok(())
        })
        .await?;
    crate::media::finalize_upload(st, id).await
}

/// Stream a byte stream into a new media item. Returns the media id.
async fn ingest<S, E>(st: &AppState, filename: &str, size_hint: i64, mut body: S) -> anyhow::Result<String>
where
    S: futures_util::Stream<Item = Result<bytes::Bytes, E>> + Unpin,
    E: std::fmt::Display,
{
    let (id, part) = new_media_row(st, filename, size_hint).await?;
    let res: anyhow::Result<u64> = async {
        let mut f = tokio::fs::File::create(&part).await?;
        let mut n = 0u64;
        while let Some(chunk) = body.next().await {
            let chunk = chunk.map_err(|e| anyhow::anyhow!("transfer interrupted: {e}"))?;
            n += chunk.len() as u64;
            f.write_all(&chunk).await?;
        }
        f.flush().await?;
        anyhow::ensure!(n > 0, "the file is empty");
        Ok(n)
    }
    .await;
    match res {
        Ok(n) => {
            finish_media(st, &id, n).await?;
            Ok(id)
        }
        Err(e) => {
            fail_media(st, &id, format!("{e:#}")).await;
            Err(e)
        }
    }
}

/// Starts a background download of `url` into the media library; returns the media id at once.
pub async fn import_url(st: &AppState, url: &str, filename: Option<&str>) -> anyhow::Result<String> {
    anyhow::ensure!(url.starts_with("https://") || url.starts_with("http://"), "url must start with http:// or https://");
    let guessed = url.split(['?', '#']).next().unwrap_or("").rsplit('/').next().unwrap_or("").to_string();
    let filename = filename.map(String::from).filter(|s| !s.is_empty()).unwrap_or(guessed);
    let res = st.http.get(url).timeout(std::time::Duration::from_secs(6 * 3600)).send().await?;
    anyhow::ensure!(res.status().is_success(), "download failed: HTTP {}", res.status());
    // No extension in the URL? Use the content type.
    let filename = if filename.contains('.') {
        filename
    } else {
        let ct = res.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("");
        let ext = match ct {
            c if c.contains("mp4") => "mp4",
            c if c.contains("quicktime") => "mov",
            c if c.contains("webm") => "webm",
            c if c.contains("png") => "png",
            c if c.contains("webp") => "webp",
            c if c.contains("jpeg") => "jpg",
            _ => "mp4",
        };
        format!("{}.{ext}", if filename.is_empty() { "import" } else { &filename })
    };
    let size = res.content_length().map(|n| n as i64).unwrap_or(0);
    let (id, part) = new_media_row(st, &filename, size).await?;
    let st2 = st.clone();
    let id2 = id.clone();
    tokio::spawn(async move {
        let r: anyhow::Result<u64> = async {
            let mut f = tokio::fs::File::create(&part).await?;
            let mut s = res.bytes_stream();
            let mut n = 0u64;
            while let Some(c) = s.next().await {
                let c = c?;
                n += c.len() as u64;
                f.write_all(&c).await?;
            }
            f.flush().await?;
            anyhow::ensure!(n > 0, "the download was empty");
            Ok(n)
        }
        .await;
        match r {
            Ok(n) => {
                if let Err(e) = finish_media(&st2, &id2, n).await {
                    fail_media(&st2, &id2, format!("{e:#}")).await;
                }
            }
            Err(e) => fail_media(&st2, &id2, format!("download failed: {e:#}")).await,
        }
    });
    Ok(id)
}

pub async fn media_json(st: &AppState, id: &str) -> anyhow::Result<Value> {
    let m = crate::media::get(st, id).await?.ok_or_else(|| anyhow::anyhow!("no media with id {id}"))?;
    Ok(json!({
        "media_id": m.id, "filename": m.filename, "state": m.state, "kind": m.kind, "size_bytes": m.size,
        "duration_seconds": m.duration, "width": m.width, "height": m.height, "error": m.error,
    }))
}

#[derive(Deserialize)]
pub struct UploadQuery {
    filename: Option<String>,
}

/// PUT /api/v1/media?filename=clip.mp4 with the raw file as the body.
pub async fn upload(State(st): State<AppState>, headers: HeaderMap, Query(q): Query<UploadQuery>, body: Body) -> Response {
    if let Err(r) = check_bearer(&st, &headers).await {
        return r;
    }
    let filename = q.filename.unwrap_or_default();
    let size = headers.get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()).and_then(|v| v.parse().ok()).unwrap_or(0);
    match ingest(&st, &filename, size, body.into_data_stream()).await {
        Ok(id) => {
            // Ready as soon as finalize ran; probing (duration/size) continues in the background.
            let v = media_json(&st, &id).await.unwrap_or(json!({ "media_id": id }));
            (StatusCode::CREATED, Json(v)).into_response()
        }
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": format!("{e:#}") }))).into_response(),
    }
}

#[derive(Deserialize)]
pub struct ImportBody {
    url: String,
    filename: Option<String>,
}

pub async fn import(State(st): State<AppState>, headers: HeaderMap, Json(b): Json<ImportBody>) -> Response {
    if let Err(r) = check_bearer(&st, &headers).await {
        return r;
    }
    match import_url(&st, &b.url, b.filename.as_deref()).await {
        Ok(id) => (StatusCode::ACCEPTED, Json(json!({ "media_id": id, "state": "uploading" }))).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": format!("{e:#}") }))).into_response(),
    }
}

pub async fn get_media(State(st): State<AppState>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    if let Err(r) = check_bearer(&st, &headers).await {
        return r;
    }
    match media_json(&st, &id).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => (StatusCode::NOT_FOUND, Json(json!({ "error": e.to_string() }))).into_response(),
    }
}
