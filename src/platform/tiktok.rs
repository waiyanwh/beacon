//! TikTok Content Posting API: OAuth, inbox upload (FILE_UPLOAD, chunked), status poll.
//! Direct Post is available behind TIKTOK_DIRECT_POST=true (needs an audited app for public posts).
//! https://developers.tiktok.com/doc/content-posting-api-reference-upload-video
//! https://developers.tiktok.com/doc/content-posting-api-media-transfer-guide

use std::time::Duration;

use anyhow::{anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncSeekExt};

use super::{body_snippet, Job, Outcome, PublishError};
use crate::accounts::{self, Account, Discovered, Tokens};
use crate::app::{now, AppState};

fn api() -> String {
    format!("{}/v2", super::host("https://open.tiktokapis.com"))
}
const MB: u64 = 1024 * 1024;
pub const MAX_SIZE: u64 = 4 * 1024 * MB;
/// TikTok upload URLs are valid for one hour; start over a bit before that.
const URL_LIFETIME: i64 = 55 * 60;

fn app(st: &AppState) -> anyhow::Result<&crate::config::OAuthApp> {
    st.cfg.tiktok.as_ref().ok_or_else(|| anyhow!("TIKTOK_CLIENT_KEY / TIKTOK_CLIENT_SECRET are not set"))
}

pub fn auth_url(st: &AppState, state: &str) -> anyhow::Result<String> {
    let a = app(st)?;
    Ok(format!(
        "https://www.tiktok.com/v2/auth/authorize/?client_key={}&scope={}&response_type=code&redirect_uri={}&state={}&disable_auto_auth=1",
        urlencoding::encode(&a.client_id),
        urlencoding::encode(&a.scopes),
        urlencoding::encode(&super::redirect_uri(st, "tiktok")),
        state
    ))
}

#[derive(Deserialize)]
struct TokenResp {
    access_token: Option<String>,
    refresh_token: Option<String>,
    expires_in: Option<i64>,
    refresh_expires_in: Option<i64>,
    open_id: Option<String>,
    scope: Option<String>,
    error: Option<String>,
    error_description: Option<String>,
}

async fn token_call(st: &AppState, form: &[(&str, &str)]) -> anyhow::Result<TokenResp> {
    let res = st
        .http
        .post(format!("{}/oauth/token/", api()))
        .header("Content-Type", "application/x-www-form-urlencoded")
        .header("Cache-Control", "no-cache")
        .form(form)
        .timeout(Duration::from_secs(60))
        .send()
        .await?;
    let status = res.status();
    let text = res.text().await?;
    let t: TokenResp = serde_json::from_str(&text).map_err(|_| anyhow!("TikTok token call failed ({status}): {}", body_snippet(&text)))?;
    if let Some(e) = &t.error {
        bail!("TikTok: {e} {}", t.error_description.clone().unwrap_or_default());
    }
    Ok(t)
}

