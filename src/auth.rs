use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Redirect, Response};
use axum::Form;
use axum_extra::extract::cookie::{Cookie, CookieJar, SameSite};
use rusqlite::OptionalExtension;
use serde::Deserialize;
use serde_json::json;

use crate::app::{now, random_hex, sha256_hex, AppResult, AppState};
use crate::db::{kv_get, kv_set};

pub const COOKIE: &str = "beacon_sid";
const SESSION_DAYS: i64 = 30;
const FAIL_WINDOW: i64 = 15 * 60;
const FAIL_PER_IP: i64 = 5;
const FAIL_GLOBAL: i64 = 30;

pub fn hash_password(pw: &str) -> anyhow::Result<String> {
    let mut salt = [0u8; 16];
    rand::fill(&mut salt);
    let salt = SaltString::encode_b64(&salt).map_err(|e| anyhow::anyhow!("{e}"))?;
    Ok(Argon2::default()
        .hash_password(pw.as_bytes(), &salt)
        .map_err(|e| anyhow::anyhow!("{e}"))?
        .to_string())
}

fn verify_password(pw: &str, hash: &str) -> bool {
    PasswordHash::new(hash)
        .map(|h| Argon2::default().verify_password(pw.as_bytes(), &h).is_ok())
        .unwrap_or(false)
}

/// First run: take the password from BEACON_INITIAL_PASSWORD when none is set yet.
pub fn set_initial_password(db: &crate::db::Db, pw: &str) -> anyhow::Result<()> {
    anyhow::ensure!(pw.chars().count() >= 10, "BEACON_INITIAL_PASSWORD must be at least 10 characters");
    let hash = hash_password(pw)?;
    let set = db.blocking(|c| {
        if kv_get(c, "password_hash")?.is_some() {
            return Ok(false);
        }
        kv_set(c, "password_hash", &hash)?;
        Ok(true)
    })?;
    if set {
        tracing::info!("password set from BEACON_INITIAL_PASSWORD (you can remove it from .env now)");
    }
    Ok(())
}

pub fn set_password_cli(db: &crate::db::Db) -> anyhow::Result<()> {
    use std::io::{BufRead, Write};
    eprint!("New password (min 10 chars): ");
    std::io::stderr().flush().ok();
    let mut pw = String::new();
    std::io::stdin().lock().read_line(&mut pw)?;
    let pw = pw.trim_end_matches(['\r', '\n']);
    anyhow::ensure!(pw.chars().count() >= 10, "password must be at least 10 characters");
    let hash = hash_password(pw)?;
    db.blocking(|c| {
        kv_set(c, "password_hash", &hash)?;
        // Changing the password signs out every session.
        c.execute("DELETE FROM sessions", [])?;
        Ok(())
    })?;
    eprintln!("Password saved. All sessions signed out.");
    Ok(())
}

fn client_ip(headers: &HeaderMap) -> String {
    headers
        .get("cf-connecting-ip")
        .or_else(|| headers.get("x-forwarded-for"))
        .and_then(|v| v.to_str().ok())
        .map(|v| v.split(',').next().unwrap_or("").trim().to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "direct".into())
}

fn session_cookie(st: &AppState, token: String, max_age_days: i64) -> Cookie<'static> {
    Cookie::build((COOKIE, token))
        .path("/")
        .http_only(true)
        .secure(st.cfg.secure_cookie)
        .same_site(SameSite::Lax)
        .max_age(cookie::time::Duration::days(max_age_days))
        .build()
}

pub async fn login_page(State(st): State<AppState>) -> AppResult<Response> {
    let has_pw = st.db.call(|c| Ok(kv_get(c, "password_hash")?.is_some())).await?;
    Ok(st.render("login.html", json!({ "needs_setup": !has_pw }))?.into_response())
}

#[derive(Deserialize)]
pub struct LoginForm {
    password: String,
}

pub async fn login_post(
    State(st): State<AppState>,
    headers: HeaderMap,
    jar: CookieJar,
    Form(form): Form<LoginForm>,
) -> AppResult<Response> {
    let ip = client_ip(&headers);
    let t = now();
    let ip2 = ip.clone();
    let (hash, ip_fails, all_fails) = st
        .db
        .call(move |c| {
            c.execute("DELETE FROM login_failures WHERE at < ?1", [t - FAIL_WINDOW])?;
            let ip_fails: i64 =
                c.query_row("SELECT COUNT(*) FROM login_failures WHERE ip=?1", [&ip2], |r| r.get(0))?;
            let all: i64 = c.query_row("SELECT COUNT(*) FROM login_failures", [], |r| r.get(0))?;
            Ok((kv_get(c, "password_hash")?, ip_fails, all))
        })
        .await?;

    let render_err = |msg: &str| -> AppResult<Response> {
        Ok((
            StatusCode::UNAUTHORIZED,
            st.render("login.html", json!({ "error": msg, "needs_setup": false }))?,
        )
            .into_response())
    };

    if ip_fails >= FAIL_PER_IP || all_fails >= FAIL_GLOBAL {
        return render_err("Too many wrong passwords. Wait 15 minutes and try again.");
    }
    let Some(hash) = hash else {
        return render_err("No password set yet. Run: docker compose exec -it beacon beacon set-password");
    };

    let pw = form.password;
    let ok = tokio::task::spawn_blocking(move || verify_password(&pw, &hash)).await?;
    if !ok {
        st.db
            .call(move |c| {
                c.execute("INSERT INTO login_failures(ip,at) VALUES(?1,?2)", rusqlite::params![ip, t])?;
                Ok(())
            })
            .await?;
        return render_err("Wrong password.");
    }

    let token = random_hex(32);
    let th = sha256_hex(&token);
    st.db
        .call(move |c| {
            c.execute(
                "INSERT INTO sessions(token_hash,created_at,expires_at) VALUES(?1,?2,?3)",
                rusqlite::params![th, t, t + SESSION_DAYS * 86400],
            )?;
            c.execute("DELETE FROM sessions WHERE expires_at < ?1", [t])?;
            Ok(())
        })
        .await?;
    let jar = jar.add(session_cookie(&st, token, SESSION_DAYS));
    Ok((jar, Redirect::to("/")).into_response())
}

