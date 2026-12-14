//! Analytics: per-post numbers (views, likes, comments, shares) and daily channel snapshots.
//! Collected every few hours by the worker; read by the Analytics page and the MCP tool.

use std::time::Duration;

use axum::extract::{Query, State};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::accounts::{self, Account};
use crate::app::{now, AppResult, AppState};
use crate::platform::host;

const REFRESH_EVERY: i64 = 3 * 3600;
const LOOKBACK_DAYS: i64 = 90;

#[derive(Default, Debug)]
struct Nums {
    views: Option<i64>,
    likes: Option<i64>,
    comments: Option<i64>,
    shares: Option<i64>,
}

fn num(v: &Value) -> Option<i64> {
    v.as_i64().or_else(|| v.as_str().and_then(|s| s.parse().ok()))
}

async fn get(st: &AppState, url: &str, bearer: Option<&str>) -> anyhow::Result<Value> {
    let mut r = st.http.get(url).timeout(Duration::from_secs(60));
    if let Some(b) = bearer {
        r = r.bearer_auth(b);
    }
    let res = r.send().await?;
    let status = res.status();
    let v: Value = res.json().await.unwrap_or(Value::Null);
    if !status.is_success() || v.get("error").is_some_and(|e| !e.is_null() && e["code"] != "ok") {
        anyhow::bail!("{status}: {}", crate::platform::body_snippet(&v.to_string()));
    }
    Ok(v)
}

