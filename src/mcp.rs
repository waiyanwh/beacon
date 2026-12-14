//! MCP server (Streamable HTTP, JSON responses) at POST /mcp.
//! Auth: `Authorization: Bearer <API key>` from Settings → API keys.
//! Every write goes through the same validation as the web editor.

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{DateTime, FixedOffset, TimeZone, Utc};
use serde_json::{json, Value};

use crate::app::{now, AppState};

const PROTOCOLS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

pub async fn get() -> Response {
    // No server-initiated stream: plain request/response only.
    (StatusCode::METHOD_NOT_ALLOWED, [("Allow", "POST")], "").into_response()
}

pub async fn post(State(st): State<AppState>, headers: HeaderMap, body: String) -> Response {
    if let Err(r) = crate::api::check_bearer(&st, &headers).await {
        return r;
    }
    let msg: Value = match serde_json::from_str(&body) {
        Ok(v) => v,
        Err(e) => return Json(rpc_error(Value::Null, -32700, &format!("Parse error: {e}"))).into_response(),
    };
    if let Value::Array(batch) = msg {
        let mut out = vec![];
        for m in batch {
            if let Some(r) = handle(&st, m).await {
                out.push(r);
            }
        }
        return if out.is_empty() { StatusCode::ACCEPTED.into_response() } else { Json(Value::Array(out)).into_response() };
    }
    match handle(&st, msg).await {
        Some(r) => Json(r).into_response(),
        None => StatusCode::ACCEPTED.into_response(),
    }
}

fn rpc_error(id: Value, code: i64, msg: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": msg } })
}

async fn handle(st: &AppState, m: Value) -> Option<Value> {
    let id = m.get("id").cloned();
    let method = m["method"].as_str().unwrap_or("");
    // Notifications (no id) get no answer.
    let id = id?;
    let result = match method {
        "initialize" => {
            let asked = m["params"]["protocolVersion"].as_str().unwrap_or("");
            let v = if PROTOCOLS.contains(&asked) { asked } else { PROTOCOLS[1] };
            json!({
                "protocolVersion": v,
                "capabilities": { "tools": { "listChanged": false } },
                "serverInfo": { "name": "beacon", "title": "Beacon", "version": env!("CARGO_PKG_VERSION") },
                "instructions": INSTRUCTIONS,
            })
        }
        "ping" => json!({}),
        "tools/list" => json!({ "tools": tools() }),
        "tools/call" => {
            let name = m["params"]["name"].as_str().unwrap_or("");
            let args = m["params"]["arguments"].clone();
            let args = if args.is_null() { json!({}) } else { args };
            match call(st, name, &args).await {
                Ok(v) => json!({
                    "content": [{ "type": "text", "text": serde_json::to_string_pretty(&v).unwrap_or_default() }],
                    "structuredContent": if v.is_object() { v.clone() } else { json!({ "result": v }) },
                    "isError": false,
                }),
                Err(e) => json!({ "content": [{ "type": "text", "text": format!("Error: {e:#}") }], "isError": true }),
            }
        }
        "resources/list" => json!({ "resources": [] }),
        "prompts/list" => json!({ "prompts": [] }),
        _ => return Some(rpc_error(id, -32601, &format!("Method not found: {method}"))),
    };
    Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
}

const INSTRUCTIONS: &str = "Beacon schedules and publishes videos to YouTube, Facebook Pages, TikTok (TikTok goes to the creator's inbox) and Telegram channels or groups. \
Typical flow: list_channels → put the video in the library (import_media_from_url, or get_upload_url and PUT the file) → wait until get_media says state=ready → create_post → get_post to follow progress. \
Times are ISO 8601 with an offset, e.g. 2026-12-24T19:00:00+02:00. Posting is real: create_post with when=\"now\" publishes immediately; use when=\"draft\" if the user hasn't confirmed.";

