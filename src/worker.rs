//! Scheduler: picks due targets, runs publishers, records results.
//! Restart-safe: active targets are simply picked again and the publisher
//! resumes from its saved session.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{Mutex, Semaphore};

use crate::accounts;
use crate::app::{now, AppState};
use crate::platform::{self, Job, Outcome, PublishError};

const TICK: Duration = Duration::from_secs(15);
/// Backoff for transient errors (seconds), then give up.
const BACKOFF: &[i64] = &[30, 120, 600, 1800, 3600, 3 * 3600];

pub fn spawn(st: AppState) {
    let uploads = Arc::new(Semaphore::new(st.cfg.upload_concurrency));
    let running: Arc<Mutex<HashSet<i64>>> = Arc::new(Mutex::new(HashSet::new()));
    let busy_accounts: Arc<Mutex<HashSet<i64>>> = Arc::new(Mutex::new(HashSet::new()));
    tokio::spawn(async move {
        loop {
            if let Err(e) = tick(&st, &uploads, &running, &busy_accounts).await {
                tracing::error!("worker tick: {e:#}");
            }
            tokio::select! {
                _ = tokio::time::sleep(TICK) => {},
                _ = st.wake.notified() => {},
            }
        }
    });
}

struct Due {
    target_id: i64,
    account_id: i64,
    state: String,
}

// The due list is a snapshot. Recheck the target before loading its content so
// an intervening edit, cancellation or channel disable cannot publish stale work.
fn claim(c: &rusqlite::Connection, due: &Due) -> rusqlite::Result<bool> {
    let changed = c.execute(
        "UPDATE post_targets SET state=CASE WHEN state='processing' THEN state ELSE 'uploading' END,
                next_retry_at=NULL, updated_at=?4
         WHERE id=?1 AND account_id=?2 AND state=?3
           AND account_id IN (SELECT id FROM accounts WHERE status='ok' AND disabled=0)
           AND ((state='scheduled' AND run_at<=?4)
             OR (state IN ('uploading','publishing','processing') AND COALESCE(next_retry_at,0)<=?4))",
        rusqlite::params![due.target_id, due.account_id, due.state, now()],
    )?;
    Ok(changed == 1)
}

async fn tick(
    st: &AppState,
    uploads: &Arc<Semaphore>,
    running: &Arc<Mutex<HashSet<i64>>>,
    busy_accounts: &Arc<Mutex<HashSet<i64>>>,
) -> anyhow::Result<()> {
    let t = now();
    let due: Vec<Due> = st
        .db
        .call(move |c| {
            let mut s = c.prepare(
                "SELECT t.id, t.account_id, t.state FROM post_targets t JOIN accounts a ON a.id=t.account_id
                 WHERE a.status='ok' AND a.disabled=0 AND (
                   (t.state='scheduled' AND t.run_at <= ?1)
                   OR (t.state IN ('uploading','publishing','processing') AND COALESCE(t.next_retry_at,0) <= ?1))
                 ORDER BY t.run_at, t.id LIMIT 50",
            )?;
            let v = s
                .query_map([t], |r| Ok(Due { target_id: r.get(0)?, account_id: r.get(1)?, state: r.get(2)? }))?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(v)
        })
        .await?;

    for d in due {
        if running.lock().await.contains(&d.target_id) {
            continue;
        }
        let polling = d.state == "processing";
        let permit = if polling {
            None
        } else {
            if busy_accounts.lock().await.contains(&d.account_id) {
                continue;
            }
            match uploads.clone().try_acquire_owned() {
                Ok(p) => Some(p),
                Err(_) => continue, // polls do not need an upload slot
            }
        };
        let Some(d) = st.db.call(move |c| Ok(claim(c, &d)?.then_some(d))).await? else {
            continue;
        };
        running.lock().await.insert(d.target_id);
        if !polling {
            busy_accounts.lock().await.insert(d.account_id);
        }
        let (st, running, busy) = (st.clone(), running.clone(), busy_accounts.clone());
        tokio::spawn(async move {
            let _permit = permit;
            if let Err(e) = run_target(&st, d.target_id, polling).await {
                tracing::error!("target {}: {e:#}", d.target_id);
            }
            running.lock().await.remove(&d.target_id);
            if !polling {
                busy.lock().await.remove(&d.account_id);
            }
            st.wake.notify_one();
        });
    }
    Ok(())
}