/// Published targets of this account within the look-back window: (target_id, external_id, fb session kind).
async fn published(st: &AppState, account_id: i64) -> anyhow::Result<Vec<(i64, String, String)>> {
    let since = now() - LOOKBACK_DAYS * 86400;
    st.db
        .call(move |c| {
            let mut s = c.prepare(
                "SELECT id, external_id, COALESCE(json_extract(session_json,'$.kind'), '') FROM post_targets
                 WHERE account_id=?1 AND state='published' AND external_id IS NOT NULL AND COALESCE(published_at,0) > ?2",
            )?;
            let rows = s.query_map(rusqlite::params![account_id, since], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<Result<Vec<_>, _>>()?;
            Ok(rows)
        })
        .await
}

async fn store_post(st: &AppState, target_id: i64, n: Nums, error: Option<String>) -> anyhow::Result<()> {
    st.db
        .call(move |c| {
            c.execute(
                "INSERT INTO post_metrics(target_id,views,likes,comments,shares,error,updated_at) VALUES(?1,?2,?3,?4,?5,?6,?7)
                 ON CONFLICT(target_id) DO UPDATE SET
                   views=COALESCE(excluded.views,views), likes=COALESCE(excluded.likes,likes),
                   comments=COALESCE(excluded.comments,comments), shares=COALESCE(excluded.shares,shares),
                   error=excluded.error, updated_at=excluded.updated_at",
                rusqlite::params![target_id, n.views, n.likes, n.comments, n.shares, error, now()],
            )?;
            Ok(())
        })
        .await
}

async fn store_channel(st: &AppState, account_id: i64, followers: Option<i64>, total_views: Option<i64>, media_count: Option<i64>) -> anyhow::Result<()> {
    let day = chrono::Utc::now().format("%Y-%m-%d").to_string();
    st.db
        .call(move |c| {
            c.execute(
                "INSERT INTO channel_metrics(account_id,day,followers,total_views,media_count,updated_at) VALUES(?1,?2,?3,?4,?5,?6)
                 ON CONFLICT(account_id,day) DO UPDATE SET followers=excluded.followers, total_views=excluded.total_views,
                   media_count=excluded.media_count, updated_at=excluded.updated_at",
                rusqlite::params![account_id, day, followers, total_views, media_count, now()],
            )?;
            Ok(())
        })
        .await
}

async fn youtube(st: &AppState, acc: &Account) -> anyhow::Result<()> {
    let tok = accounts::access_token(st, acc).await.map_err(|e| anyhow::anyhow!("{e:?}"))?;
    let api = format!("{}/youtube/v3", host("https://www.googleapis.com"));
    let ch = get(st, &format!("{api}/channels?part=statistics&id={}", acc.external_id), Some(&tok)).await?;
    let s = &ch["items"][0]["statistics"];
    store_channel(st, acc.id, num(&s["subscriberCount"]), num(&s["viewCount"]), num(&s["videoCount"])).await?;
    let targets = published(st, acc.id).await?;
    for chunk in targets.chunks(50) {
        let ids: Vec<&str> = chunk.iter().map(|t| t.1.as_str()).collect();
        let v = get(st, &format!("{api}/videos?part=statistics&id={}", ids.join(",")), Some(&tok)).await?;
        for (tid, vid, _) in chunk {
            let item = v["items"].as_array().and_then(|a| a.iter().find(|i| i["id"] == vid.as_str()));
            match item {
                Some(i) => {
                    let s = &i["statistics"];
                    store_post(st, *tid, Nums { views: num(&s["viewCount"]), likes: num(&s["likeCount"]), comments: num(&s["commentCount"]), shares: None }, None).await?
                }
                None => store_post(st, *tid, Nums::default(), Some("Video not found (deleted or private to another account).".into())).await?,
            }
        }
    }
    Ok(())
}

async fn facebook(st: &AppState, acc: &Account) -> anyhow::Result<()> {
    let tok = accounts::access_token(st, acc).await.map_err(|e| anyhow::anyhow!("{e:?}"))?;
    let ver = std::env::var("FACEBOOK_GRAPH_VERSION").unwrap_or_else(|_| "v27.0".into());
    let g = format!("{}/{ver}", host("https://graph.facebook.com"));
    let t = urlencoding::encode(&tok).to_string();
    let page = get(st, &format!("{g}/{}?fields=followers_count,fan_count&access_token={t}", acc.external_id), None).await?;
    store_channel(st, acc.id, num(&page["followers_count"]).or(num(&page["fan_count"])), None, None).await?;
    const ENGAGE: &str = "reactions.summary(total_count).limit(0),comments.summary(total_count).limit(0),shares";
    for (tid, ext, kind) in published(st, acc.id).await? {
        if kind.starts_with("story") {
            continue; // Stories expire after 24 h and have no public counters.
        }
        let r: anyhow::Result<Nums> = async {
            let mut n = Nums::default();
            // Text/photo posts carry a "{page}_{post}" id; videos have their own id and a separate Page post.
            let post_id = if ext.contains('_') {
                ext.clone()
            } else {
                let v = get(st, &format!("{g}/{ext}?fields=post_id&access_token={t}"), None).await?;
                if let Ok(ins) = get(st, &format!("{g}/{ext}/video_insights?metric=total_video_views&access_token={t}"), None).await {
                    n.views = num(&ins["data"][0]["values"][0]["value"]);
                }
                format!("{}_{}", acc.external_id, v["post_id"].as_str().unwrap_or_default())
            };
            let v = get(st, &format!("{g}/{post_id}?fields={ENGAGE}&access_token={t}"), None).await?;
            n.likes = num(&v["reactions"]["summary"]["total_count"]);
            n.comments = num(&v["comments"]["summary"]["total_count"]);
            n.shares = num(&v["shares"]["count"]).or(Some(0));
            Ok(n)
        }
        .await;
        match r {
            Ok(n) => store_post(st, tid, n, None).await?,
            Err(e) => store_post(st, tid, Nums::default(), Some(format!("{e:#}"))).await?,
        }
    }
    Ok(())
}

async fn tiktok(st: &AppState, acc: &Account) -> anyhow::Result<()> {
    let tok = accounts::access_token(st, acc).await.map_err(|e| anyhow::anyhow!("{e:?}"))?;
    let api = format!("{}/v2", host("https://open.tiktokapis.com"));
    // Needs the user.info.stats permission; without it TikTok answers with scope_not_authorized.
    let v = get(st, &format!("{api}/user/info/?fields=follower_count,likes_count,video_count"), Some(&tok)).await?;
    let u = &v["data"]["user"];
    store_channel(st, acc.id, num(&u["follower_count"]), num(&u["likes_count"]), num(&u["video_count"])).await?;
    Ok(())
}

/// Telegram bots can read the member count, but not views or reactions of a post.
async fn telegram(st: &AppState, acc: &Account) -> anyhow::Result<()> {
    let members = crate::platform::telegram::member_count(st, acc).await?;
    store_channel(st, acc.id, members, None, None).await
}

async fn kv(st: &AppState, k: &str) -> anyhow::Result<Option<String>> {
    let k = k.to_string();
    st.db.call(move |c| crate::db::kv_get(c, &k)).await
}
async fn kv_put(st: &AppState, k: &str, v: &str) -> anyhow::Result<()> {
    let (k, v) = (k.to_string(), v.to_string());
    st.db.call(move |c| crate::db::kv_set(c, &k, &v)).await
}

/// Refresh every channel. Errors are kept per channel so one broken login doesn't stop the rest.
pub async fn refresh(st: &AppState, force: bool) {
    let last: i64 = kv(st, "analytics_at").await.ok().flatten().and_then(|s| s.parse().ok()).unwrap_or(0);
    if !force && now() - last < REFRESH_EVERY {
        return;
    }
    let _ = kv_put(st, "analytics_at", &now().to_string()).await;
    let Ok(list) = accounts::list(st).await else { return };
    for acc in list.iter().filter(|a| !a.disabled && a.status == "ok") {
        let r = match acc.platform.as_str() {
            "youtube" => youtube(st, acc).await,
            "facebook" => facebook(st, acc).await,
            "tiktok" => tiktok(st, acc).await,
            "telegram" => telegram(st, acc).await,
            _ => Ok(()),
        };
        let msg = r.err().map(|e| format!("{e:#}"));
        if let Some(m) = &msg {
            tracing::warn!("analytics {} ({}): {m}", acc.name, acc.platform);
        }
        let _ = kv_put(st, &format!("analytics_err_{}", acc.id), msg.as_deref().unwrap_or("")).await;
    }
}

/// Everything the Analytics page and the MCP tool show.
pub async fn summary(st: &AppState, channel: Option<i64>, days: i64) -> anyhow::Result<Value> {
    let since = now() - days.clamp(1, 3650) * 86400;
    let since_day = chrono::DateTime::from_timestamp(since, 0).unwrap_or_default().format("%Y-%m-%d").to_string();
    let (posts, series) = st
        .db
        .call(move |c| {
            let mut s = c.prepare(
                "SELECT t.id, p.id, COALESCE(NULLIF(t.title,''), p.title), COALESCE(NULLIF(t.caption,''), p.caption), a.id, a.name, a.platform,
                        t.published_at, t.external_url, m.views, m.likes, m.comments, m.shares, m.updated_at, m.error
                 FROM post_targets t JOIN posts p ON p.id=t.post_id JOIN accounts a ON a.id=t.account_id
                 LEFT JOIN post_metrics m ON m.target_id=t.id
                 WHERE t.state='published' AND COALESCE(t.published_at,0) >= ?1 AND (?2 IS NULL OR a.id=?2)
                 ORDER BY t.published_at DESC",
            )?;
            let posts = s
                .query_map(rusqlite::params![since, channel], |r| {
                    let title: String = r.get(2)?;
                    let caption: String = r.get(3)?;
                    let label = if title.trim().is_empty() { caption.chars().take(80).collect::<String>() } else { title };
                    Ok(json!({
                        "target_id": r.get::<_, i64>(0)?, "post_id": r.get::<_, i64>(1)?, "label": label,
                        "channel_id": r.get::<_, i64>(4)?, "channel": r.get::<_, String>(5)?, "platform": r.get::<_, String>(6)?,
                        "published_at": r.get::<_, Option<i64>>(7)?, "url": r.get::<_, Option<String>>(8)?,
                        "views": r.get::<_, Option<i64>>(9)?, "likes": r.get::<_, Option<i64>>(10)?,
                        "comments": r.get::<_, Option<i64>>(11)?, "shares": r.get::<_, Option<i64>>(12)?,
                        "updated_at": r.get::<_, Option<i64>>(13)?, "note": r.get::<_, Option<String>>(14)?,
                    }))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            let mut s = c.prepare(
                "SELECT a.id, a.name, a.platform, m.day, m.followers, m.total_views, m.media_count FROM channel_metrics m JOIN accounts a ON a.id=m.account_id
                 WHERE m.day >= ?1 AND (?2 IS NULL OR a.id=?2) ORDER BY a.id, m.day",
            )?;
            let series = s
                .query_map(rusqlite::params![since_day, channel], |r| {
                    Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, json!({
                        "day": r.get::<_, String>(3)?, "followers": r.get::<_, Option<i64>>(4)?,
                        "total": r.get::<_, Option<i64>>(5)?, "media_count": r.get::<_, Option<i64>>(6)?,
                    })))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            Ok((posts, series))
        })
        .await?;
    let sum = |k: &str| posts.iter().filter_map(|p| p[k].as_i64()).sum::<i64>();
    let mut channels: Vec<Value> = vec![];
    for (id, name, platform, point) in series {
        match channels.iter_mut().find(|c| c["channel_id"] == id) {
            Some(c) => c["history"].as_array_mut().unwrap().push(point),
            None => channels.push(json!({ "channel_id": id, "channel": name, "platform": platform, "history": [point] })),
        }
    }
    for c in channels.iter_mut() {
        let h = c["history"].as_array().cloned().unwrap_or_default();
        let first = h.first().and_then(|p| p["followers"].as_i64());
        let last = h.last().and_then(|p| p["followers"].as_i64());
        c["followers"] = json!(last);
        c["followers_change"] = json!(match (first, last) { (Some(a), Some(b)) => Some(b - a), _ => None });
        let id = c["channel_id"].as_i64().unwrap_or(0);
        let err = kv(st, &format!("analytics_err_{id}")).await.ok().flatten().filter(|s| !s.is_empty());
        c["last_error"] = json!(err);
    }
    let last = kv(st, "analytics_at").await.ok().flatten().and_then(|s| s.parse::<i64>().ok());
    Ok(json!({
        "days": days,
        "refreshed_at": last.and_then(|t| chrono::DateTime::from_timestamp(t, 0)).map(|d| d.to_rfc3339()),
        "totals": { "posts": posts.len(), "views": sum("views"), "likes": sum("likes"), "comments": sum("comments"), "shares": sum("shares") },
        "channels": channels,
        "posts": posts,
    }))
}

#[derive(Deserialize)]
pub struct PageQuery {
    channel: Option<i64>,
    days: Option<i64>,
}

pub async fn page(State(st): State<AppState>, Query(q): Query<PageQuery>) -> AppResult<Response> {
    let days = q.days.filter(|d| [7, 30, 90].contains(d)).unwrap_or(30);
    let data = summary(&st, q.channel, days).await?;
    let accounts = accounts::list(&st).await?;
    // Chart points: views per published post, oldest first.
    let mut bars: Vec<Value> = data["posts"].as_array().cloned().unwrap_or_default();
    bars.reverse();
    let max = bars.iter().filter_map(|p| p["views"].as_i64()).max().unwrap_or(0).max(1);
    let html = st.render(
        "analytics.html",
        json!({
            "page": "analytics", "data": data, "accounts": accounts, "channel": q.channel, "days": days,
            "bars": bars, "max_views": max,
        }),
    )?;
    Ok(html.into_response())
}

pub async fn refresh_now(State(st): State<AppState>) -> AppResult<Response> {
    let st2 = st.clone();
    tokio::spawn(async move { refresh(&st2, true).await });
    Ok(([("HX-Trigger", r#"{"toast":{"msg":"Refreshing analytics… reload in a minute.","kind":"ok"}}"#)], "").into_response())
}