pub fn tools() -> Value {
    let id_arr = json!({ "type": "array", "items": { "type": "integer" } });
    json!([
        {
            "name": "list_channels",
            "title": "List channels",
            "description": "Connected YouTube channels, Facebook Pages, TikTok accounts and Telegram channels or groups with their ids, status (ok / needs reconnect), whether they are disabled, and the customer (brand) each belongs to, if any.",
            "inputSchema": { "type": "object", "properties": {} },
            "annotations": { "readOnlyHint": true }
        },
        {
            "name": "list_media",
            "title": "List media",
            "description": "Files in the media library, newest first.",
            "inputSchema": { "type": "object", "properties": {
                "kind": { "type": "string", "enum": ["video", "image"] },
                "limit": { "type": "integer", "default": 30 }
            }},
            "annotations": { "readOnlyHint": true }
        },
        {
            "name": "get_media",
            "title": "Get media",
            "description": "State of one media item: uploading, ready or failed (with the error). Wait for ready before create_post.",
            "inputSchema": { "type": "object", "required": ["media_id"], "properties": { "media_id": { "type": "string" } } },
            "annotations": { "readOnlyHint": true }
        },
        {
            "name": "import_media_from_url",
            "title": "Import media from URL",
            "description": "Beacon downloads a video or image from an http(s) URL into the library (no size limit). Returns media_id right away with state=uploading; poll get_media until ready.",
            "inputSchema": { "type": "object", "required": ["url"], "properties": {
                "url": { "type": "string" },
                "filename": { "type": "string", "description": "Optional name ending in .mp4/.mov/.webm/.mkv/.jpg/.png/.webp" }
            }}
        },
        {
            "name": "get_upload_url",
            "title": "Get upload URL",
            "description": "How to upload a local file directly: a PUT URL plus a ready curl command. Use your own API key in the Authorization header. Through Cloudflare a single PUT is limited to 100 MB; for bigger local files use the LAN address or import_media_from_url.",
            "inputSchema": { "type": "object", "required": ["filename"], "properties": { "filename": { "type": "string" } } },
            "annotations": { "readOnlyHint": true }
        },
        {
            "name": "create_post",
            "title": "Create post",
            "description": "Create a post for one or more channels: publish now, schedule, or save as draft. YouTube and TikTok need a video; Facebook and Telegram also take a photo or text only. Telegram limits: video 50 MB, photo 10 MB, 1024 characters of text with media, 4096 without. Same checks as the editor; errors explain what to fix.",
            "inputSchema": { "type": "object", "required": ["when"], "properties": {
                "channel_ids": id_arr,
                "customer": { "type": "string", "description": "Instead of channel_ids: post to every ready channel of this customer (brand), by name as list_channels shows it" },
                "when": { "type": "string", "description": "\"now\", \"draft\", or an ISO 8601 time with offset like 2026-12-24T19:00:00+02:00" },
                "text": { "type": "string", "description": "Caption / description / post text" },
                "title": { "type": "string", "description": "YouTube title (max 100) and Facebook video title" },
                "media_id": { "type": "string" },
                "thumbnail_media_id": { "type": "string", "description": "YouTube custom thumbnail (image ≤ 2 MB)" },
                "per_channel": { "type": "array", "description": "Different text/title for specific channels", "items": { "type": "object", "required": ["channel_id"], "properties": {
                    "channel_id": { "type": "integer" }, "text": { "type": "string" }, "title": { "type": "string" } } } },
                "youtube": { "type": "object", "properties": {
                    "privacy": { "type": "string", "enum": ["public", "unlisted", "private"], "default": "public" },
                    "category": { "type": "string", "description": "YouTube category id, default 22 (People & Blogs)" },
                    "tags": { "type": "string", "description": "comma separated" },
                    "made_for_kids": { "type": "boolean" },
                    "notify_subscribers": { "type": "boolean", "default": true } } },
                "facebook": { "type": "object", "properties": {
                    "post_type": { "type": "string", "enum": ["post", "story"], "default": "post" },
                    "url": { "type": "string", "description": "Link card, text posts only" },
                    "video_title": { "type": "string" },
                    "made_with_ai": { "type": "boolean" },
                    "first_comment": { "type": "string", "description": "Comment the Page adds right after the post goes live (not for stories)" },
                    "background_preset_id": { "type": "string", "description": "Coloured background for text-only posts ≤ 130 chars (see list_facebook_backgrounds)" } } },
                "tiktok": { "type": "object", "properties": {
                    "mode": { "type": "string", "enum": ["inbox", "direct"], "default": "inbox" },
                    "privacy": { "type": "string", "enum": ["SELF_ONLY", "MUTUAL_FOLLOW_FRIENDS", "FOLLOWER_OF_CREATOR", "PUBLIC_TO_EVERYONE"] },
                    "allow_comments": { "type": "boolean", "default": true },
                    "allow_duet": { "type": "boolean", "default": true },
                    "allow_stitch": { "type": "boolean", "default": true } } }
            }},
            "annotations": { "destructiveHint": false, "openWorldHint": true }
        },
        {
            "name": "list_posts",
            "title": "List posts",
            "description": "Posts in a time range (default: 7 days ago to 30 days ahead) with per-channel state.",
            "inputSchema": { "type": "object", "properties": {
                "from": { "type": "string", "description": "ISO 8601" }, "to": { "type": "string", "description": "ISO 8601" },
                "status": { "type": "string", "enum": ["draft", "scheduled", "running", "published", "inbox", "error", "mixed"] }
            }},
            "annotations": { "readOnlyHint": true }
        },
        {
            "name": "get_post",
            "title": "Get post",
            "description": "One post with each channel's state (scheduled, uploading, processing, published, inbox_sent, failed, unknown), progress, error and public URL.",
            "inputSchema": { "type": "object", "required": ["post_id"], "properties": { "post_id": { "type": "integer" } } },
            "annotations": { "readOnlyHint": true }
        },
        {
            "name": "reschedule_post",
            "title": "Reschedule post",
            "description": "Move a scheduled, draft or failed post to a new time (only before it starts publishing). Drafts become scheduled, so this is also how to approve a draft.",
            "inputSchema": { "type": "object", "required": ["post_id", "when"], "properties": { "post_id": { "type": "integer" }, "when": { "type": "string", "description": "ISO 8601 with offset" } } }
        },
        {
            "name": "delete_post",
            "title": "Delete post",
            "description": "Delete a post from Beacon. Anything already published stays online.",
            "inputSchema": { "type": "object", "required": ["post_id"], "properties": { "post_id": { "type": "integer" } } },
            "annotations": { "destructiveHint": true }
        },
        {
            "name": "retry_target",
            "title": "Retry channel",
            "description": "Retry (or resume) a failed channel of a post. target_id comes from get_post.",
            "inputSchema": { "type": "object", "required": ["target_id"], "properties": { "target_id": { "type": "integer" } } }
        },
        {
            "name": "cancel_target",
            "title": "Cancel channel",
            "description": "Stop one channel of a post from publishing.",
            "inputSchema": { "type": "object", "required": ["target_id"], "properties": { "target_id": { "type": "integer" } } },
            "annotations": { "destructiveHint": true }
        },
        {
            "name": "mark_published",
            "title": "Mark published",
            "description": "Mark a channel as published by hand (e.g. after finishing a TikTok inbox video in the app).",
            "inputSchema": { "type": "object", "required": ["target_id"], "properties": { "target_id": { "type": "integer" } } }
        },
        {
            "name": "list_facebook_backgrounds",
            "title": "Facebook backgrounds",
            "description": "Background preset ids for short text-only Facebook posts.",
            "inputSchema": { "type": "object", "properties": {} },
            "annotations": { "readOnlyHint": true }
        },
        {
            "name": "get_analytics",
            "title": "Get analytics",
            "description": "Views, likes, comments and shares per published post, plus followers per channel over time.",
            "inputSchema": { "type": "object", "properties": {
                "channel_id": { "type": "integer", "description": "Only this channel" },
                "days": { "type": "integer", "default": 30, "description": "Look-back window" }
            }},
            "annotations": { "readOnlyHint": true }
        }
    ])
}

