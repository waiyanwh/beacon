pub mod facebook;
pub mod telegram;
pub mod tiktok;
pub mod youtube;

use std::path::PathBuf;

use axum::extract::{Path, Query, State};
use axum::response::{IntoResponse, Redirect, Response};
use serde::Deserialize;

use crate::accounts::{self, Account, Tokens};
use crate::app::{now, random_hex, AppError, AppResult, AppState};

/// Tests point every platform host at a local mock server.
pub fn host(real: &str) -> String {
    match std::env::var("BEACON_MOCK_BASE") {
        Ok(b) if !b.is_empty() => b,
        _ => real.to_string(),
    }
}

/// Platforms connected by an OAuth login. Telegram connects through its bot instead (pages::telegram_*).
pub const PLATFORMS: &[&str] = &["youtube", "facebook", "tiktok"];

#[derive(Debug)]
pub enum PublishError {
    /// Transient: try again later from the saved session.
    Retry { msg: String, after: Option<i64> },
    /// Permanent: show the message, stop.
    Fail(String),
    /// We cannot tell whether the post went out; a human must check.
    Unknown(String),
    /// The account must be reconnected.
    Reauth(String),
}

impl PublishError {
    pub fn retry(msg: impl Into<String>) -> Self {
        PublishError::Retry { msg: msg.into(), after: None }
    }
    pub fn message(&self) -> &str {
        match self {
            PublishError::Retry { msg, .. }
            | PublishError::Fail(msg)
            | PublishError::Unknown(msg)
            | PublishError::Reauth(msg) => msg,
        }
    }
}

impl From<reqwest::Error> for PublishError {
    fn from(e: reqwest::Error) -> Self {
        PublishError::retry(format!("Network error: {e}"))
    }
}
impl From<std::io::Error> for PublishError {
    fn from(e: std::io::Error) -> Self {
        PublishError::Fail(format!("Cannot read the video file: {e}"))
    }
}
impl From<anyhow::Error> for PublishError {
    fn from(e: anyhow::Error) -> Self {
        PublishError::retry(format!("{e:#}"))
    }
}

pub enum Outcome {
    Published { external_id: String, url: Option<String>, warning: Option<String> },
    /// Uploaded; the platform is still processing. Worker polls `poll()` later.
    Processing { external_id: String, url: Option<String> },
    /// TikTok inbox: the user finishes the post in the TikTok app.
    InboxSent { external_id: String },
}

/// Everything a publisher needs for one target.
#[derive(Debug, Clone)]
pub struct Job {
    pub target_id: i64,
    pub account: Account,
    pub media_path: PathBuf,
    pub media_size: u64,
    pub media_mime: String,
    /// "video", "image", or "" for a text-only post.
    pub media_kind: String,
    pub thumb_path: Option<PathBuf>,
    pub title: String,
    pub caption: String,
    pub settings: serde_json::Value,
    pub session: Option<serde_json::Value>,
    pub external_id: Option<String>,
}

pub async fn publish(st: &AppState, job: &Job) -> Result<Outcome, PublishError> {
    match job.account.platform.as_str() {
        "youtube" => youtube::publish(st, job).await,
        "facebook" => facebook::publish(st, job).await,
        "tiktok" => tiktok::publish(st, job).await,
        "telegram" => telegram::publish(st, job).await,
        other => Err(PublishError::Fail(format!("Unknown platform {other}"))),
    }
}

pub async fn poll(st: &AppState, job: &Job) -> Result<Outcome, PublishError> {
    match job.account.platform.as_str() {
        "youtube" => youtube::poll(st, job).await,
        "facebook" => facebook::poll(st, job).await,
        "tiktok" => tiktok::poll(st, job).await,
        _ => Ok(Outcome::Published {
            external_id: job.external_id.clone().unwrap_or_default(),
            url: None,
            warning: None,
        }),
    }
}

pub async fn refresh(st: &AppState, acc: &Account, t: &Tokens) -> Result<String, PublishError> {
    match acc.platform.as_str() {
        "youtube" => youtube::refresh(st, acc, t).await,
        "tiktok" => tiktok::refresh(st, acc, t).await,
        // Facebook page tokens from a long-lived user token do not expire.
        _ => Ok(t.access.clone()),
    }
}

