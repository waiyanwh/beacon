use std::collections::HashSet;
use std::ops::Deref;
use std::sync::Arc;

use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use minijinja::Environment;
use rust_embed::RustEmbed;
use serde::Serialize;
use sha2::Digest as _;
use tokio::sync::{Mutex, Notify};

use crate::config::Config;
use crate::db::Db;

#[derive(RustEmbed)]
#[folder = "templates/"]
struct Templates;

#[derive(RustEmbed)]
#[folder = "assets/"]
pub struct Assets;

pub struct Inner {
    pub cfg: Config,
    pub db: Db,
    pub crypto: crate::crypto::Crypto,
    pub tpl: Environment<'static>,
    /// tus upload ids currently receiving a PATCH (one writer per upload).
    pub upload_locks: Mutex<HashSet<String>>,
    pub http: reqwest::Client,
    /// Wakes the worker early (post now / retry).
    pub wake: Notify,
}

#[derive(Clone)]
pub struct AppState(pub Arc<Inner>);

impl Deref for AppState {
    type Target = Inner;
    fn deref(&self) -> &Inner {
        &self.0
    }
}

impl AppState {
    pub fn new(cfg: Config, db: Db) -> anyhow::Result<Self> {
        let mut tpl = Environment::new();
        for name in Templates::iter() {
            let file = Templates::get(&name).expect("embedded template");
            let src = String::from_utf8(file.data.into_owned())?;
            tpl.add_template_owned(name.to_string(), src)?;
        }
        tpl.add_filter("filesize", filesize);
        tpl.add_filter("duration", duration);
        // Cache-busting: a short hash of the embedded CSS+JS changes on every build that touches them.
        let mut h = sha2::Sha256::new();
        for f in ["app.css", "app.js"] {
            if let Some(a) = Assets::get(f) {
                sha2::Digest::update(&mut h, &a.data);
            }
        }
        let ver = hex::encode(&sha2::Digest::finalize(h)[..5]);
        tpl.add_global("asset_version", ver);
        tpl.add_global("app_version", env!("CARGO_PKG_VERSION"));
        let http = reqwest::Client::builder()
            .user_agent("beacon/0.1")
            .connect_timeout(std::time::Duration::from_secs(20))
            .build()?;
        let crypto = crate::crypto::Crypto::load(&cfg.data_dir)?;
        Ok(AppState(Arc::new(Inner {
            cfg,
            db,
            crypto,
            tpl,
            upload_locks: Mutex::new(HashSet::new()),
            http,
            wake: Notify::new(),
        })))
    }

    pub fn render(&self, name: &str, ctx: impl Serialize) -> Result<Html<String>, AppError> {
        let t = self.tpl.get_template(name)?;
        Ok(Html(t.render(minijinja::value::Serde(ctx))?))
    }
}

pub fn filesize(bytes: i64) -> String {
    let b = bytes as f64;
    const K: f64 = 1024.0;
    if b >= K * K * K {
        format!("{:.2} GB", b / (K * K * K))
    } else if b >= K * K {
        format!("{:.1} MB", b / (K * K))
    } else if b >= K {
        format!("{:.0} KB", b / K)
    } else {
        format!("{} B", bytes)
    }
}

pub fn duration(secs: f64) -> String {
    let s = secs.round() as i64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

pub fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

pub fn random_hex(n: usize) -> String {
    let mut buf = vec![0u8; n];
    rand::fill(&mut buf[..]);
    hex::encode(buf)
}

pub fn sha256_hex(s: &str) -> String {
    use sha2::Digest;
    hex::encode(sha2::Sha256::digest(s.as_bytes()))
}

/// Error that renders as a plain response and logs the cause.
pub struct AppError {
    pub status: StatusCode,
    pub msg: String,
}

impl AppError {
    pub fn new(status: StatusCode, msg: impl Into<String>) -> Self {
        AppError { status, msg: msg.into() }
    }
}

impl<E: Into<anyhow::Error>> From<E> for AppError {
    fn from(e: E) -> Self {
        let e: anyhow::Error = e.into();
        tracing::error!("{e:#}");
        AppError { status: StatusCode::INTERNAL_SERVER_ERROR, msg: format!("{e:#}") }
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        (self.status, [(header::CONTENT_TYPE, "text/plain; charset=utf-8")], self.msg).into_response()
    }
}

pub type AppResult<T> = Result<T, AppError>;

pub async fn serve_asset(axum::extract::Path(path): axum::extract::Path<String>) -> Response {
    match Assets::get(&path) {
        Some(file) => {
            let mime = mime_guess::from_path(&path).first_or_octet_stream();
            let mut headers = HeaderMap::new();
            headers.insert(header::CONTENT_TYPE, mime.as_ref().parse().unwrap());
            headers.insert(header::CACHE_CONTROL, "public, max-age=86400".parse().unwrap());
            (headers, file.data.into_owned()).into_response()
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// True when the request came from htmx (render a fragment, not a full page).
pub fn is_htmx(headers: &HeaderMap) -> bool {
    headers.contains_key("hx-request")
}