pub async fn logout(State(st): State<AppState>, jar: CookieJar) -> AppResult<Response> {
    if let Some(c) = jar.get(COOKIE) {
        let th = sha256_hex(c.value());
        st.db
            .call(move |c| {
                c.execute("DELETE FROM sessions WHERE token_hash=?1", [th])?;
                Ok(())
            })
            .await?;
    }
    let jar = jar.remove(Cookie::build(COOKIE).path("/").build());
    let mut res = (jar, Redirect::to("/login")).into_response();
    res.headers_mut().insert("hx-redirect", "/login".parse().unwrap());
    Ok(res)
}

fn is_public(path: &str) -> bool {
    path == "/login"
        || path == "/healthz"
        || path == "/privacy"
        || path == "/terms"
        || path == "/favicon.ico"
        || path.starts_with("/assets/")
}

/// Same-origin check for state-changing requests. Browsers always send Origin
/// on cross-site POST/PATCH/DELETE, so a mismatch means CSRF.
fn origin_ok(headers: &HeaderMap) -> bool {
    let host = headers.get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or("");
    match headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) {
        Some(origin) => {
            let o = origin.split("://").nth(1).unwrap_or("");
            !host.is_empty() && o.eq_ignore_ascii_case(host)
        }
        None => !matches!(
            headers.get("sec-fetch-site").and_then(|v| v.to_str().ok()),
            Some("cross-site") | Some("same-site")
        ),
    }
}

pub async fn require_auth(State(st): State<AppState>, jar: CookieJar, req: Request, next: Next) -> Response {
    // Agents authenticate with an API key (checked in the handler), not a cookie, so no CSRF risk.
    let p = req.uri().path();
    if p == "/mcp" || p.starts_with("/api/v1/") {
        return next.run(req).await;
    }
    let unsafe_method = !matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS);
    if unsafe_method && !origin_ok(req.headers()) {
        return (StatusCode::FORBIDDEN, "Cross-site request blocked").into_response();
    }
    let path = req.uri().path().to_string();
    if is_public(&path) {
        return next.run(req).await;
    }

    let token = jar.get(COOKIE).map(|c| c.value().to_string());
    let valid = match token.clone() {
        None => None,
        Some(tok) => {
            let th = sha256_hex(&tok);
            let t = now();
            st.db
                .call(move |c| {
                    let exp: Option<i64> = c
                        .query_row(
                            "SELECT expires_at FROM sessions WHERE token_hash=?1 AND expires_at > ?2",
                            rusqlite::params![th, t],
                            |r| r.get(0),
                        )
                        .optional()?;
                    // Sliding expiry: extend once a day at most.
                    if let Some(e) = exp {
                        if e - t < (SESSION_DAYS - 1) * 86400 {
                            c.execute(
                                "UPDATE sessions SET expires_at=?1 WHERE token_hash=?2",
                                rusqlite::params![t + SESSION_DAYS * 86400, th],
                            )?;
                            return Ok(Some(true));
                        }
                        return Ok(Some(false));
                    }
                    Ok(None)
                })
                .await
                .unwrap_or(None)
        }
    };

    match valid {
        Some(refreshed) => {
            let mut res = next.run(req).await;
            if refreshed {
                if let Some(tok) = token {
                    let c = session_cookie(&st, tok, SESSION_DAYS);
                    if let Ok(v) = c.to_string().parse() {
                        res.headers_mut().append(header::SET_COOKIE, v);
                    }
                }
            }
            res
        }
        None => {
            let wants_html = req
                .headers()
                .get(header::ACCEPT)
                .and_then(|v| v.to_str().ok())
                .map(|v| v.contains("text/html"))
                .unwrap_or(false);
            if req.headers().contains_key("hx-request") {
                let mut r = StatusCode::UNAUTHORIZED.into_response();
                r.headers_mut().insert("hx-redirect", "/login".parse().unwrap());
                r
            } else if *req.method() == Method::GET && wants_html {
                Redirect::to("/login").into_response()
            } else {
                (StatusCode::UNAUTHORIZED, "Sign in first").into_response()
            }
        }
    }
}