fn parse_when(s: &str) -> anyhow::Result<DateTime<FixedOffset>> {
    DateTime::parse_from_rfc3339(s.trim())
        .or_else(|_| DateTime::parse_from_str(s.trim(), "%Y-%m-%dT%H:%M%:z"))
        .map_err(|_| anyhow::anyhow!("'{s}' is not an ISO 8601 time with offset, e.g. 2026-12-24T19:00:00+02:00"))
}

fn s(v: &Value, k: &str) -> Option<String> {
    v.get(k).and_then(|x| match x {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    })
}

/// create_post may name a customer instead of channel ids: expand it to that customer's
/// channels that can post right now.
async fn with_customer_channels(st: &AppState, a: &Value) -> anyhow::Result<Value> {
    let Some(name) = s(a, "customer").filter(|n| !n.trim().is_empty()) else {
        return Ok(a.clone());
    };
    let given = a["channel_ids"].as_array().is_some_and(|v| !v.is_empty());
    anyhow::ensure!(!given, "Give channel_ids or customer, not both.");
    let cu = crate::customers::find(st, &name)
        .await?
        .ok_or_else(|| anyhow::anyhow!("No customer named \"{name}\". list_channels shows each channel's customer."))?;
    let ids: Vec<i64> = crate::accounts::list(st)
        .await?
        .iter()
        .filter(|c| c.customer_id == Some(cu.id) && !c.disabled && c.status == "ok")
        .map(|c| c.id)
        .collect();
    anyhow::ensure!(
        !ids.is_empty(),
        "Customer \"{}\" has no channels ready to post (all disabled or need reconnecting).",
        cu.name
    );
    let mut out = a.clone();
    out["channel_ids"] = json!(ids);
    Ok(out)
}