async fn load_job(st: &AppState, target_id: i64) -> anyhow::Result<Option<(Job, i64)>> {
    let row = st
        .db
        .call(move |c| {
            use rusqlite::OptionalExtension;
            Ok(c.query_row(
                "SELECT t.account_id, m.path, m.size, COALESCE(m.mime,'video/mp4'), th.path,
                        COALESCE(NULLIF(t.title,''), p.title), COALESCE(NULLIF(t.caption,''), p.caption),
                        t.settings_json, t.session_json, t.external_id, t.attempt, m.state, COALESCE(m.kind,'')
                 FROM post_targets t JOIN posts p ON p.id=t.post_id
                 LEFT JOIN media m ON m.id=p.media_id
                 LEFT JOIN media th ON th.id=p.thumbnail_media_id
                 WHERE t.id=?1",
                [target_id],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, Option<String>>(1)?,
                        r.get::<_, Option<i64>>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, Option<String>>(4)?,
                        r.get::<_, String>(5)?,
                        r.get::<_, String>(6)?,
                        r.get::<_, String>(7)?,
                        r.get::<_, Option<String>>(8)?,
                        r.get::<_, Option<String>>(9)?,
                        r.get::<_, i64>(10)?,
                        r.get::<_, Option<String>>(11)?,
                        r.get::<_, String>(12)?,
                    ))
                },
            )
            .optional()?)
        })
        .await?;
    let Some((account_id, path, size, mime, thumb, title, caption, settings, session, ext, attempt, mstate, kind)) = row
    else {
        return Ok(None);
    };
    let account = accounts::get(st, account_id).await?.ok_or_else(|| anyhow::anyhow!("account gone"))?;
    // Text-only posts (Facebook) have no media.
    let (path, size) = match (path, size) {
        (Some(p), Some(s)) => {
            anyhow::ensure!(mstate.as_deref() == Some("ready"), "The video is not fully uploaded yet.");
            (p, s)
        }
        _ => (String::new(), 0),
    };
    // A corrupt YouTube checkpoint is not a brand-new upload. Pass a
    // sentinel to the adapter so it can pause for an operator to reconcile.
    let session = session.and_then(|s| {
        serde_json::from_str(&s).ok().or_else(|| (account.platform == "youtube").then_some(serde_json::Value::Null))
    });
    Ok(Some((
        Job {
            target_id,
            account,
            media_path: PathBuf::from(path),
            media_size: size as u64,
            media_mime: mime,
            media_kind: kind,
            thumb_path: thumb.map(PathBuf::from),
            title,
            caption,
            settings: serde_json::from_str(&settings).unwrap_or_default(),
            session,
            external_id: ext,
        },
        attempt,
    )))
}

async fn set_state(st: &AppState, target_id: i64, sql: &'static str, params: Vec<rusqlite::types::Value>) -> anyhow::Result<()> {
    st.db
        .call(move |c| {
            let mut p = vec![rusqlite::types::Value::Integer(target_id)];
            p.extend(params);
            c.execute(sql, rusqlite::params_from_iter(p))?;
            Ok(())
        })
        .await
}

fn v<T: Into<rusqlite::types::Value>>(x: T) -> rusqlite::types::Value {
    x.into()
}

async fn log_attempt(st: &AppState, target_id: i64, started: i64, outcome: &str, msg: Option<String>) {
    let outcome = outcome.to_string();
    let _ = st
        .db
        .call(move |c| {
            c.execute(
                "INSERT INTO attempts(target_id,started_at,ended_at,outcome,raw_error) VALUES(?1,?2,?3,?4,?5)",
                rusqlite::params![target_id, started, now(), outcome, msg],
            )?;
            Ok(())
        })
        .await;
}

