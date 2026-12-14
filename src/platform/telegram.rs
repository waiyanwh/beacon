//! Telegram Bot API: text, photo and video posts to channels and groups.
//! One bot (TELEGRAM_BOT_TOKEN) posts to every connected chat. A chat is connected the way
//! Postiz does it: add the bot, send "/connect <code>" in the chat, Beacon reads it from getUpdates.
//! https://core.telegram.org/bots/api

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, bail};
use futures_util::StreamExt;
use serde_json::{json, Value};

use super::{Job, Outcome, PublishError};
use crate::accounts::{self, Account, Discovered};
use crate::app::{now, AppState};
use crate::config::TelegramBot;

pub const CLOUD: &str = "https://api.telegram.org";
const MB: u64 = 1024 * 1024;
pub const TEXT_MAX: usize = 4096;
pub const CAPTION_MAX: usize = 1024;
pub const PHOTO_MAX: u64 = 10 * MB;

const BAD_TOKEN: &str = "Telegram rejected the bot token. Check TELEGRAM_BOT_TOKEN in .env and restart Beacon.";
const LOST: &str = "Beacon sent this post to Telegram but got no clear answer, and Telegram offers no way to look a post up. \
Open the channel: if the post is there click Mark published, otherwise click Retry.";

fn bot(st: &AppState) -> anyhow::Result<&TelegramBot> {
    st.cfg.telegram.as_ref().ok_or_else(|| anyhow!("TELEGRAM_BOT_TOKEN is not set"))
}

fn url(b: &TelegramBot, method: &str) -> String {
    format!("{}/bot{}/{method}", super::host(&b.api_base), b.token)
}

/// Largest video the bot may upload: 50 MB through Telegram's servers, 2000 MB through a self-hosted Bot API server.
pub fn max_video(st: &AppState) -> u64 {
    match &st.cfg.telegram {
        Some(b) if b.api_base != CLOUD => 2000 * MB,
        _ => 50 * MB,
    }
}

pub fn too_big(st: &AppState) -> String {
    if max_video(st) > 50 * MB {
        "Telegram accepts videos up to 2000 MB.".into()
    } else {
        "Telegram bots can send videos up to 50 MB. Use a smaller file, or run a local Bot API server (TELEGRAM_API_BASE) for up to 2000 MB.".into()
    }
}

/// Telegram counts text length in UTF-16 code units.
pub fn len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// What Telegram accepts as content: `kind` is the media kind, None for a text-only post.
pub fn check(kind: Option<&str>, text: &str) -> Result<(), &'static str> {
    let n = len(text.trim());
    match kind {
        None if n == 0 => Err("Write something or add a photo or video to post on Telegram."),
        None if n > TEXT_MAX => Err("Telegram messages can be at most 4,096 characters."),
        Some(_) if n > CAPTION_MAX => {
            Err("Telegram allows at most 1,024 characters of text with a photo or video. Shorten the text for this channel.")
        }
        _ => Ok(()),
    }
}

/// Chat ids are numbers; a number is the form every Bot API method accepts.
fn chat_param(id: &str) -> Value {
    id.parse::<i64>().map(Value::from).unwrap_or_else(|_| Value::from(id))
}

fn describe(http: u16, v: &Value) -> String {
    match v["description"].as_str() {
        Some(d) => format!("{d} ({})", v["error_code"].as_i64().unwrap_or(http as i64)),
        None => format!("HTTP {http}"),
    }
}

/// A Bot API method that only reads or checks something (never one that posts).
async fn call(st: &AppState, method: &str, body: Value) -> anyhow::Result<Value> {
    let b = bot(st)?;
    let res = st
        .http
        .post(url(b, method))
        .json(&body)
        .timeout(Duration::from_secs(30))
        .send()
        .await
        // reqwest errors name the URL, and the URL holds the bot token.
        .map_err(|e| anyhow!("Could not reach Telegram: {}", e.without_url()))?;
    let http = res.status().as_u16();
    let v: Value = res.json().await.unwrap_or(Value::Null);
    if v["ok"] != true {
        if http == 401 || http == 404 {
            bail!(BAD_TOKEN);
        }
        bail!("Telegram: {}", describe(http, &v));
    }
    Ok(v["result"].clone())
}

