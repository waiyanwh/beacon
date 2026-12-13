//! YouTube Data API v3: OAuth + resumable upload straight from disk.
//! https://developers.google.com/youtube/v3/guides/using_resumable_upload_protocol

use std::time::Duration;

use anyhow::{anyhow, bail, Context};
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncSeekExt};

use super::{body_snippet, Job, Outcome, PublishError};
use crate::accounts::{self, Account, Discovered, Tokens};
use crate::app::{now, AppState};

const AUTH: &str = "https://accounts.google.com/o/oauth2/v2/auth";
fn token_url() -> String {
    format!("{}/token", super::host("https://oauth2.googleapis.com"))
}
fn api() -> String {
    format!("{}/youtube/v3", super::host("https://www.googleapis.com"))
}
fn upload() -> String {
    format!("{}/upload/youtube/v3", super::host("https://www.googleapis.com"))
}
/// Must be a multiple of 256 KiB.
const CHUNK: u64 = 16 * 1024 * 1024;

fn app(st: &AppState) -> anyhow::Result<&crate::config::OAuthApp> {
    st.cfg.youtube.as_ref().ok_or_else(|| anyhow!("YOUTUBE_CLIENT_ID / YOUTUBE_CLIENT_SECRET are not set"))
}

pub fn auth_url(st: &AppState, state: &str) -> anyhow::Result<String> {
    let a = app(st)?;
    Ok(format!(
        "{AUTH}?client_id={}&redirect_uri={}&response_type=code&scope={}&access_type=offline&prompt=consent%20select_account&include_granted_scopes=true&state={}",
        urlencoding::encode(&a.client_id),
        urlencoding::encode(&super::redirect_uri(st, "youtube")),
        urlencoding::encode(&a.scopes),
        state
    ))
}

#[derive(Deserialize)]
struct TokenResp {
    access_token: String,
    refresh_token: Option<String>,
    expires_in: Option<i64>,
    scope: Option<String>,
}

pub async fn exchange_and_discover(st: &AppState, code: &str) -> anyhow::Result<Vec<Discovered>> {
    let a = app(st)?;
    let res = st
        .http
        .post(token_url())
        .form(&[
            ("code", code),
            ("client_id", &a.client_id),
            ("client_secret", &a.client_secret),
            ("redirect_uri", &super::redirect_uri(st, "youtube")),
            ("grant_type", "authorization_code"),
        ])
        .send()
        .await?;
    let status = res.status();
    let text = res.text().await?;
    if !status.is_success() {
        bail!("Google token exchange failed ({status}): {}", body_snippet(&text));
    }
    let tok: TokenResp = serde_json::from_str(&text)?;
    if tok.refresh_token.is_none() {
        tracing::warn!("youtube: no refresh_token returned (consent screen may have been skipped)");
    }
    let scopes = tok.scope.clone().unwrap_or_default();
    if !scopes.contains("youtube.upload") && !scopes.contains("auth/youtube ") && !scopes.ends_with("auth/youtube") {
        bail!("Google did not grant upload permission. Connect again and tick every box on the consent screen.");
    }

    let res = st
        .http
        .get(format!("{}/channels?part=snippet&mine=true", api()))
        .bearer_auth(&tok.access_token)
        .send()
        .await?;
    let status = res.status();
    let body: serde_json::Value = res.json().await?;
    if !status.is_success() {
        bail!("Could not read your channel ({status}): {}", body_snippet(&body.to_string()));
    }
    let items = body["items"].as_array().cloned().unwrap_or_default();
    if items.is_empty() {
        bail!("This Google account has no YouTube channel. Pick the channel (brand account) on Google's account chooser.");
    }
    Ok(items
        .into_iter()
        .map(|ch| Discovered {
            external_id: ch["id"].as_str().unwrap_or_default().to_string(),
            name: ch["snippet"]["title"].as_str().unwrap_or("YouTube channel").to_string(),
            username: ch["snippet"]["customUrl"].as_str().map(|s| s.to_string()),
            avatar_url: ch["snippet"]["thumbnails"]["default"]["url"].as_str().map(|s| s.to_string()),
            access_token: tok.access_token.clone(),
            refresh_token: tok.refresh_token.clone(),
            user_token: None,
            expires_at: tok.expires_in.map(|e| now() + e),
            refresh_expires_at: None,
            scopes: tok.scope.clone(),
            meta: json!({}),
        })
        .collect())
}