// ---------- OAuth ----------

pub fn redirect_uri(st: &AppState, provider: &str) -> String {
    format!("{}/oauth/{provider}/callback", st.cfg.base_url)
}

pub async fn oauth_start(State(st): State<AppState>, Path(provider): Path<String>) -> AppResult<Response> {
    if !PLATFORMS.contains(&provider.as_str()) {
        return Err(AppError::new(axum::http::StatusCode::NOT_FOUND, "Unknown platform"));
    }
    let state = random_hex(24);
    let verifier = random_hex(32);
    let url = match provider.as_str() {
        "youtube" => youtube::auth_url(&st, &state),
        "facebook" => facebook::auth_url(&st, &state),
        _ => tiktok::auth_url(&st, &state),
    };
    let url = match url {
        Ok(u) => u,
        Err(e) => return Ok(back_with(&format!("{e:#}"), false)),
    };
    let (s2, p2, v2, t) = (state.clone(), provider.clone(), verifier.clone(), now());
    st.db
        .call(move |c| {
            c.execute("DELETE FROM oauth_states WHERE created_at < ?1", [t - 600])?;
            c.execute(
                "INSERT INTO oauth_states(state,provider,verifier,created_at) VALUES(?1,?2,?3,?4)",
                rusqlite::params![s2, p2, v2, t],
            )?;
            Ok(())
        })
        .await?;
    Ok(Redirect::to(&url).into_response())
}

#[derive(Deserialize)]
pub struct Callback {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
    error_description: Option<String>,
}

fn back_with(msg: &str, ok: bool) -> Response {
    let kind = if ok { "ok" } else { "error" };
    Redirect::to(&format!("/?toast={}&kind={kind}", urlencoding::encode(msg))).into_response()
}

pub async fn oauth_callback(
    State(st): State<AppState>,
    Path(provider): Path<String>,
    Query(q): Query<Callback>,
) -> AppResult<Response> {
    if let Some(e) = q.error {
        return Ok(back_with(&format!("{provider}: {}", q.error_description.unwrap_or(e)), false));
    }
    let (Some(code), Some(state)) = (q.code, q.state) else {
        return Ok(back_with("Login was cancelled.", false));
    };
    let (p2, t) = (provider.clone(), now());
    let verifier: Option<String> = st
        .db
        .call(move |c| {
            use rusqlite::OptionalExtension;
            let v = c
                .query_row(
                    "SELECT verifier FROM oauth_states WHERE state=?1 AND provider=?2 AND created_at > ?3",
                    rusqlite::params![state, p2, t - 600],
                    |r| r.get::<_, Option<String>>(0),
                )
                .optional()?;
            c.execute("DELETE FROM oauth_states WHERE state=?1", [state])?;
            Ok(v.flatten())
        })
        .await?;
    let Some(_verifier) = verifier else {
        return Ok(back_with("Login link expired. Try connecting again.", false));
    };

    let found = match provider.as_str() {
        "youtube" => youtube::exchange_and_discover(&st, &code).await,
        "facebook" => facebook::exchange_and_discover(&st, &code).await,
        _ => tiktok::exchange_and_discover(&st, &code).await,
    };
    match found {
        Ok(list) if list.is_empty() => Ok(back_with(&format!("{provider}: no channels or pages found on that login."), false)),
        Ok(list) => {
            let names: Vec<String> = list.iter().map(|d| d.name.clone()).collect();
            for d in list {
                accounts::upsert(&st, &provider, d).await?;
            }
            Ok(back_with(&format!("Connected {}", names.join(", ")), true))
        }
        Err(e) => {
            tracing::warn!("oauth {provider}: {e:#}");
            Ok(back_with(&format!("{provider}: {e:#}"), false))
        }
    }
}

/// Read a provider error body into something a person can act on.
pub fn body_snippet(s: &str) -> String {
    let s = s.trim();
    if s.len() > 1500 {
        format!("{}…", &s[..s.floor_char_boundary(1500)])
    } else {
        s.to_string()
    }
}