pub async fn bot_username(st: &AppState) -> anyhow::Result<String> {
    let me = call(st, "getMe", json!({})).await?;
    me["username"].as_str().map(String::from).ok_or_else(|| anyhow!("Telegram did not return the bot's username."))
}

// ---------- connect ----------

/// "/connect CODE", also as "/connect@botname CODE" the way Telegram writes commands in groups.
fn is_connect(text: &str, code: &str) -> bool {
    let mut words = text.split_whitespace();
    let cmd = words.next().unwrap_or("");
    (cmd == "/connect" || cmd.starts_with("/connect@")) && words.next() == Some(code) && words.next().is_none()
}

/// Look through the bot's new updates for "/connect <code>" and return the chat it was sent in.
/// Updates that were read are confirmed, as in Postiz, so the bot must not be shared with another program.
pub async fn find_connect(st: &AppState, code: &str) -> anyhow::Result<Option<i64>> {
    let b = bot(st)?;
    // Update ids belong to one bot; the number before the colon in a token is that bot's public id.
    let key = format!("telegram_offset_{}", b.token.split(':').next().unwrap_or(""));
    let k = key.clone();
    let seen: Option<i64> = st.db.call(move |c| crate::db::kv_get(c, &k)).await?.and_then(|s| s.parse().ok());
    let mut body = json!({ "timeout": 0, "limit": 100 });
    if let Some(s) = seen {
        body["offset"] = json!(s + 1);
    }
    let updates = call(st, "getUpdates", body).await.map_err(|e| {
        if e.to_string().contains("(409)") {
            anyhow!("Another program is reading this bot's messages (a webhook or another app), so Beacon cannot see the command. Use a bot that only Beacon uses.")
        } else {
            e
        }
    })?;
    let (mut last, mut found) = (seen, None);
    for u in updates.as_array().into_iter().flatten() {
        last = last.max(u["update_id"].as_i64());
        for kind in ["channel_post", "message"] {
            let m = &u[kind];
            if m["text"].as_str().is_some_and(|t| is_connect(t, code)) {
                found = m["chat"]["id"].as_i64().or(found);
            }
        }
    }
    if let Some(l) = last.filter(|l| Some(*l) != seen) {
        st.db.call(move |c| crate::db::kv_set(c, &key, &l.to_string())).await?;
    }
    Ok(found)
}

/// Check that the bot may post to this chat, and describe it as a channel to connect.
pub async fn check_chat(st: &AppState, chat_id: &str) -> anyhow::Result<Discovered> {
    let me = call(st, "getMe", json!({})).await?;
    let bot_name = me["username"].as_str().unwrap_or("the bot").to_string();
    let chat = call(st, "getChat", json!({ "chat_id": chat_param(chat_id) }))
        .await
        .map_err(|e| anyhow!("@{bot_name} cannot open this channel or group any more. Add it again, then send the command. ({e})"))?;
    let kind = chat["type"].as_str().unwrap_or("");
    if !matches!(kind, "channel" | "supergroup" | "group") {
        bail!("Send the command in a channel or group, not in a private chat with the bot.");
    }
    let id = chat["id"].as_i64().ok_or_else(|| anyhow!("Telegram returned no chat id."))?;
    let title = chat["title"].as_str().unwrap_or("Telegram").to_string();
    let m = call(st, "getChatMember", json!({ "chat_id": id, "user_id": me["id"] })).await?;
    let may_post = match m["status"].as_str().unwrap_or("") {
        "creator" => true,
        "administrator" => kind != "channel" || m["can_post_messages"] == true,
        "member" => kind != "channel",
        "restricted" => kind != "channel" && m["can_send_messages"] == true,
        _ => false,
    };
    if !may_post {
        if kind == "channel" {
            bail!("@{bot_name} is in {title} but may not post there. In the channel open Administrators, pick @{bot_name}, turn on Post messages, then send the command again.");
        }
        bail!("@{bot_name} may not send messages in {title}. Add it to the group (or make it an administrator), then send the command again.");
    }
    let avatar_url = match chat["photo"]["small_file_id"].as_str() {
        Some(file_id) => save_avatar(st, id, file_id).await,
        None => None,
    };
    Ok(Discovered {
        external_id: id.to_string(),
        name: title,
        username: chat["username"].as_str().map(String::from),
        avatar_url,
        // The bot token stays in .env; a channel holds no secret of its own.
        access_token: String::new(),
        refresh_token: None,
        user_token: None,
        expires_at: None,
        refresh_expires_at: None,
        scopes: None,
        meta: json!({ "type": kind, "bot": bot_name }),
    })
}