/// Translate MCP arguments into the editor's form fields, so validation is identical.
fn to_form(a: &Value) -> anyhow::Result<Vec<(String, String)>> {
    let mut f: Vec<(String, String)> = vec![];
    let mut push = |k: &str, v: String| f.push((k.to_string(), v));
    let when = s(a, "when").unwrap_or_default();
    match when.as_str() {
        "now" => push("action", "now".into()),
        "draft" | "" => push("action", "draft".into()),
        w => {
            let t = parse_when(w)?.with_timezone(&Utc);
            push("action", "schedule".into());
            push("tz", "0".into());
            push("scheduled_at", t.format("%Y-%m-%dT%H:%M").to_string());
        }
    }
    let ids = a["channel_ids"].as_array().cloned().unwrap_or_default();
    anyhow::ensure!(!ids.is_empty() || when == "draft", "channel_ids is empty; call list_channels for the ids");
    for id in &ids {
        push("accounts", id.as_i64().map(|n| n.to_string()).or_else(|| id.as_str().map(String::from)).unwrap_or_default());
    }
    push("title", s(a, "title").unwrap_or_default());
    push("caption", s(a, "text").unwrap_or_default());
    if let Some(m) = s(a, "media_id") {
        push("media_id", m);
    }
    if let Some(m) = s(a, "thumbnail_media_id") {
        push("thumbnail_media_id", m);
    }
    for pc in a["per_channel"].as_array().cloned().unwrap_or_default() {
        let cid = pc["channel_id"].as_i64().unwrap_or(0);
        if let Some(t) = s(&pc, "text") {
            push(&format!("caption_{cid}"), t);
        }
        if let Some(t) = s(&pc, "title") {
            push(&format!("title_{cid}"), t);
        }
    }
    let flag = |o: &Value, k: &str, default: bool| o.get(k).and_then(Value::as_bool).unwrap_or(default);
    let yt = &a["youtube"];
    push("yt_privacy", s(yt, "privacy").unwrap_or_else(|| "public".into()));
    push("yt_category", s(yt, "category").unwrap_or_else(|| "22".into()));
    push("yt_tags", s(yt, "tags").unwrap_or_default());
    if flag(yt, "made_for_kids", false) {
        push("yt_made_for_kids", "on".into());
    }
    if flag(yt, "notify_subscribers", true) {
        push("yt_notify", "on".into());
    }
    let fb = &a["facebook"];
    push("fb_post_type", s(fb, "post_type").unwrap_or_else(|| "post".into()));
    push("fb_url", s(fb, "url").unwrap_or_default());
    push("fb_title", s(fb, "video_title").unwrap_or_default());
    push("fb_bg", s(fb, "background_preset_id").unwrap_or_default());
    push("fb_first_comment", s(fb, "first_comment").unwrap_or_default());
    if flag(fb, "made_with_ai", false) {
        push("fb_ai", "on".into());
    }
    let tt = &a["tiktok"];
    push("tt_mode", s(tt, "mode").unwrap_or_else(|| "inbox".into()));
    push("tt_privacy", s(tt, "privacy").unwrap_or_else(|| "SELF_ONLY".into()));
    for (k, f2) in [("allow_comments", "tt_comments"), ("allow_duet", "tt_duet"), ("allow_stitch", "tt_stitch")] {
        if flag(tt, k, true) {
            push(f2, "on".into());
        }
    }
    Ok(f)
}

