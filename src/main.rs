mod accounts;
mod analytics;
mod api;
mod app;
mod auth;
mod config;
mod crypto;
mod customers;
mod db;
mod mcp;
mod media;
mod pages;
mod platform;
mod posts;
mod tus;
mod worker;
#[cfg(test)]
mod mock_tests;

use axum::extract::DefaultBodyLimit;
use axum::routing::{delete, get, post};
use axum::Router;
use tower_http::set_header::SetResponseHeaderLayer;

use crate::app::AppState;

/// `docker compose exec` runs as root: hand anything it created in the data
/// folder back to the folder's owner, so the server can still write to it.
#[cfg(unix)]
fn give_back_files(dir: &std::path::Path) {
    use std::os::unix::fs::MetadataExt;
    if unsafe { libc::geteuid() } != 0 {
        return;
    }
    let Ok(m) = std::fs::metadata(dir) else { return };
    if m.uid() == 0 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        if e.metadata().map(|x| x.uid() == 0).unwrap_or(false) {
            let _ = std::os::unix::fs::chown(e.path(), Some(m.uid()), Some(m.gid()));
        }
    }
}

#[cfg(not(unix))]
fn give_back_files(_: &std::path::Path) {}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "beacon=info,tower_http=warn".into()),
        )
        .init();

    let cfg = config::Config::from_env();
    for d in [cfg.data_dir.clone(), cfg.media_dir(), cfg.tmp_dir(), cfg.thumb_dir()] {
        std::fs::create_dir_all(&d)?;
    }
    let db = db::Db::open(&cfg.data_dir.join("app.db"))?;

    match std::env::args().nth(1).as_deref() {
        Some("set-password") => {
            let r = auth::set_password_cli(&db);
            drop(db);
            give_back_files(&cfg.data_dir);
            return r;
        }
        Some("serve") | None => {}
        Some(other) => anyhow::bail!("unknown command {other}. Use: beacon [serve|set-password]"),
    }

    if let Ok(pw) = std::env::var("BEACON_INITIAL_PASSWORD") {
        if !pw.trim().is_empty() {
            auth::set_initial_password(&db, pw.trim())?;
        }
    }

    let st = AppState::new(cfg.clone(), db)?;

    let uploads = Router::new()
        .route("/api/uploads", post(tus::create).options(tus::options))
        .route(
            "/api/uploads/{id}",
            axum::routing::head(tus::head).patch(tus::patch).delete(tus::delete).options(tus::options),
        )
        .layer(DefaultBodyLimit::disable());

    let app = Router::new()
        .route("/", get(posts::calendar))
        .route("/posts/new", get(posts::new_form))
        .route("/posts", post(posts::create))
        .route("/posts/{id}", get(posts::show).post(posts::update))
        .route("/posts/{id}/edit", get(posts::edit_form))
        .route("/posts/{id}/delete", post(posts::delete))
        .route("/posts/{id}/move", post(posts::move_post))
        .route("/targets/{id}/retry", post(posts::retry))
        .route("/targets/{id}/cancel", post(posts::cancel))
        .route("/targets/{id}/done", post(posts::mark_done))
        .route("/channels/add", get(pages::add_channel))
        .route("/channels/telegram", get(pages::telegram_form))
        .route("/channels/telegram/poll", get(pages::telegram_poll))
        .route("/accounts/{id}/telegram-check", post(pages::telegram_recheck))
        .route("/avatars/{name}", get(pages::avatar))
        .route("/accounts/{id}/toggle", post(pages::account_toggle))
        .route("/accounts/{id}/delete", post(pages::account_delete))
        .route("/accounts/{id}/customer", get(pages::customer_form).post(pages::customer_save))
        .route("/customers/{id}/rename", get(pages::customer_rename_form).post(pages::customer_rename))
        .route("/customers/new", get(pages::customer_new_form))
        .route("/customers", post(pages::customer_create))
        .route("/customers/{id}/delete", post(pages::customer_delete))
        .route("/settings", get(pages::settings))
        .route("/agent", get(api::page))
        .route("/agent/skill.md", get(api::skill))
        .route("/agent/keys", post(api::create_key))
        .route("/agent/keys/{id}/delete", post(api::delete_key))
        .route("/analytics", get(analytics::page))
        .route("/analytics/refresh", post(analytics::refresh_now))
        .route("/mcp", post(mcp::post).get(mcp::get))
        .route("/api/v1/media", axum::routing::put(api::upload).layer(axum::extract::DefaultBodyLimit::disable()))
        .route("/api/v1/media/import", post(api::import))
        .route("/api/v1/media/{id}", get(api::get_media))
        .route("/privacy", get(pages::privacy))
        .route("/terms", get(pages::terms))
        .route("/healthz", get(|| async { "ok" }))
        .route("/favicon.ico", get(|| async { axum::response::Redirect::permanent("/assets/favicon.png") }))
        .route("/login", get(auth::login_page).post(auth::login_post))
        .route("/logout", post(auth::logout))
        .route("/media", get(media::page))
        .route("/media/picker", get(media::picker))
        .route("/media/{id}", delete(media::delete))
        .route("/media/{id}/card", get(media::card))
        .route("/media/{id}/thumb", get(media::thumb))
        .route("/media/{id}/file", get(media::file))
        .route("/oauth/{provider}/start", get(platform::oauth_start))
        .route("/oauth/{provider}/callback", get(platform::oauth_callback))
        .route("/assets/{*path}", get(app::serve_asset))
        .merge(uploads)
        .layer(axum::middleware::from_fn_with_state(st.clone(), auth::require_auth))
        .layer(SetResponseHeaderLayer::if_not_present(
            axum::http::header::X_FRAME_OPTIONS,
            axum::http::HeaderValue::from_static("DENY"),
        ))
        .layer(SetResponseHeaderLayer::if_not_present(
            axum::http::header::CONTENT_SECURITY_POLICY,
            axum::http::HeaderValue::from_static(
                "default-src 'self'; img-src 'self' data: https:; media-src 'self' blob:; style-src 'self' 'unsafe-inline'; frame-ancestors 'none'",
            ),
        ))
        .layer(SetResponseHeaderLayer::if_not_present(
            axum::http::header::REFERRER_POLICY,
            axum::http::HeaderValue::from_static("same-origin"),
        ))
        .with_state(st.clone());

    if std::env::var("BEACON_DISABLE_WORKER").is_ok_and(|v| v == "1") {
        tracing::warn!("worker disabled (BEACON_DISABLE_WORKER=1): nothing will be published");
    } else {
        worker::spawn(st.clone());
    }
    worker::spawn_cleanup(st.clone());

    let listener = tokio::net::TcpListener::bind(&cfg.bind).await?;
    tracing::info!("Beacon listening on {} ({})", cfg.bind, cfg.base_url);
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown())
        .await?;
    Ok(())
}

async fn shutdown() {
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .expect("SIGTERM handler");
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {},
        _ = term.recv() => {},
    }
    tracing::info!("shutting down");
}
