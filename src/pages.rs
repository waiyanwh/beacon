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

// ---------- Telegram: connect a channel or group through the bot ----------

#[derive(serde::Deserialize)]
pub struct TelegramQuery {
    /// Reconnecting this channel: offer to check it again instead of a new /connect.
    channel: Option<i64>,
    #[serde(default)]
    code: String,
}

/// Step 1 and 2 of the Postiz-style flow: which bot to add, and the command to send in the chat.
pub async fn telegram_form(State(st): State<AppState>, axum::extract::Query(q): axum::extract::Query<TelegramQuery>) -> AppResult<Response> {
    use crate::platform::telegram;
    let existing = match q.channel {
        Some(id) => accounts::get(&st, id).await?.filter(|a| a.platform == "telegram"),
        None => None,
    };
    let (bot, error) = match telegram::bot_username(&st).await {
        Ok(b) => (Some(b), None),
        Err(e) => (None, Some(e.to_string())),
    };
    Ok(st
        .render(
            "telegram_connect.html",
            json!({ "bot": bot, "error": error, "code": crate::app::random_hex(4), "existing": existing }),
        )?
        .into_response())
}

async fn telegram_connected(st: &AppState, chat_id: &str) -> anyhow::Result<String> {
    let d = crate::platform::telegram::check_chat(st, chat_id).await?;
    let name = d.name.clone();
    accounts::upsert(st, "telegram", d).await?;
    st.wake.notify_one();
    Ok(name)
}

/// The dialog asks every two seconds whether the command has arrived.
pub async fn telegram_poll(State(st): State<AppState>, axum::extract::Query(q): axum::extract::Query<TelegramQuery>) -> AppResult<Response> {
    if q.code.len() != 8 || !q.code.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(crate::app::AppError::new(axum::http::StatusCode::BAD_REQUEST, "Invalid code"));
    }
    let problem = |msg: String| st.render("form_error.html", json!({ "error": msg })).map(IntoResponse::into_response);
    let chat = match crate::platform::telegram::find_connect(&st, &q.code).await {
        Ok(Some(chat)) => chat,
        Ok(None) => return Ok(axum::http::StatusCode::NO_CONTENT.into_response()),
        Err(e) => return problem(e.to_string()),
    };
    match telegram_connected(&st, &chat.to_string()).await {
        Ok(name) => Ok(changed(&format!("Connected {name}"))),
        Err(e) => problem(e.to_string()),
    }
}

/// "Check again" for a channel that needs reconnecting: the chat is known, only the bot's rights changed.
pub async fn telegram_recheck(State(st): State<AppState>, Path(id): Path<i64>) -> AppResult<Response> {
    let a = accounts::get(&st, id)
        .await?
        .filter(|a| a.platform == "telegram")
        .ok_or_else(|| crate::app::AppError::new(axum::http::StatusCode::NOT_FOUND, "No such channel"))?;
    match telegram_connected(&st, &a.external_id).await {
        Ok(name) => Ok(changed(&format!("Connected {name}"))),
        Err(e) => modal_error(&st, "#tg-status", &e.to_string()),
    }
}

/// Channel pictures Beacon saved itself. Names are made by Beacon: letters, digits, dash, one extension.
pub async fn avatar(State(st): State<AppState>, Path(name): Path<String>) -> Response {
    let ok = name.ends_with(".jpg") && name.len() <= 64 && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.') && name.matches('.').count() == 1;
    if !ok {
        return axum::http::StatusCode::NOT_FOUND.into_response();
    }
    match tokio::fs::read(st.cfg.avatar_dir().join(&name)).await {
        Ok(bytes) => ([(axum::http::header::CONTENT_TYPE, "image/jpeg"), (axum::http::header::CACHE_CONTROL, "private, max-age=86400")], bytes).into_response(),
        Err(_) => axum::http::StatusCode::NOT_FOUND.into_response(),
    }
}