pub async fn refresh(st: &AppState, acc: &Account, t: &Tokens) -> Result<String, PublishError> {
    let a = app(st).map_err(|e| PublishError::Fail(e.to_string()))?;
    let Some(rt) = &t.refresh else {
        let msg = "No refresh token stored. Reconnect this channel.";
        let _ = accounts::mark_reauth(st, acc.id, msg).await;
        return Err(PublishError::Reauth(msg.into()));
    };
    let res = st
        .http
        .post(token_url())
        .form(&[
            ("client_id", a.client_id.as_str()),
            ("client_secret", a.client_secret.as_str()),
            ("refresh_token", rt.as_str()),
            ("grant_type", "refresh_token"),
        ])
        .send()
        .await?;
    let status = res.status();
    let text = res.text().await?;
    if !status.is_success() {
        if text.contains("invalid_grant") {
            let msg = "Google revoked access (or the app is in Testing mode, where logins expire after 7 days). Reconnect this channel.";
            let _ = accounts::mark_reauth(st, acc.id, msg).await;
            return Err(PublishError::Reauth(msg.into()));
        }
        return Err(PublishError::retry(format!("Token refresh failed ({status}): {}", body_snippet(&text))));
    }
    let tok: TokenResp = serde_json::from_str(&text).map_err(|e| PublishError::retry(e.to_string()))?;
    let exp = tok.expires_in.map(|e| now() + e);
    accounts::store_refreshed(st, acc.id, &tok.access_token, tok.refresh_token.as_deref(), exp, None).await?;
    Ok(tok.access_token)
}

#[derive(Serialize, Deserialize, Debug)]
struct Session {
    upload_uri: String,
    size: u64,
}

/// Next midnight US/Pacific (quota reset), approximated as 08:00 UTC + 5 min.
fn after_quota_reset() -> i64 {
    let n = chrono::Utc::now();
    let mut reset = n.date_naive().and_hms_opt(8, 5, 0).unwrap().and_utc();
    if reset <= n {
        reset += chrono::Duration::days(1);
    }
    reset.timestamp()
}

fn classify(status: StatusCode, body: &str, during: &str) -> PublishError {
    let msg = format!("YouTube {during} failed ({status}): {}", body_snippet(body));
    if body.contains("quotaExceeded") || body.contains("rateLimitExceeded") && status == StatusCode::FORBIDDEN {
        return PublishError::Retry {
            msg: format!("{msg}\n\nDaily YouTube API quota used up; will retry after it resets (midnight Pacific)."),
            after: Some(after_quota_reset()),
        };
    }
    if body.contains("uploadLimitExceeded") {
        return PublishError::Fail(format!("{msg}\n\nThis channel hit YouTube's daily upload limit. Retry tomorrow."));
    }
    if body.contains("youtubeSignupRequired") {
        return PublishError::Fail(format!("{msg}\n\nThis Google account has no YouTube channel."));
    }
    if status == StatusCode::UNAUTHORIZED {
        return PublishError::retry(msg);
    }
    if status.is_server_error() || status == StatusCode::TOO_MANY_REQUESTS {
        return PublishError::retry(msg);
    }
    PublishError::Fail(msg)
}

async fn save_session(st: &AppState, target_id: i64, s: &Session) -> anyhow::Result<()> {
    let v = serde_json::to_string(s)?;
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

fn video_metadata(job: &Job) -> serde_json::Value {
    let s = &job.settings;
    let mut title: String = job.title.trim().chars().filter(|c| *c != '<' && *c != '>').take(100).collect();
    if title.is_empty() {
        title = job.media_path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "Video".into());
    }
    let description: String = job.caption.chars().filter(|c| *c != '<' && *c != '>').take(5000).collect();
    let tags = youtube_tags(s["tags"].as_str().unwrap_or(""));
    json!({
        "snippet": {
            "title": title,
            "description": description,
            "tags": tags,
            "categoryId": s["category"].as_str().filter(|c| !c.is_empty()).unwrap_or("22"),
        },
        "status": {
            "privacyStatus": s["privacy"].as_str().filter(|c| !c.is_empty()).unwrap_or("public"),
            "selfDeclaredMadeForKids": s["made_for_kids"].as_bool().unwrap_or(false),
            "embeddable": true,
        }
    })
}