fn post_json(p: &crate::posts::PostView) -> Value {
    json!({
        "post_id": p.id,
        "title": p.title,
        "text": p.caption,
        "scheduled_at": p.scheduled_at.and_then(|t| Utc.timestamp_opt(t, 0).single()).map(|d| d.to_rfc3339()),
        "status": p.status,
        "media_id": p.media.as_ref().map(|m| m.id.clone()),
        "channels": p.targets.iter().map(|t| json!({
            "target_id": t.id,
            "channel_id": t.account_id,
            "channel": t.account_name,
            "platform": t.platform,
            "state": t.state,
            "uploaded_bytes": t.progress_bytes,
            "url": t.external_url,
            "error_or_warning": t.last_error,
            "published_at": t.published_at.and_then(|x| Utc.timestamp_opt(x, 0).single()).map(|d| d.to_rfc3339()),
            "next_retry_at": t.next_retry_at.and_then(|x| Utc.timestamp_opt(x, 0).single()).map(|d| d.to_rfc3339()),
        })).collect::<Vec<_>>(),
    })
}

async fn one_post(st: &AppState, id: i64) -> anyhow::Result<Value> {
    let utc = FixedOffset::east_opt(0).unwrap();
    let p = crate::posts::load_posts(st, i64::MIN, i64::MAX, utc, Some(id)).await?;
    let p = p.first().ok_or_else(|| anyhow::anyhow!("no post with id {id}"))?;
    Ok(post_json(p))
}

/// Run an existing web handler and turn its result into Ok/Err.
async fn run<F>(f: F) -> anyhow::Result<()>
where
    F: std::future::Future<Output = crate::app::AppResult<Response>>,
{
    match f.await {
        Ok(r) if r.status().is_success() || r.status().is_redirection() => Ok(()),
        Ok(r) => {
            let code = r.status();
            let b = axum::body::to_bytes(r.into_body(), 64 * 1024).await.unwrap_or_default();
            anyhow::bail!("{} ({code})", String::from_utf8_lossy(&b))
        }
        Err(e) => {
            let r = e.into_response();
            let code = r.status();
            let b = axum::body::to_bytes(r.into_body(), 64 * 1024).await.unwrap_or_default();
            anyhow::bail!("{} ({code})", String::from_utf8_lossy(&b))
        }
    }
}

