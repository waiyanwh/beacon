use axum::extract::{Path, State};
use axum::response::{IntoResponse, Response};
use serde_json::json;

use crate::accounts;
use crate::app::{AppResult, AppState};

fn changed(msg: &str) -> Response {
    let trigger = json!({ "accounts-changed": { "message": msg } }).to_string();
    let mut res = axum::http::StatusCode::NO_CONTENT.into_response();
    res.headers_mut().insert("hx-trigger", trigger.parse().unwrap());
    res
}

pub async fn add_channel(State(st): State<AppState>) -> AppResult<Response> {
    Ok(st
        .render("add_channel.html", json!({ "platforms": crate::posts::platforms_ctx(&st) }))?
        .into_response())
}

pub async fn account_toggle(State(st): State<AppState>, Path(id): Path<i64>) -> AppResult<Response> {
    if let Some(a) = accounts::get(&st, id).await? {
        accounts::set_disabled(&st, id, !a.disabled).await?;
        return Ok(changed(if a.disabled { "Channel enabled." } else { "Channel disabled." }));
    }
    Ok(changed(""))
}

pub async fn account_delete(State(st): State<AppState>, Path(id): Path<i64>) -> AppResult<Response> {
    accounts::delete(&st, id).await?;
    Ok(changed("Channel removed. Its posts were removed too."))
}

pub async fn settings(State(st): State<AppState>) -> AppResult<Response> {
    let free = crate::tus::free_disk(&st.cfg.data_dir).unwrap_or(0) as i64;
    Ok(st
        .render(
            "settings.html",
            json!({
                "page": "settings",
                "free": free,
                "retention_days": st.cfg.retention_days,
                "base_url": st.cfg.base_url,
                "platforms": crate::posts::platforms_ctx(&st),
                "version": env!("CARGO_PKG_VERSION"),
            }),
        )?
        .into_response())
}

pub async fn privacy(State(st): State<AppState>) -> AppResult<Response> {
    Ok(st.render("privacy.html", json!({ "base_url": st.cfg.base_url }))?.into_response())
}

pub async fn terms(State(st): State<AppState>) -> AppResult<Response> {
    Ok(st.render("terms.html", json!({ "base_url": st.cfg.base_url }))?.into_response())
}