enum Probe {
    Offset(u64),
    Done(serde_json::Value),
    Dead,
}

async fn probe(st: &AppState, token: &str, s: &Session) -> Result<Probe, PublishError> {
    let res = st
        .http
        .put(&s.upload_uri)
        .bearer_auth(token)
        .header("Content-Range", format!("bytes */{}", s.size))
        .header("Content-Length", "0")
        .timeout(Duration::from_secs(60))
        .send()
        .await?;
    handle_put_response(res).await
}

async fn handle_put_response(res: reqwest::Response) -> Result<Probe, PublishError> {
    let status = res.status();
    match status.as_u16() {
        308 => {
            let next = res
                .headers()
                .get("range")
                .and_then(|v| v.to_str().ok())
                .and_then(|r| r.rsplit('-').next())
                .and_then(|n| n.parse::<u64>().ok())
                .map(|last| last + 1)
                .unwrap_or(0);
            Ok(Probe::Offset(next))
        }
        200 | 201 => {
            let video = res.json().await.map_err(|_| PublishError::Unknown(
                "YouTube accepted the upload but its reply was unreadable. Check YouTube Studio before retrying.".into(),
            ))?;
            Ok(Probe::Done(video))
        }
        404 | 410 => Ok(Probe::Dead),
        _ => {
            let body = res.text().await.unwrap_or_default();
            Err(classify(status, &body, "upload"))
        }
    }
}

async fn init_session(st: &AppState, token: &str, job: &Job) -> Result<Session, PublishError> {
    let notify = job.settings["notify_subscribers"].as_bool().unwrap_or(true);
    let res = st
        .http
        .post(format!(
            "{}/videos?uploadType=resumable&part=snippet,status&notifySubscribers={notify}",
            upload()
        ))
        .bearer_auth(token)
        .header("X-Upload-Content-Length", job.media_size.to_string())
        .header("X-Upload-Content-Type", &job.media_mime)
        .json(&video_metadata(job))
        .timeout(Duration::from_secs(60))
        .send()
        .await?;
    let status = res.status();
    if !status.is_success() {
        let body = res.text().await.unwrap_or_default();
        return Err(classify(status, &body, "upload start"));
    }
    let uri = res
        .headers()
        .get("location")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| PublishError::retry("YouTube did not return an upload URL"))?
        .to_string();
    Ok(Session { upload_uri: uri, size: job.media_size })
}

async fn put_chunk(st: &AppState, token: &str, s: &Session, path: &std::path::Path, offset: u64) -> Result<Probe, PublishError> {
    let len = CHUNK.min(s.size - offset);
    let mut f = tokio::fs::File::open(path).await?;
    f.seek(std::io::SeekFrom::Start(offset)).await?;
    let reader = f.take(len);
    let body = reqwest::Body::wrap_stream(tokio_util::io::ReaderStream::with_capacity(reader, 256 * 1024));
    let res = st
        .http
        .put(&s.upload_uri)
        .bearer_auth(token)
        .header("Content-Length", len.to_string())
        .header("Content-Range", format!("bytes {}-{}/{}", offset, offset + len - 1, s.size))
        // A 16 MiB chunk on a slow uplink can take minutes; only stall-detect.
        .timeout(Duration::from_secs(30 * 60))
        .body(body)
        .send()
        .await?;
    handle_put_response(res).await
}