async fn call(st: &AppState, name: &str, a: &Value) -> anyhow::Result<Value> {
    use axum::extract::{Path, State};
    match name {
        "list_channels" => {
            let list = crate::accounts::list(st).await?;
            Ok(json!({ "channels": list.iter().map(|c| json!({
                "channel_id": c.id, "platform": c.platform, "name": c.name, "username": c.username,
                "status": if c.status == "ok" { "ok".to_string() } else { format!("needs reconnect: {}", c.status_detail.clone().unwrap_or_default()) },
                "disabled": c.disabled,
                "customer": c.customer,
            })).collect::<Vec<_>>() }))
        }
        "list_media" => {
            let kind = s(a, "kind");
            let limit = a["limit"].as_u64().unwrap_or(30) as usize;
            let items = crate::media::list(st, None).await?;
            let v: Vec<Value> = items
                .iter()
                .filter(|m| m.state != "deleted" && kind.as_ref().is_none_or(|k| &m.kind == k))
                .take(limit)
                .map(|m| json!({ "media_id": m.id, "filename": m.filename, "kind": m.kind, "state": m.state, "size_bytes": m.size, "duration_seconds": m.duration, "width": m.width, "height": m.height }))
                .collect();
            Ok(json!({ "media": v }))
        }
        "get_media" => crate::api::media_json(st, &s(a, "media_id").unwrap_or_default()).await,
        "import_media_from_url" => {
            let id = crate::api::import_url(st, &s(a, "url").unwrap_or_default(), s(a, "filename").as_deref()).await?;
            Ok(json!({ "media_id": id, "state": "uploading", "next": "poll get_media until state is ready" }))
        }
        "get_upload_url" => {
            let fname = s(a, "filename").unwrap_or_else(|| "video.mp4".into());
            let url = format!("{}/api/v1/media?filename={}", st.cfg.base_url, urlencoding::encode(&fname));
            Ok(json!({
                "method": "PUT", "url": url,
                "headers": { "Authorization": "Bearer <your Beacon API key>" },
                "curl": format!("curl -sS -X PUT -H \"Authorization: Bearer $BEACON_API_KEY\" -T '{fname}' '{url}'"),
                "returns": "JSON with media_id",
            }))
        }
        "create_post" => {
            let a = &with_customer_channels(st, a).await?;
            let f = to_form(a)?;
            let d = crate::posts::parse_form(st, &f).await.map_err(|e| anyhow::anyhow!(e))?;
            let action = d.action.clone();
            let id = crate::posts::save(st, None, d).await?;
            st.wake.notify_one();
            let mut v = one_post(st, id).await?;
            v["note"] = json!(match action.as_str() {
                "now" => "Publishing now. Call get_post to follow progress.",
                "draft" => "Saved as draft (nothing will be published).",
                _ => "Scheduled.",
            });
            Ok(v)
        }
        "list_posts" => {
            let from = s(a, "from").map(|x| parse_when(&x).map(|d| d.timestamp())).transpose()?.unwrap_or(now() - 7 * 86400);
            let to = s(a, "to").map(|x| parse_when(&x).map(|d| d.timestamp())).transpose()?.unwrap_or(now() + 30 * 86400);
            let status = s(a, "status");
            let utc = FixedOffset::east_opt(0).unwrap();
            let posts = crate::posts::load_posts(st, from, to, utc, None).await?;
            let v: Vec<Value> = posts.iter().filter(|p| status.as_ref().is_none_or(|x| &p.status == x)).map(post_json).collect();
            Ok(json!({ "posts": v }))
        }
        "get_post" => one_post(st, a["post_id"].as_i64().unwrap_or(0)).await,
        "reschedule_post" => {
            let id = a["post_id"].as_i64().unwrap_or(0);
            let at = parse_when(&s(a, "when").unwrap_or_default())?.timestamp();
            crate::posts::reschedule(st, id, at, true).await.map_err(|e| anyhow::anyhow!(e))?;
            one_post(st, id).await
        }
        "delete_post" => {
            let id = a["post_id"].as_i64().unwrap_or(0);
            run(crate::posts::delete(State(st.clone()), Path(id))).await?;
            Ok(json!({ "deleted": id }))
        }
        "retry_target" | "cancel_target" | "mark_published" => {
            let id = a["target_id"].as_i64().unwrap_or(0);
            match name {
                "retry_target" => run(crate::posts::retry(State(st.clone()), Path(id))).await?,
                "cancel_target" => run(crate::posts::cancel(State(st.clone()), Path(id))).await?,
                _ => run(crate::posts::mark_done(State(st.clone()), Path(id))).await?,
            }
            let pid: i64 = st.db.call(move |c| Ok(c.query_row("SELECT post_id FROM post_targets WHERE id=?1", [id], |r| r.get(0))?)).await?;
            one_post(st, pid).await
        }
        "list_facebook_backgrounds" => Ok(json!({
            "max_chars": crate::platform::facebook::PRESET_MAX_CHARS,
            "presets": crate::platform::facebook::PRESETS.iter().map(|(id, n)| json!({ "id": id, "name": n })).collect::<Vec<_>>(),
        })),
        "get_analytics" => crate::analytics::summary(st, a["channel_id"].as_i64(), a["days"].as_i64().unwrap_or(30)).await,
        _ => anyhow::bail!("unknown tool {name}"),
    }
}
