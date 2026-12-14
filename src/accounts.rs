use anyhow::{anyhow, Result};
use rusqlite::OptionalExtension;
use serde::Serialize;

use crate::app::{now, AppState};
use crate::platform;

#[derive(Serialize, Clone, Debug)]
pub struct Account {
    pub id: i64,
    pub platform: String,
    pub external_id: String,
    pub name: String,
    pub username: Option<String>,
    pub avatar_url: Option<String>,
    pub expires_at: Option<i64>,
    pub refresh_expires_at: Option<i64>,
    pub status: String,
    pub status_detail: Option<String>,
    pub disabled: bool,
    pub meta: serde_json::Value,
    pub customer_id: Option<i64>,
    pub customer: Option<String>,
}

const COLS: &str = "a.id,a.platform,a.external_id,a.name,a.username,a.avatar_url,a.expires_at,a.refresh_expires_at,a.status,a.status_detail,a.disabled,a.meta_json,a.customer_id,cu.name";
const FROM: &str = "accounts a LEFT JOIN customers cu ON cu.id=a.customer_id";

fn row(r: &rusqlite::Row) -> rusqlite::Result<Account> {
    Ok(Account {
        id: r.get(0)?,
        platform: r.get(1)?,
        external_id: r.get(2)?,
        name: r.get(3)?,
        username: r.get(4)?,
        avatar_url: r.get(5)?,
        expires_at: r.get(6)?,
        refresh_expires_at: r.get(7)?,
        status: r.get(8)?,
        status_detail: r.get(9)?,
        disabled: r.get::<_, i64>(10)? != 0,
        meta: serde_json::from_str(&r.get::<_, String>(11)?).unwrap_or_default(),
        customer_id: r.get(12)?,
        customer: r.get(13)?,
    })
}

pub async fn list(st: &AppState) -> Result<Vec<Account>> {
    st.db
        .call(|c| {
            let mut s = c.prepare(&format!(
                "SELECT {COLS} FROM {FROM} ORDER BY cu.name IS NOT NULL, cu.name COLLATE NOCASE,
                   CASE a.platform WHEN 'youtube' THEN 0 WHEN 'facebook' THEN 1 WHEN 'tiktok' THEN 2 ELSE 3 END, a.name COLLATE NOCASE"
            ))?;
            let v = s.query_map([], row)?.collect::<Result<Vec<_>, _>>()?;
            Ok(v)
        })
        .await
}

pub async fn get(st: &AppState, id: i64) -> Result<Option<Account>> {
    st.db
        .call(move |c| Ok(c.query_row(&format!("SELECT {COLS} FROM {FROM} WHERE a.id=?1"), [id], row).optional()?))
        .await
}

/// What a platform hands back after OAuth for each discovered channel/page/user.
#[derive(Debug, Clone)]
pub struct Discovered {
    pub external_id: String,
    pub name: String,
    pub username: Option<String>,
    pub avatar_url: Option<String>,
    pub access_token: String,
    pub refresh_token: Option<String>,
    /// Facebook: the long-lived user token (pages get their own page token).
    pub user_token: Option<String>,
    pub expires_at: Option<i64>,
    pub refresh_expires_at: Option<i64>,
    pub scopes: Option<String>,
    pub meta: serde_json::Value,
}

pub async fn upsert(st: &AppState, platform: &str, d: Discovered) -> Result<i64> {
    let platform = platform.to_string();
    let crypto = st.crypto.clone();
    st.db
        .call(move |c| {
            let t = now();
            let tx = c.transaction()?;
            tx.execute(
                "INSERT INTO accounts(platform,external_id,name,username,avatar_url,status,meta_json,created_at,updated_at)
                 VALUES(?1,?2,?3,?4,?5,'ok',?6,?7,?7)
                 ON CONFLICT(platform,external_id) DO UPDATE SET
                   name=excluded.name, username=excluded.username, avatar_url=excluded.avatar_url,
                   status='ok', status_detail=NULL, meta_json=excluded.meta_json, updated_at=excluded.updated_at",
                rusqlite::params![platform, d.external_id, d.name, d.username, d.avatar_url, d.meta.to_string(), t],
            )?;
            let id: i64 = tx.query_row(
                "SELECT id FROM accounts WHERE platform=?1 AND external_id=?2",
                rusqlite::params![platform, d.external_id],
                |r| r.get(0),
            )?;
            let enc = |col: &str, v: &Option<String>| -> Result<Option<Vec<u8>>> {
                v.as_ref().map(|s| crypto.encrypt(&format!("{id}:{col}"), s)).transpose()
            };
            let access = enc("access", &Some(d.access_token.clone()))?;
            let refresh = enc("refresh", &d.refresh_token)?;
            let user = enc("user", &d.user_token)?;
            tx.execute(
                "UPDATE accounts SET access_token_enc=?2,
                   refresh_token_enc=COALESCE(?3, refresh_token_enc),
                   user_token_enc=COALESCE(?4, user_token_enc),
                   expires_at=?5, refresh_expires_at=COALESCE(?6, refresh_expires_at), scopes=COALESCE(?7, scopes)
                 WHERE id=?1",
                rusqlite::params![id, access, refresh, user, d.expires_at, d.refresh_expires_at, d.scopes],
            )?;
            tx.commit()?;
            Ok(id)
        })
        .await
}