pub(crate) async fn run_target(st: &AppState, target_id: i64, polling: bool) -> anyhow::Result<()> {
    let started = now();
    let (job, attempt) = match load_job(st, target_id).await {
        Ok(Some(j)) => j,
        Ok(None) => return Ok(()),
        Err(e) => {
            let msg = format!("{e:#}");
            set_state(st, target_id, "UPDATE post_targets SET state='failed', last_error=?2, updated_at=?3 WHERE id=?1", vec![v(msg.clone()), v(now())]).await?;
            log_attempt(st, target_id, started, "failed", Some(msg)).await;
            return Ok(());
        }
    };
    tracing::info!("target {target_id}: {} -> {} ({})", if polling { "polling" } else { "publishing" }, job.account.name, job.account.platform);
    let res = if polling { platform::poll(st, &job).await } else { platform::publish(st, &job).await };

    match res {
        Ok(Outcome::Published { external_id, url, warning }) => {
            set_state(
                st,
                target_id,
                "UPDATE post_targets SET state='published', external_id=?2, external_url=?3, last_error=?4,
                   published_at=?5, session_json=NULL, next_retry_at=NULL, progress_bytes=?6, updated_at=?5 WHERE id=?1",
                vec![v(external_id.clone()), v(url), v(warning.clone()), v(now()), v(job.media_size as i64)],
            )
            .await?;
            // Only after the post is recorded as published: a crash here can skip the comment, never repeat it.
            let mut warning = warning;
            if job.account.platform == "facebook" {
                match platform::facebook::first_comment(st, &job, &external_id).await {
                    Some(Ok(id)) => tracing::info!("target {target_id}: first comment {id}"),
                    Some(Err(e)) => {
                        let w = format!("Posted, but the first comment was not added: {e}");
                        let w = match warning.take() {
                            Some(prev) => format!("{prev}\n{w}"),
                            None => w,
                        };
                        set_state(st, target_id, "UPDATE post_targets SET last_error=?2 WHERE id=?1", vec![v(w.clone())]).await?;
                        warning = Some(w);
                    }
                    None => {}
                }
            }
            log_attempt(st, target_id, started, "published", warning).await;
        }
        Ok(Outcome::Processing { external_id, url }) => {
            set_state(
                st,
                target_id,
                "UPDATE post_targets SET state='processing', external_id=?2, external_url=?3, next_retry_at=?4,
                   progress_bytes=?5, updated_at=?6 WHERE id=?1",
                vec![v(external_id), v(url), v(now() + 20), v(job.media_size as i64), v(now())],
            )
            .await?;
        }
        Ok(Outcome::InboxSent { external_id }) => {
            set_state(
                st,
                target_id,
                "UPDATE post_targets SET state='inbox_sent', external_id=?2, published_at=?3, session_json=NULL,
                   next_retry_at=NULL, progress_bytes=?4, updated_at=?3 WHERE id=?1",
                vec![v(external_id), v(now()), v(job.media_size as i64)],
            )
            .await?;
            log_attempt(st, target_id, started, "inbox_sent", None).await;
        }
        Err(PublishError::Retry { msg, after }) => {
            let attempt = attempt + 1;
            if after.is_none() && attempt as usize > BACKOFF.len() {
                set_state(
                    st,
                    target_id,
                    "UPDATE post_targets SET state='failed', attempt=?2, last_error=?3, updated_at=?4 WHERE id=?1",
                    vec![v(attempt), v(format!("Gave up after {attempt} tries.\n\n{msg}")), v(now())],
                )
                .await?;
            } else {
                let when = after.unwrap_or_else(|| now() + BACKOFF[(attempt as usize - 1).min(BACKOFF.len() - 1)]);
                let next_state = if polling { "processing" } else { "uploading" };
                set_state(
                    st,
                    target_id,
                    "UPDATE post_targets SET state=?2, attempt=?3, next_retry_at=?4, last_error=?5, updated_at=?6 WHERE id=?1",
                    vec![v(next_state.to_string()), v(attempt), v(when), v(msg.clone()), v(now())],
                )
                .await?;
            }
            log_attempt(st, target_id, started, "retry", Some(msg)).await;
        }
        Err(PublishError::Fail(msg)) => {
            set_state(st, target_id, "UPDATE post_targets SET state='failed', last_error=?2, updated_at=?3 WHERE id=?1", vec![v(msg.clone()), v(now())]).await?;
            log_attempt(st, target_id, started, "failed", Some(msg)).await;
        }
        Err(PublishError::Reauth(msg)) => {
            // Stays resumable: once the account is reconnected the worker picks it up again.
            set_state(st, target_id, "UPDATE post_targets SET last_error=?2, updated_at=?3 WHERE id=?1", vec![v(msg.clone()), v(now())]).await?;
            log_attempt(st, target_id, started, "reauth", Some(msg)).await;
        }
        Err(PublishError::Unknown(msg)) => {
            set_state(st, target_id, "UPDATE post_targets SET state='unknown', last_error=?2, updated_at=?3 WHERE id=?1", vec![v(msg.clone()), v(now())]).await?;
            log_attempt(st, target_id, started, "unknown", Some(msg)).await;
        }
    }
    Ok(())
}