pub async fn exchange_and_discover(st: &AppState, code: &str) -> anyhow::Result<Vec<Discovered>> {
    let a = app(st)?;
    let redirect = super::redirect_uri(st, "tiktok");
    let t = token_call(
        st,
        &[
            ("client_key", &a.client_id),
            ("client_secret", &a.client_secret),
            ("code", code),
            ("grant_type", "authorization_code"),
            ("redirect_uri", &redirect),
        ],
    )
    .await?;
    let access = t.access_token.clone().ok_or_else(|| anyhow!("TikTok returned no access token"))?;
    let scopes = t.scope.clone().unwrap_or_default();
    if !scopes.contains("video.upload") && !scopes.contains("video.publish") {
        bail!("TikTok did not grant video upload permission (granted: {scopes}). Check the app's scopes in the TikTok developer portal.");
    }
    let res = st
        .http
        .get(format!("{}/user/info/?fields=open_id,avatar_url,display_name,username", api()))
        .bearer_auth(&access)
        .send()
        .await?;
    let v: Value = res.json().await?;
    let u = &v["data"]["user"];
    let open_id = u["open_id"].as_str().map(String::from).or(t.open_id.clone()).ok_or_else(|| anyhow!("TikTok returned no user id: {v}"))?;
    let username = u["username"].as_str().map(String::from);
    let name = u["display_name"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(String::from)
        .or_else(|| username.clone().map(|n| format!("@{n}")))
        .unwrap_or_else(|| "TikTok".into());
    Ok(vec![Discovered {
        external_id: open_id,
        name,
        username,
        avatar_url: u["avatar_url"].as_str().map(String::from),
        access_token: access,
        refresh_token: t.refresh_token,
        user_token: None,
        expires_at: t.expires_in.map(|e| now() + e),
        refresh_expires_at: t.refresh_expires_in.map(|e| now() + e),
        scopes: t.scope,
        meta: json!({}),
    }])
}

pub async fn refresh(st: &AppState, acc: &Account, t: &Tokens) -> Result<String, PublishError> {
    let a = app(st).map_err(|e| PublishError::Fail(e.to_string()))?;
    let Some(rt) = &t.refresh else {
        let _ = accounts::mark_reauth(st, acc.id, "No refresh token. Reconnect TikTok.").await;
        return Err(PublishError::Reauth("No refresh token stored. Reconnect this TikTok account.".into()));
    };
    match token_call(
        st,
        &[
            ("client_key", a.client_id.as_str()),
            ("client_secret", a.client_secret.as_str()),
            ("grant_type", "refresh_token"),
            ("refresh_token", rt.as_str()),
        ],
    )
    .await
    {
        Ok(tok) => {
            let access = tok.access_token.ok_or_else(|| PublishError::retry("TikTok refresh returned no token"))?;
            accounts::store_refreshed(
                st,
                acc.id,
                &access,
                tok.refresh_token.as_deref(),
                tok.expires_in.map(|e| now() + e),
                tok.refresh_expires_in.map(|e| now() + e),
            )
            .await?;
            Ok(access)
        }
        Err(e) => {
            let msg = format!("{e:#}");
            if msg.contains("invalid_grant") || msg.contains("invalid") {
                let m = "TikTok login expired. Reconnect this account.";
                let _ = accounts::mark_reauth(st, acc.id, m).await;
                return Err(PublishError::Reauth(format!("{m}\n{msg}")));
            }
            Err(PublishError::retry(msg))
        }
    }
}

/// Chunk plan per TikTok's rules: chunks 5–64 MB (the last may be up to 128 MB),
/// total_chunk_count = floor(size / chunk_size), max 1000 chunks; ≤ 64 MB goes in one piece.
pub fn chunk_plan(size: u64) -> (u64, u64) {
    if size <= 64 * MB {
        return (size, 1);
    }
    let chunk = 16 * MB;
    (chunk, size / chunk)
}

/// Byte range [start, end) of chunk i (the last chunk absorbs the remainder).
pub fn chunk_range(size: u64, chunk: u64, count: u64, i: u64) -> (u64, u64) {
    let start = i * chunk;
    let end = if i + 1 == count { size } else { start + chunk };
    (start, end)
}

#[derive(Serialize, Deserialize, Debug)]
struct Session {
    publish_id: String,
    upload_url: String,
    issued_at: i64,
    chunk_size: u64,
    chunk_count: u64,
    /// Chunks TikTok has confirmed.
    done: u64,
    size: u64,
}

async fn save_session(st: &AppState, target_id: i64, s: Option<&Session>) -> anyhow::Result<()> {
    let v = s.map(|s| serde_json::to_string(s).unwrap());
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

fn explain(code: &str, msg: &str) -> String {
    let hint = match code {
        "spam_risk_too_many_pending_share" => "This account already has 5 videos waiting in the TikTok inbox. Open the TikTok app and post or delete them, then click Retry.",
        "spam_risk_too_many_posts" => "TikTok's daily posting limit for this account was reached. Try again tomorrow.",
        "spam_risk_user_banned_from_posting" => "TikTok has blocked this account from posting through apps.",
        "unaudited_client_can_only_post_to_private_accounts" => "Your TikTok app hasn't passed TikTok's audit, so Direct Post only works for private accounts. Use inbox mode (the default).",
        "access_token_invalid" | "scope_not_authorized" => "Reconnect this TikTok account.",
        "url_ownership_unverified" => "TikTok rejected the source URL.",
        "rate_limit_exceeded" => "Too many requests; it will retry.",
        _ => "",
    };
    if hint.is_empty() {
        format!("TikTok: {code}: {msg}")
    } else {
        format!("TikTok: {code}: {msg}\n\n{hint}")
    }
}

fn classify(code: &str, msg: &str, http: u16) -> PublishError {
    let text = explain(code, msg);
    match code {
        "access_token_invalid" | "scope_not_authorized" => PublishError::Reauth(text),
        "rate_limit_exceeded" | "internal_error" => PublishError::retry(text),
        "spam_risk_too_many_pending_share" | "spam_risk_too_many_posts" => {
            PublishError::Retry { msg: text, after: Some(now() + 6 * 3600) }
        }
        _ if http >= 500 || http == 429 => PublishError::retry(text),
        _ => PublishError::Fail(text),
    }
}

async fn api_post(st: &AppState, token: &str, path: &str, body: Value) -> Result<Value, PublishError> {
    let res = st
        .http
        .post(format!("{}{path}", api()))
        .bearer_auth(token)
        .header("Content-Type", "application/json; charset=UTF-8")
        .json(&body)
        .timeout(Duration::from_secs(60))
        .send()
        .await?;
    let http = res.status().as_u16();
    let v: Value = res.json().await.unwrap_or(Value::Null);
    let code = v["error"]["code"].as_str().unwrap_or(if http < 300 { "ok" } else { "http_error" });
    if code != "ok" {
        let msg = v["error"]["message"].as_str().unwrap_or("");
        let msg = if msg.is_empty() { body_snippet(&v.to_string()) } else { msg.to_string() };
        return Err(classify(code, &msg, http));
    }
    Ok(v)
}

fn direct(st: &AppState, job: &Job) -> bool {
    st.cfg.tiktok_direct_post && job.settings["mode"].as_str() == Some("direct")
}

async fn init(st: &AppState, token: &str, job: &Job) -> Result<Session, PublishError> {
    let (chunk, count) = chunk_plan(job.media_size);
    let source = json!({
        "source": "FILE_UPLOAD",
        "video_size": job.media_size,
        "chunk_size": chunk,
        "total_chunk_count": count,
    });
    let v = if direct(st, job) {
        let creator = api_post(st, token, "/post/publish/creator_info/query/", json!({})).await?;
        let allowed: Vec<String> = creator["data"]["privacy_level_options"]
            .as_array()
            .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
            .unwrap_or_default();
        let privacy = job.settings["privacy"].as_str().unwrap_or("SELF_ONLY").to_string();
        if !allowed.is_empty() && !allowed.contains(&privacy) {
            return Err(PublishError::Fail(format!("TikTok does not allow '{privacy}' for this account. Allowed: {}", allowed.join(", "))));
        }
        let title: String = job.caption.chars().take(2200).collect();
        api_post(
            st,
            token,
            "/post/publish/video/init/",
            json!({
                "post_info": {
                    "title": title,
                    "privacy_level": privacy,
                    "disable_comment": !job.settings["allow_comments"].as_bool().unwrap_or(true),
                    "disable_duet": !job.settings["allow_duet"].as_bool().unwrap_or(true),
                    "disable_stitch": !job.settings["allow_stitch"].as_bool().unwrap_or(true),
                },
                "source_info": source,
            }),
        )
        .await?
    } else {
        api_post(st, token, "/post/publish/inbox/video/init/", json!({ "source_info": source })).await?
    };
    let d = &v["data"];
    Ok(Session {
        publish_id: d["publish_id"].as_str().ok_or_else(|| PublishError::retry(format!("No publish_id: {v}")))?.to_string(),
        upload_url: d["upload_url"].as_str().ok_or_else(|| PublishError::retry(format!("No upload_url: {v}")))?.to_string(),
        issued_at: now(),
        chunk_size: chunk,
        chunk_count: count,
        done: 0,
        size: job.media_size,
    })
}

enum Put {
    Next,
    Complete,
    Expired,
}

async fn put_chunk(st: &AppState, s: &Session, job: &Job, i: u64) -> Result<Put, PublishError> {
    let (start, end) = chunk_range(s.size, s.chunk_size, s.chunk_count, i);
    let len = end - start;
    let mut f = tokio::fs::File::open(&job.media_path).await?;
    f.seek(std::io::SeekFrom::Start(start)).await?;
    let body = reqwest::Body::wrap_stream(tokio_util::io::ReaderStream::with_capacity(f.take(len), 256 * 1024));
    let res = st
        .http
        .put(&s.upload_url)
        .header("Content-Type", &job.media_mime)
        .header("Content-Length", len.to_string())
        .header("Content-Range", format!("bytes {}-{}/{}", start, end - 1, s.size))
        .timeout(Duration::from_secs(30 * 60))
        .body(body)
        .send()
        .await?;
    match res.status().as_u16() {
        201 => Ok(Put::Complete),
        200 | 206 => Ok(if i + 1 == s.chunk_count { Put::Complete } else { Put::Next }),
        403 | 404 | 410 => Ok(Put::Expired),
        code => {
            let text = res.text().await.unwrap_or_default();
            if code >= 500 || code == 429 || code == 416 {
                Err(PublishError::retry(format!("TikTok upload chunk {} failed ({code}): {}", i + 1, body_snippet(&text))))
            } else {
                Err(PublishError::Fail(format!("TikTok upload failed ({code}): {}", body_snippet(&text))))
            }
        }
    }
}

pub async fn publish(st: &AppState, job: &Job) -> Result<Outcome, PublishError> {
    if job.media_kind != "video" {
        return Err(PublishError::Fail("TikTok needs a video.".into()));
    }
    if job.media_size > MAX_SIZE {
        return Err(PublishError::Fail("TikTok accepts videos up to 4 GB.".into()));
    }
    let mut session: Option<Session> = job
        .session
        .as_ref()
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .filter(|s: &Session| s.size == job.media_size);

    // All bytes were already sent: go straight to status polling.
    if let Some(s) = &session {
        if s.done >= s.chunk_count {
            return Ok(Outcome::Processing { external_id: s.publish_id.clone(), url: None });
        }
    }

    let mut errors = 0u64;
    loop {
        let token = accounts::access_token(st, &job.account).await?;
        let mut s = match session.take() {
            Some(s) if now() - s.issued_at < URL_LIFETIME => s,
            _ => {
                let s = init(st, &token, job).await?;
                save_session(st, job.target_id, Some(&s)).await?;
                save_progress(st, job.target_id, 0).await;
                s
            }
        };
        while s.done < s.chunk_count {
            if now() - s.issued_at >= URL_LIFETIME {
                tracing::info!("tiktok target {}: upload URL about to expire, starting over", job.target_id);
                break;
            }
            match put_chunk(st, &s, job, s.done).await {
                Ok(Put::Next) | Ok(Put::Complete) => {
                    errors = 0;
                    s.done += 1;
                    save_session(st, job.target_id, Some(&s)).await?;
                    save_progress(st, job.target_id, chunk_range(s.size, s.chunk_size, s.chunk_count, s.done - 1).1).await;
                }
                Ok(Put::Expired) => {
                    s.issued_at = 0;
                    break;
                }
                Err(PublishError::Retry { msg, after: None }) if errors < 6 => {
                    errors += 1;
                    tracing::warn!("tiktok: {msg} (retry {errors})");
                    tokio::time::sleep(Duration::from_secs(3 * errors)).await;
                }
                Err(e) => return Err(e),
            }
        }
        if s.done >= s.chunk_count {
            return Ok(Outcome::Processing { external_id: s.publish_id, url: None });
        }
        // URL expired: re-init on the next loop (a new publish_id).
        save_session(st, job.target_id, None).await?;
    }
}

pub async fn poll(st: &AppState, job: &Job) -> Result<Outcome, PublishError> {
    let pid = job.external_id.clone().ok_or_else(|| PublishError::Fail("No publish id to check.".into()))?;
    let token = accounts::access_token(st, &job.account).await?;
    let v = api_post(st, &token, "/post/publish/status/fetch/", json!({ "publish_id": pid })).await?;
    let d = &v["data"];
    match d["status"].as_str().unwrap_or("") {
        "SEND_TO_USER_INBOX" => Ok(Outcome::InboxSent { external_id: pid }),
        "PUBLISH_COMPLETE" => {
            let id = d["publicaly_available_post_id"]
                .as_array()
                .and_then(|a| a.first())
                .map(|x| x.to_string().trim_matches('"').to_string());
            let url = match (&id, &job.account.username) {
                (Some(id), Some(u)) => Some(format!("https://www.tiktok.com/@{u}/video/{id}")),
                _ => None,
            };
            Ok(Outcome::Published { external_id: id.unwrap_or(pid), url, warning: None })
        }
        "FAILED" => {
            let reason = d["fail_reason"].as_str().unwrap_or("unknown");
            Err(PublishError::Fail(explain(reason, "TikTok could not process the video")))
        }
        _ => Ok(Outcome::Processing { external_id: pid, url: None }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn plans() {
        assert_eq!(chunk_plan(5 * MB), (5 * MB, 1));
        assert_eq!(chunk_plan(64 * MB), (64 * MB, 1));
        let (c, n) = chunk_plan(64 * MB + 1);
        assert_eq!((c, n), (16 * MB, 4));
        assert_eq!(chunk_range(64 * MB + 1, c, n, 3), (48 * MB, 64 * MB + 1)); // last absorbs remainder
        let (c, n) = chunk_plan(MAX_SIZE);
        assert!(n <= 1000);
        let (s, e) = chunk_range(MAX_SIZE, c, n, n - 1);
        assert_eq!(e, MAX_SIZE);
        assert!(e - s <= 128 * MB && e - s >= 5 * MB);
        // A 1.09 GB file
        let size = 1_170_000_000u64;
        let (c, n) = chunk_plan(size);
        let (s, e) = chunk_range(size, c, n, n - 1);
        assert_eq!(e, size);
        assert!(e - s < 2 * c);
    }
}