/// A chat photo can only be downloaded with the bot token, so keep a copy that Beacon serves itself.
async fn save_avatar(st: &AppState, chat_id: i64, file_id: &str) -> Option<String> {
    let b = bot(st).ok()?;
    let f = call(st, "getFile", json!({ "file_id": file_id })).await.ok()?;
    let path = f["file_path"].as_str()?;
    let res = st
        .http
        .get(format!("{}/file/bot{}/{path}", super::host(&b.api_base), b.token))
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .ok()?;
    if !res.status().is_success() {
        return None;
    }
    let bytes = res.bytes().await.ok()?;
    if bytes.is_empty() || bytes.len() > 1024 * 1024 {
        return None;
    }
    let name = format!("telegram{chat_id}.jpg");
    let dir = st.cfg.avatar_dir();
    tokio::fs::create_dir_all(&dir).await.ok()?;
    tokio::fs::write(dir.join(&name), &bytes).await.ok()?;
    Some(format!("/avatars/{name}?v={}", now()))
}

pub async fn member_count(st: &AppState, acc: &Account) -> anyhow::Result<Option<i64>> {
    Ok(call(st, "getChatMemberCount", json!({ "chat_id": chat_param(&acc.external_id) })).await?.as_i64())
}

// ---------- publish ----------

async fn set_session(st: &AppState, target_id: i64, v: Option<Value>) -> anyhow::Result<()> {
    let v = v.map(|v| v.to_string());
    st.db
        .call(move |c| {
            c.execute("UPDATE post_targets SET session_json=?2 WHERE id=?1", rusqlite::params![target_id, v])?;
            Ok(())
        })
        .await
}

async fn save_progress(st: &AppState, target_id: i64, bytes: u64) {
    let _ = st
        .db
        .call(move |c| {
            c.execute(
                "UPDATE post_targets SET progress_bytes=?2, updated_at=?3 WHERE id=?1",
                rusqlite::params![target_id, bytes as i64, now()],
            )?;
            Ok(())
        })
        .await;
}