/// Hourly housekeeping: delete videos whose posts are all finished and older than
/// the retention window, and abandoned partial uploads.
pub fn spawn_cleanup(st: AppState) {
    tokio::spawn(async move {
        loop {
            if let Err(e) = cleanup(&st).await {
                tracing::warn!("cleanup: {e:#}");
            }
            if std::env::var("BEACON_DISABLE_WORKER").is_err() {
                crate::analytics::refresh(&st, false).await;
            }
            tokio::time::sleep(Duration::from_secs(1800)).await;
        }
    });
}

async fn backup(st: &AppState) -> anyhow::Result<()> {
    let dir = st.cfg.data_dir.join("backups");
    tokio::fs::create_dir_all(&dir).await?;
    let name = format!("app-{}.db", chrono::Utc::now().format("%Y-%m-%d"));
    let path = dir.join(&name);
    if tokio::fs::metadata(&path).await.is_ok() {
        return Ok(());
    }
    let p = path.to_string_lossy().to_string();
    st.db
        .call(move |c| {
            c.execute("VACUUM INTO ?1", [p])?;
            Ok(())
        })
        .await?;
    tracing::info!("backup written: {name}");
    // Keep the newest 14.
    let mut files = vec![];
    let mut rd = tokio::fs::read_dir(&dir).await?;
    while let Some(e) = rd.next_entry().await? {
        let n = e.file_name().to_string_lossy().to_string();
        if n.starts_with("app-") && n.ends_with(".db") {
            files.push(n);
        }
    }
    files.sort();
    while files.len() > 14 {
        let old = files.remove(0);
        let _ = tokio::fs::remove_file(dir.join(old)).await;
    }
    Ok(())
}

// A draft without channels still owns its media, including custom thumbnails.
const EXPIRED_MEDIA: &str = "SELECT m.id FROM media m
    WHERE m.state='ready'
      AND EXISTS (SELECT 1 FROM posts p WHERE p.media_id=m.id OR p.thumbnail_media_id=m.id)
      AND NOT EXISTS (
        SELECT 1 FROM posts p LEFT JOIN post_targets x ON x.post_id=p.id
        WHERE (p.media_id=m.id OR p.thumbnail_media_id=m.id)
          AND (x.id IS NULL OR x.state NOT IN ('published','inbox_sent','canceled') OR COALESCE(x.published_at, x.updated_at) > ?1))";