pub async fn account_toggle(State(st): State<AppState>, Path(id): Path<i64>) -> AppResult<Response> {
    if let Some(a) = accounts::get(&st, id).await? {
        accounts::set_disabled(&st, id, !a.disabled).await?;
        if a.disabled {
            st.wake.notify_one();
        }
        return Ok(changed(if a.disabled { "Channel enabled. Queued posts will resume." } else { "Channel disabled. Queued posts are paused." }));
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

// ---------- customers ----------

#[derive(serde::Deserialize)]
pub struct NameForm {
    #[serde(default)]
    name: String,
    #[serde(default)]
    remove: Option<String>,
}

fn modal_error(st: &AppState, target: &str, msg: &str) -> AppResult<Response> {
    let mut res = st.render("form_error.html", json!({ "error": msg }))?.into_response();
    res.headers_mut().insert("hx-retarget", target.parse().unwrap());
    res.headers_mut().insert("hx-reswap", "innerHTML".parse().unwrap());
    Ok(res)
}

/// "Move / add to customer" for one channel.
pub async fn customer_form(State(st): State<AppState>, Path(id): Path<i64>) -> AppResult<Response> {
    let a = accounts::get(&st, id)
        .await?
        .ok_or_else(|| crate::app::AppError::new(axum::http::StatusCode::NOT_FOUND, "No such channel"))?;
    let customers = crate::customers::list(&st).await?;
    Ok(st.render("customer_form.html", json!({ "a": a, "customers": customers }))?.into_response())
}

pub async fn customer_save(
    State(st): State<AppState>,
    Path(id): Path<i64>,
    axum::Form(f): axum::Form<NameForm>,
) -> AppResult<Response> {
    let a = accounts::get(&st, id)
        .await?
        .ok_or_else(|| crate::app::AppError::new(axum::http::StatusCode::NOT_FOUND, "No such channel"))?;
    let name = if f.remove.is_some() { String::new() } else { crate::customers::clean_name(&f.name) };
    if name.is_empty() && f.remove.is_none() {
        return modal_error(&st, "#cust-error", "Type a customer name, or pick one from the list.");
    }
    crate::customers::assign(&st, id, &name).await?;
    Ok(changed(&if name.is_empty() {
        format!("{} removed from its customer.", a.name)
    } else {
        format!("{} moved to {name}.", a.name)
    }))
}

pub async fn customer_rename_form(State(st): State<AppState>, Path(id): Path<i64>) -> AppResult<Response> {
    let c = crate::customers::get(&st, id)
        .await?
        .ok_or_else(|| crate::app::AppError::new(axum::http::StatusCode::NOT_FOUND, "No such customer"))?;
    Ok(st.render("customer_rename.html", json!({ "c": c }))?.into_response())
}

pub async fn customer_rename(
    State(st): State<AppState>,
    Path(id): Path<i64>,
    axum::Form(f): axum::Form<NameForm>,
) -> AppResult<Response> {
    if crate::customers::clean_name(&f.name).is_empty() {
        return modal_error(&st, "#cust-error", "Give the customer a name.");
    }
    crate::customers::rename(&st, id, &f.name).await?;
    Ok(changed("Customer updated."))
}

pub async fn customer_new_form(State(st): State<AppState>) -> AppResult<Response> {
    Ok(st.render("customer_new.html", json!({}))?.into_response())
}

pub async fn customer_create(State(st): State<AppState>, axum::Form(f): axum::Form<NameForm>) -> AppResult<Response> {
    match crate::customers::create(&st, &f.name).await {
        Ok(_) => Ok(changed(&format!("Customer {} created. Drag channels onto it.", crate::customers::clean_name(&f.name)))),
        Err(e) => modal_error(&st, "#cust-error", &e.to_string()),
    }
}

pub async fn customer_delete(State(st): State<AppState>, Path(id): Path<i64>) -> AppResult<Response> {
    let c = crate::customers::get(&st, id)
        .await?
        .ok_or_else(|| crate::app::AppError::new(axum::http::StatusCode::NOT_FOUND, "No such customer"))?;
    crate::customers::delete(&st, id).await?;
    Ok(changed(&format!("Customer {} deleted. Its channels are still connected.", c.name)))
}