/// Size and length of the video as Beacon measured them, so Telegram shows the right shape before it loads.
async fn video_meta(st: &AppState, target_id: i64) -> Vec<(&'static str, String)> {
    let row: Option<(Option<i64>, Option<i64>, Option<f64>)> = st
        .db
        .call(move |c| {
            use rusqlite::OptionalExtension;
            Ok(c.query_row(
                "SELECT m.width, m.height, m.duration FROM post_targets t JOIN posts p ON p.id=t.post_id
                 JOIN media m ON m.id=p.media_id WHERE t.id=?1",
                [target_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?)
        })
        .await
        .ok()
        .flatten();
    let mut out = vec![];
    if let Some((w, h, d)) = row {
        if let (Some(w), Some(h)) = (w.filter(|w| *w > 0), h.filter(|h| *h > 0)) {
            out.push(("width", w.to_string()));
            out.push(("height", h.to_string()));
        }
        if let Some(d) = d.filter(|d| *d >= 1.0) {
            out.push(("duration", (d.round() as i64).to_string()));
        }
    }
    out
}

/// Link to the post: t.me/<username>/<id> for public chats, t.me/c/<internal id>/<id> for private channels and supergroups.
fn post_url(username: Option<&str>, chat_id: &str, message_id: i64) -> Option<String> {
    match username.filter(|u| !u.is_empty()) {
        Some(u) => Some(format!("https://t.me/{u}/{message_id}")),
        None => chat_id.strip_prefix("-100").map(|internal| format!("https://t.me/c/{internal}/{message_id}")),
    }
}

/// An answer with "ok": false. Telegram created nothing.
fn classify(http: u16, v: &Value) -> PublishError {
    let text = format!("Telegram: {}", describe(http, v));
    if let Some(wait) = v["parameters"]["retry_after"].as_i64() {
        return PublishError::Retry { msg: format!("{text}\n\nTelegram asked to slow down; Beacon tries again in {wait} seconds."), after: Some(now() + wait + 1) };
    }
    let d = v["description"].as_str().unwrap_or("").to_lowercase();
    let no_access = ["not enough rights", "need administrator rights", "chat not found", "chat_write_forbidden", "chat_admin_required", "have no rights"];
    match v["error_code"].as_i64().unwrap_or(http as i64) {
        429 => PublishError::retry(text),
        401 | 404 => PublishError::Fail(BAD_TOKEN.into()),
        413 => PublishError::Fail(format!("{text}\n\nThe file is too big for Telegram.")),
        403 => PublishError::Reauth(text),
        400 if no_access.iter().any(|n| d.contains(n)) => PublishError::Reauth(text),
        _ => PublishError::Fail(text),
    }
}

pub async fn publish(st: &AppState, job: &Job) -> Result<Outcome, PublishError> {
    let b = bot(st).map_err(|e| PublishError::Fail(format!("{e}. Add it to .env and restart Beacon.")))?;
    let text = job.caption.trim();
    let kind = job.media_kind.as_str();
    check((!kind.is_empty()).then_some(kind), text).map_err(|e| PublishError::Fail(e.into()))?;
    match kind {
        "image" if job.media_size > PHOTO_MAX => return Err(PublishError::Fail("Telegram accepts photos up to 10 MB.".into())),
        "video" if job.media_size > max_video(st) => return Err(PublishError::Fail(too_big(st))),
        "" | "image" | "video" => {}
        other => return Err(PublishError::Fail(format!("Telegram cannot post this kind of file ({other})."))),
    }

    // A send that started but was never recorded (Beacon stopped in between). Sending again
    // could post twice and Telegram cannot be asked, so a person decides.
    if job.session.as_ref().is_some_and(|s| s["sent_at"].is_i64()) {
        set_session(st, job.target_id, None).await?;
        return Err(PublishError::Unknown(LOST.into()));
    }

    let chat = job.account.external_id.clone();
    let sent = Arc::new(AtomicU64::new(0));
    let req = if kind.is_empty() {
        st.http.post(url(b, "sendMessage")).json(&json!({ "chat_id": chat_param(&chat), "text": text })).timeout(Duration::from_secs(60))
    } else {
        let video = kind == "video";
        let (method, field) = if video { ("sendVideo", "video") } else { ("sendPhoto", "photo") };
        let file = tokio::fs::File::open(&job.media_path).await?;
        let counter = sent.clone();
        let stream = tokio_util::io::ReaderStream::with_capacity(file, 256 * 1024).inspect(move |chunk| {
            if let Ok(c) = chunk {
                counter.fetch_add(c.len() as u64, Ordering::Relaxed);
            }
        });
        // A plain ASCII name: Telegram only needs the extension.
        let ext = job
            .media_path
            .extension()
            .and_then(|e| e.to_str())
            .filter(|e| e.len() <= 5 && e.chars().all(|c| c.is_ascii_alphanumeric()))
            .unwrap_or(if video { "mp4" } else { "jpg" });
        let part = reqwest::multipart::Part::stream_with_length(reqwest::Body::wrap_stream(stream), job.media_size)
            .file_name(format!("{field}.{ext}"))
            .mime_str(&job.media_mime)
            .map_err(|e| PublishError::Fail(e.to_string()))?;
        let mut form = reqwest::multipart::Form::new().text("chat_id", chat.clone());
        if !text.is_empty() {
            form = form.text("caption", text.to_string());
        }
        if video {
            form = form.text("supports_streaming", "true");
            for (k, v) in video_meta(st, job.target_id).await {
                form = form.text(k, v);
            }
        }
        st.http.post(url(b, method)).multipart(form.part(field, part)).timeout(Duration::from_secs(30 * 60))
    };

    set_session(st, job.target_id, Some(json!({ "sent_at": now() }))).await?;
    let ticker = (!kind.is_empty()).then(|| {
        let (st, sent, id) = (st.clone(), sent.clone(), job.target_id);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(2)).await;
                save_progress(&st, id, sent.load(Ordering::Relaxed)).await;
            }
        })
    });
    let res = req.send().await;
    if let Some(t) = ticker {
        t.abort();
    }

    let res = match res {
        Ok(r) => r,
        Err(e) => {
            let e = e.without_url();
            set_session(st, job.target_id, None).await?;
            // Only a failed connection proves that nothing was sent.
            return Err(if e.is_connect() {
                PublishError::retry(format!("Could not reach Telegram: {e}"))
            } else {
                PublishError::Unknown(format!("{LOST}\n\n{e}"))
            });
        }
    };
    let http = res.status().as_u16();
    let v: Value = res.json().await.unwrap_or(Value::Null);
    if v["ok"] == true {
        if let Some(id) = v["result"]["message_id"].as_i64() {
            let username = v["result"]["chat"]["username"].as_str().or(job.account.username.as_deref());
            return Ok(Outcome::Published { external_id: id.to_string(), url: post_url(username, &chat, id), warning: None });
        }
    }
    set_session(st, job.target_id, None).await?;
    // A server error, or an answer that cannot be read, says nothing about whether the post exists.
    if http >= 500 || http < 300 {
        return Err(PublishError::Unknown(format!("{LOST}\n\nTelegram: {}", describe(http, &v))));
    }
    let err = classify(http, &v);
    if let PublishError::Reauth(m) = &err {
        let detail = format!("The bot can no longer post here. Make it an administrator with Post messages again, then reconnect the channel. ({m})");
        let _ = accounts::mark_reauth(st, job.account.id, &detail).await;
        return Err(PublishError::Reauth(detail));
    }
    Err(err)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_count_utf16_units() {
        assert_eq!(len("မင်္ဂလာပါ"), 9);
        assert_eq!(len("👍"), 2);
        assert!(check(None, "").is_err());
        assert!(check(None, &"a".repeat(TEXT_MAX)).is_ok());
        assert!(check(None, &"a".repeat(TEXT_MAX + 1)).is_err());
        assert!(check(Some("video"), "").is_ok());
        assert!(check(Some("image"), &"a".repeat(CAPTION_MAX)).is_ok());
        assert!(check(Some("image"), &"👍".repeat(CAPTION_MAX / 2 + 1)).is_err());
    }

    #[test]
    fn connect_command() {
        assert!(is_connect("/connect ab12cd34", "ab12cd34"));
        assert!(is_connect("  /connect@beacon_bot   ab12cd34 ", "ab12cd34"));
        assert!(!is_connect("/connect ab12cd34 extra", "ab12cd34"));
        assert!(!is_connect("/connect other", "ab12cd34"));
        assert!(!is_connect("/connected ab12cd34", "ab12cd34"));
        assert!(!is_connect("connect ab12cd34", "ab12cd34"));
    }

    #[test]
    fn links_and_errors() {
        assert_eq!(post_url(Some("news"), "-1001234567890", 42).as_deref(), Some("https://t.me/news/42"));
        assert_eq!(post_url(None, "-1001234567890", 42).as_deref(), Some("https://t.me/c/1234567890/42"));
        assert_eq!(post_url(None, "-4123", 42), None);
        let flood = json!({"ok": false, "error_code": 429, "description": "Too Many Requests: retry after 31", "parameters": {"retry_after": 31}});
        assert!(matches!(classify(429, &flood), PublishError::Retry { after: Some(t), .. } if t > now() + 30));
        let kicked = json!({"ok": false, "error_code": 403, "description": "Forbidden: bot was kicked from the channel chat"});
        assert!(matches!(classify(403, &kicked), PublishError::Reauth(_)));
        let rights = json!({"ok": false, "error_code": 400, "description": "Bad Request: not enough rights to send text messages to the chat"});
        assert!(matches!(classify(400, &rights), PublishError::Reauth(_)));
        let long = json!({"ok": false, "error_code": 400, "description": "Bad Request: message caption is too long"});
        assert!(matches!(classify(400, &long), PublishError::Fail(m) if m.contains("caption is too long")));
        assert!(matches!(classify(401, &json!({"ok": false, "error_code": 401, "description": "Unauthorized"})), PublishError::Fail(m) if m.contains("TELEGRAM_BOT_TOKEN")));
    }
}