async fn cleanup(st: &AppState) -> anyhow::Result<()> {
    if let Err(e) = backup(st).await {
        tracing::warn!("backup: {e:#}");
    }
    let t = now();
    let days = st.cfg.retention_days;
    let (done, stale): (Vec<String>, Vec<String>) = st
        .db
        .call(move |c| {
            let mut done = vec![];
            if days > 0 {
                let mut s = c.prepare(EXPIRED_MEDIA)?;
                done = s.query_map([t - days * 86400], |r| r.get(0))?.collect::<Result<Vec<String>, _>>()?;
            }
            let mut s = c.prepare("SELECT id FROM media WHERE state='uploading' AND updated_at < ?1 AND created_at < ?1")?;
            let stale = s.query_map([t - 48 * 3600], |r| r.get(0))?.collect::<Result<Vec<String>, _>>()?;
            Ok((done, stale))
        })
        .await?;
    for id in done {
        if let Some(m) = crate::media::get(st, &id).await? {
            tracing::info!("cleanup: removing {} ({} days after posting)", m.filename, days);
            crate::media::remove_files(st, &m).await;
            let id2 = id.clone();
            st.db
                .call(move |c| {
                    c.execute("UPDATE media SET state='deleted', updated_at=?2 WHERE id=?1", rusqlite::params![id2, now()])?;
                    Ok(())
                })
                .await?;
        }
    }
    for id in stale {
        // Only drop it if the partial file has not grown for 48 h.
        let part = st.cfg.tmp_dir().join(format!("{id}.part"));
        let idle = tokio::fs::metadata(&part)
            .await
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|m| m.elapsed().ok())
            .map(|e| e.as_secs() > 48 * 3600)
            .unwrap_or(true);
        if idle {
            let _ = tokio::fs::remove_file(&part).await;
            st.db
                .call(move |c| {
                    c.execute("DELETE FROM media WHERE id=?1 AND state='uploading'", [id])?;
                    Ok(())
                })
                .await?;
        }
    }
    Ok(())
}

#[test]
fn claim_rechecks_queue_before_publish() -> anyhow::Result<()> {
    let db = crate::db::Db::open(std::path::Path::new(":memory:"))?;
    db.blocking(|c| {
        c.execute_batch(
            "INSERT INTO accounts(platform,external_id,name,created_at,updated_at) VALUES('facebook','p','Page',0,0);
             INSERT INTO posts(caption,created_at,updated_at) VALUES('test',0,0);
             INSERT INTO post_targets(post_id,account_id,state,run_at,created_at,updated_at) VALUES(1,1,'scheduled',0,0,0);",
        )?;
        let due = Due { target_id: 1, account_id: 1, state: "scheduled".into() };
        c.execute("UPDATE post_targets SET state='canceled'", [])?;
        assert!(!claim(c, &due)?);
        c.execute("UPDATE post_targets SET state='scheduled', run_at=?1", [now() + 3600])?;
        assert!(!claim(c, &due)?);
        c.execute("UPDATE post_targets SET run_at=0", [])?;
        c.execute("UPDATE accounts SET disabled=1", [])?;
        assert!(!claim(c, &due)?);
        c.execute("UPDATE accounts SET disabled=0", [])?;
        assert!(claim(c, &due)?);
        assert!(!claim(c, &due)?);
        Ok(())
    })
}

#[test]
fn retention_protects_media_in_drafts_without_channels() -> anyhow::Result<()> {
    let db = crate::db::Db::open(std::path::Path::new(":memory:"))?;
    db.blocking(|c| {
        c.execute_batch(
            "INSERT INTO media(id,filename,path,size,state,created_at,updated_at) VALUES('m','v','v',10,'ready',0,0);
             INSERT INTO posts(media_id,created_at,updated_at) VALUES('m',0,0);",
        )?;
        let mut expired = c.prepare(EXPIRED_MEDIA)?;
        assert!(!expired.exists([100])?);
        c.execute_batch(
            "INSERT INTO accounts(platform,external_id,name,created_at,updated_at) VALUES('facebook','p','Page',0,0);
             INSERT INTO post_targets(post_id,account_id,state,published_at,created_at,updated_at) VALUES(1,1,'published',1,0,1);",
        )?;
        assert!(expired.exists([100])?);
        c.execute("INSERT INTO posts(thumbnail_media_id,created_at,updated_at) VALUES('m',0,0)", [])?;
        assert!(!expired.exists([100])?);
        Ok(())
    })
}