pub struct Tokens {
    pub access: String,
    pub refresh: Option<String>,
    pub user: Option<String>,
    pub expires_at: Option<i64>,
}

pub async fn tokens(st: &AppState, id: i64) -> Result<Tokens> {
    let crypto = st.crypto.clone();
    st.db
        .call(move |c| {
            let (a, r, u, e): (Option<Vec<u8>>, Option<Vec<u8>>, Option<Vec<u8>>, Option<i64>) = c.query_row(
                "SELECT access_token_enc, refresh_token_enc, user_token_enc, expires_at FROM accounts WHERE id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )?;
            let dec = |col: &str, v: Option<Vec<u8>>| -> Result<Option<String>> {
                v.map(|b| crypto.decrypt(&format!("{id}:{col}"), &b)).transpose()
            };
            Ok(Tokens {
                access: dec("access", a)?.ok_or_else(|| anyhow!("account has no token"))?,
                refresh: dec("refresh", r)?,
                user: dec("user", u)?,
                expires_at: e,
            })
        })
        .await
}

pub async fn store_refreshed(
    st: &AppState,
    id: i64,
    access: &str,
    refresh: Option<&str>,
    expires_at: Option<i64>,
    refresh_expires_at: Option<i64>,
) -> Result<()> {
    let a = st.crypto.encrypt(&format!("{id}:access"), access)?;
    let r = refresh.map(|r| st.crypto.encrypt(&format!("{id}:refresh"), r)).transpose()?;
    st.db
        .call(move |c| {
            c.execute(
                "UPDATE accounts SET access_token_enc=?2, refresh_token_enc=COALESCE(?3, refresh_token_enc),
                   expires_at=?4, refresh_expires_at=COALESCE(?5, refresh_expires_at),
                   status='ok', status_detail=NULL, updated_at=?6 WHERE id=?1",
                rusqlite::params![id, a, r, expires_at, refresh_expires_at, now()],
            )?;
            Ok(())
        })
        .await
}

pub async fn mark_reauth(st: &AppState, id: i64, detail: &str) -> Result<()> {
    let detail = detail.to_string();
    st.db
        .call(move |c| {
            c.execute(
                "UPDATE accounts SET status='needs_reauth', status_detail=?2, updated_at=?3 WHERE id=?1",
                rusqlite::params![id, detail, now()],
            )?;
            Ok(())
        })
        .await
}

/// A usable access token, refreshed first when it expires within 5 minutes.
pub async fn access_token(st: &AppState, acc: &Account) -> Result<String, platform::PublishError> {
    let t = tokens(st, acc.id).await.map_err(|e| platform::PublishError::Fail(format!("{e:#}")))?;
    let fresh = t.expires_at.map(|e| e - now() > 300).unwrap_or(true);
    if fresh {
        return Ok(t.access);
    }
    platform::refresh(st, acc, &t).await
}

pub async fn set_disabled(st: &AppState, id: i64, disabled: bool) -> Result<()> {
    st.db
        .call(move |c| {
            c.execute("UPDATE accounts SET disabled=?2 WHERE id=?1", rusqlite::params![id, disabled as i64])?;
            Ok(())
        })
        .await
}

pub async fn delete(st: &AppState, id: i64) -> Result<()> {
    st.db
        .call(move |c| {
            c.execute("DELETE FROM accounts WHERE id=?1", [id])?;
            Ok(())
        })
        .await
}