pub async fn publish(st: &AppState, job: &Job) -> Result<Outcome, PublishError> {
    // Retry may enter the upload path after a failed confirmation. Never upload
    // another copy once YouTube has assigned an ID, even if local media is gone.
    if let Some(id) = &job.external_id {
        return processing(id);
    }
    if job.media_kind != "video" {
        return Err(PublishError::Fail("YouTube needs a video.".into()));
    }
    let meta = tokio::fs::metadata(&job.media_path).await?;
    if meta.len() != job.media_size {
        return Err(PublishError::Fail("The video file changed or is incomplete on disk.".into()));
    }

    let mut session: Option<Session> = match &job.session {
        Some(value) => Some(
            serde_json::from_value::<Session>(value.clone())
                .ok()
                .filter(|s| s.size == job.media_size && !s.upload_uri.trim().is_empty())
                .ok_or_else(|| PublishError::Unknown(
                    "Cannot verify the saved YouTube upload session. Check YouTube Studio before starting another upload.".into(),
                ))?,
        ),
        None => None,
    };
    let mut net_errors = 0;

    loop {
        let token = accounts::access_token(st, &job.account).await?;

        let s = match session.take() {
            Some(s) => s,
            None => {
                let s = init_session(st, &token, job).await?;
                save_session(st, job.target_id, &s).await?;
                save_progress(st, job.target_id, 0).await;
                s
            }
        };

        // Always ask YouTube where we are first: this is what makes restarts safe.
        let mut state = match probe(st, &token, &s).await {
            Ok(p) => p,
            Err(PublishError::Retry { msg, after }) if net_errors < 5 => {
                net_errors += 1;
                tracing::warn!("youtube probe: {msg}");
                tokio::time::sleep(Duration::from_secs(5 * net_errors)).await;
                if after.is_some() {
                    return Err(PublishError::Retry { msg, after });
                }
                session = Some(s);
                continue;
            }
            Err(e) => return Err(e),
        };

        loop {
            match state {
                // Keep the session until the worker commits the remote ID and
                // processing state. A crash before that write can still probe it.
                Probe::Done(v) => return processing(v["id"].as_str().unwrap_or_default()),
                Probe::Dead => {
                    return Err(PublishError::Unknown(
                        "The YouTube upload session is no longer available. Check YouTube Studio before starting another upload.".into(),
                    ));
                }
                Probe::Offset(off) => {
                    if off >= s.size {
                        return Err(PublishError::Unknown(
                            "YouTube reported all bytes received without a video ID. Check YouTube Studio.".into(),
                        ));
                    }
                    save_progress(st, job.target_id, off).await;
                    // Token may age out during a long upload.
                    let token = accounts::access_token(st, &job.account).await?;
                    match put_chunk(st, &token, &s, &job.media_path, off).await {
                        Ok(p) => {
                            net_errors = 0;
                            state = p;
                        }
                        Err(PublishError::Retry { msg, after: None }) if net_errors < 8 => {
                            net_errors += 1;
                            tracing::warn!("youtube chunk at {off}: {msg} (retry {net_errors})");
                            tokio::time::sleep(Duration::from_secs(2u64.pow(net_errors.min(6) as u32))).await;
                            state = match probe(st, &token, &s).await {
                                Ok(p) => p,
                                Err(_) => Probe::Offset(off),
                            };
                        }
                        Err(e) => return Err(e),
                    }
                }
            }
        }
    }
}

fn processing(id: &str) -> Result<Outcome, PublishError> {
    if id.trim().is_empty() {
        return Err(PublishError::Unknown(
            "YouTube returned no video ID. Check YouTube Studio before retrying.".into(),
        ));
    }
    Ok(Outcome::Processing { external_id: id.to_owned(), url: Some(format!("https://youtu.be/{id}")) })
}

/// Confirm the ID persisted by the worker, never the upload session. Optional
/// thumbnail work comes last, so a crash cannot cause another video upload.
pub async fn poll(st: &AppState, job: &Job) -> Result<Outcome, PublishError> {
    let id = job.external_id.as_deref().filter(|id| !id.trim().is_empty()).ok_or_else(|| {
        PublishError::Unknown("No YouTube video ID to confirm. Check YouTube Studio.".into())
    })?;
    let token = accounts::access_token(st, &job.account).await?;
    let res = st.http
        .get(format!("{}/videos", api()))
        .query(&[("part", "status"), ("id", id)])
        .bearer_auth(&token)
        .timeout(Duration::from_secs(60))
        .send()
        .await?;
    let http = res.status();
    if !http.is_success() {
        return Err(classify(http, &res.text().await.unwrap_or_default(), "status check"));
    }
    let v: serde_json::Value = res.json().await?;
    let item = v["items"].as_array()
        .and_then(|items| items.iter().find(|item| item["id"].as_str() == Some(id)))
        .ok_or_else(|| PublishError::retry(format!("YouTube has not returned video {id} yet.")))?;
    let status = &item["status"];
    match status["uploadStatus"].as_str() {
        Some("uploaded") => return processing(id),
        Some(kind @ ("rejected" | "failed" | "deleted")) => {
            let reason = status["rejectionReason"].as_str()
                .or(status["failureReason"].as_str()).unwrap_or("no reason given");
            return Err(PublishError::Fail(format!("YouTube {kind} video {id}: {reason}")));
        }
        Some("processed") => {}
        _ => return Err(PublishError::retry(format!("YouTube returned no recognized upload status for {id}."))),
    }

    let mut warnings = vec![];
    let wanted = job.settings["privacy"].as_str().filter(|p| !p.is_empty()).unwrap_or("public");
    match status["privacyStatus"].as_str().filter(|s| !s.is_empty()) {
        Some(got) if got != wanted => warnings.push(format!(
            "YouTube set this video to '{got}' instead of '{wanted}'. Check its visibility in YouTube Studio."
        )),
        None => warnings.push("YouTube processed this video but did not confirm its visibility.".into()),
        _ => {}
    }
    if let Some(thumb) = &job.thumb_path {
        if let Err(e) = set_thumbnail(st, &token, id, thumb).await {
            warnings.push(format!("Video posted, but the thumbnail was not set: {e:#}"));
        }
    }
    Ok(Outcome::Published {
        external_id: id.to_owned(),
        url: Some(format!("https://youtu.be/{id}")),
        warning: (!warnings.is_empty()).then(|| warnings.join("\n")),
    })
}

async fn set_thumbnail(st: &AppState, token: &str, video_id: &str, path: &std::path::Path) -> anyhow::Result<()> {
    let bytes = tokio::fs::read(path).await.context("read thumbnail")?;
    anyhow::ensure!(bytes.len() <= 2 * 1024 * 1024, "thumbnail is over YouTube's 2 MB limit");
    let mime = infer::get(&bytes).map(|t| t.mime_type()).unwrap_or("image/jpeg");
    let res = st
        .http
        .post(format!("{}/thumbnails/set?videoId={video_id}&uploadType=media", upload()))
        .bearer_auth(token)
        .header("Content-Type", mime)
        .body(bytes)
        .send()
        .await?;
    let status = res.status();
    if !status.is_success() {
        let body = res.text().await.unwrap_or_default();
        if body.contains("forbidden") || status == StatusCode::FORBIDDEN {
            bail!("custom thumbnails need a phone-verified channel (youtube.com/verify). {}", body_snippet(&body));
        }
        bail!("{status}: {}", body_snippet(&body));
    }
    Ok(())
}

/// Splits comma-separated tags and keeps whole tags within YouTube's 500-character
/// budget (commas count, and a tag containing a space counts its quotes). Over the
/// limit YouTube rejects the whole upload, so the extra tags are dropped instead.
fn youtube_tags(raw: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut used = 0;
    for t in raw.split(',') {
        let t: String = t.chars().filter(|c| *c != '<' && *c != '>').collect::<String>().trim().to_string();
        if t.is_empty() || out.iter().any(|o| o.eq_ignore_ascii_case(&t)) {
            continue;
        }
        let cost = t.chars().count() + if t.contains(' ') { 2 } else { 0 } + usize::from(!out.is_empty());
        if used + cost > 500 {
            break;
        }
        used += cost;
        out.push(t);
    }
    out
}

#[cfg(test)]
mod tag_tests {
    use super::youtube_tags;

    #[test]
    fn splits_trims_and_dedupes() {
        assert_eq!(youtube_tags(" space , Science,space,, a b "), vec!["space", "Science", "a b"]);
    }

    #[test]
    fn stays_within_500_characters() {
        let raw = (0..60).map(|i| format!("tag{i:05}")).collect::<Vec<_>>().join(",");
        let tags = youtube_tags(&raw);
        let used: usize = tags.iter().map(|t| t.len()).sum::<usize>() + tags.len() - 1;
        assert!(used <= 500 && tags.len() == 55, "{} tags, {used} chars", tags.len());
    }
}
