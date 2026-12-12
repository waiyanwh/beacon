use std::collections::HashMap;

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::cookie::CookieJar;
use axum_extra::extract::Form;
use chrono::{DateTime, Datelike, Duration, FixedOffset, NaiveDate, NaiveDateTime, TimeZone, Utc};
use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::accounts::{self, Account};
use crate::app::{now, AppError, AppResult, AppState};
use crate::media;

pub const ACTIVE: &[&str] = &["uploading", "publishing", "processing"];

/// Browser's UTC offset in minutes (set by JS in the `tz` cookie). Default: UTC.
pub fn tz(jar: &CookieJar) -> FixedOffset {
    let mins: i32 = jar.get("tz").and_then(|c| c.value().parse().ok()).unwrap_or(0);
    FixedOffset::east_opt(mins.clamp(-14 * 60, 14 * 60) * 60).unwrap()
}

#[derive(Serialize, Clone, Debug)]
pub struct TargetView {
    pub id: i64,
    pub account_id: i64,
    pub account_name: String,
    pub platform: String,
    pub avatar_url: Option<String>,
    pub state: String,
    pub run_at: Option<i64>,
    pub next_retry_at: Option<i64>,
    pub attempt: i64,
    pub progress_bytes: i64,
    pub external_url: Option<String>,
    pub last_error: Option<String>,
    pub published_at: Option<i64>,
    pub title: Option<String>,
    pub caption: Option<String>,
    pub settings: serde_json::Value,
    pub has_session: bool,
    /// In an active state, but the worker won't touch it now: the account needs reconnecting,
    /// or an upload is waiting for a later retry. Safe to cancel or delete.
    pub idle: bool,
}

/// SQL for `TargetView::idle` (needs `t` = post_targets, `a` = accounts, ?NOW bound to now()).
pub(crate) const IDLE_SQL: &str = "(t.state IN ('uploading','publishing','processing') AND (a.status <> 'ok' OR (t.state='uploading' AND COALESCE(t.next_retry_at,0) > ?NOW + 5)))";

#[derive(Serialize, Clone, Debug)]
pub struct PostView {
    pub id: i64,
    pub title: String,
    pub caption: String,
    pub scheduled_at: Option<i64>,
    pub local_time: String,
    pub local_date: String,
    pub local_input: String,
    pub hour: u32,
    pub media: Option<media::Media>,
    pub thumbnail: Option<media::Media>,
    pub targets: Vec<TargetView>,
    /// Summary state for the calendar chip.
    pub status: String,
    pub editable: bool,
}

fn summarize(targets: &[TargetView]) -> String {
    let has = |s: &str| targets.iter().any(|t| t.state == s);
    if targets.is_empty() {
        "draft".into()
    } else if has("failed") || has("unknown") {
        "error".into()
    } else if targets.iter().any(|t| ACTIVE.contains(&t.state.as_str())) {
        "running".into()
    } else if has("scheduled") {
        "scheduled".into()
    } else if has("inbox_sent") {
        "inbox".into()
    } else if targets.iter().all(|t| t.state == "published") {
        "published".into()
    } else if targets.iter().all(|t| t.state == "draft") {
        "draft".into()
    } else {
        "mixed".into()
    }
}

pub(crate) async fn load_posts(st: &AppState, from: i64, to: i64, offset: FixedOffset, only_id: Option<i64>) -> anyhow::Result<Vec<PostView>> {
    let (posts, targets) = st
        .db
        .call(move |c| {
            let mut s = c.prepare(
                "SELECT id, title, caption, scheduled_at, media_id, thumbnail_media_id FROM posts
                 WHERE (?3 IS NOT NULL AND id=?3) OR (?3 IS NULL AND COALESCE(scheduled_at, created_at) >= ?1 AND COALESCE(scheduled_at, created_at) < ?2)
                 ORDER BY COALESCE(scheduled_at, created_at)",
            )?;
            let posts = s
                .query_map(rusqlite::params![from, to, only_id], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, Option<i64>>(3)?,
                        r.get::<_, Option<String>>(4)?,
                        r.get::<_, Option<String>>(5)?,
                    ))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            let ids: Vec<String> = posts.iter().map(|p| p.0.to_string()).collect();
            let mut targets: HashMap<i64, Vec<TargetView>> = HashMap::new();
            if !ids.is_empty() {
                let mut s = c.prepare(&format!(
                    "SELECT t.id, t.post_id, t.account_id, a.name, a.platform, a.avatar_url, t.state, t.run_at, t.next_retry_at,
                            t.attempt, t.progress_bytes, t.external_url, t.last_error, t.published_at, t.title, t.caption,
                            t.settings_json, t.session_json IS NOT NULL, {}
                     FROM post_targets t JOIN accounts a ON a.id=t.account_id
                     WHERE t.post_id IN ({}) ORDER BY t.id",
                    IDLE_SQL.replace("?NOW", &now().to_string()),
                    ids.join(",")
                ))?;
                let rows = s.query_map([], |r| {
                    Ok((
                        r.get::<_, i64>(1)?,
                        TargetView {
                            id: r.get(0)?,
                            account_id: r.get(2)?,
                            account_name: r.get(3)?,
                            platform: r.get(4)?,
                            avatar_url: r.get(5)?,
                            state: r.get(6)?,
                            run_at: r.get(7)?,
                            next_retry_at: r.get(8)?,
                            attempt: r.get(9)?,
                            progress_bytes: r.get(10)?,
                            external_url: r.get(11)?,
                            last_error: r.get(12)?,
                            published_at: r.get(13)?,
                            title: r.get(14)?,
                            caption: r.get(15)?,
                            settings: serde_json::from_str(&r.get::<_, String>(16)?).unwrap_or_default(),
                            has_session: r.get(17)?,
                            idle: r.get(18)?,
                        },
                    ))
                })?;
                for row in rows {
                    let (pid, t) = row?;
                    targets.entry(pid).or_default().push(t);
                }
            }
            Ok((posts, targets))
        })
        .await?;

    let mut out = vec![];
    let mut targets = targets;
    for (id, title, caption, scheduled_at, media_id, thumb_id) in posts {
        let m = match &media_id {
            Some(mid) => media::get(st, mid).await?,
            None => None,
        };
        let th = match &thumb_id {
            Some(tid) => media::get(st, tid).await?,
            None => None,
        };
        let ts = targets.remove(&id).unwrap_or_default();
        let when = scheduled_at.map(|s| offset.timestamp_opt(s, 0).unwrap());
        out.push(PostView {
            id,
            title,
            caption,
            scheduled_at,
            local_time: when.map(|w| w.format("%-I:%M %p").to_string()).unwrap_or_default(),
            local_date: when.map(|w| w.format("%a, %b %-d").to_string()).unwrap_or_default(),
            local_input: when.map(|w| w.format("%Y-%m-%dT%H:%M").to_string()).unwrap_or_default(),
            hour: when.map(|w| chrono::Timelike::hour(&w)).unwrap_or(0),
            media: m,
            thumbnail: th,
            status: summarize(&ts),
            editable: !ts.iter().any(|t| ACTIVE.contains(&t.state.as_str()) || t.state == "published" || t.state == "inbox_sent"),
            targets: ts,
        });
    }
    Ok(out)
}

// ---------- Calendar ----------

#[derive(Deserialize)]
pub struct CalQuery {
    view: Option<String>,
    date: Option<String>,
    /// A customer id, or "all". Remembered in a cookie.
    customer: Option<String>,
    toast: Option<String>,
    kind: Option<String>,
}

#[derive(Serialize)]
struct DayCol {
    date: String,
    dow: String,
    dow_long: String,
    nice: String,
    day: u32,
    is_today: bool,
    is_past: bool,
    in_month: bool,
    posts: Vec<PostView>,
    hours: Vec<Vec<PostView>>,
    start_ts: i64,
}

pub async fn calendar(
    State(st): State<AppState>,
    jar: CookieJar,
    headers: HeaderMap,
    Query(q): Query<CalQuery>,
) -> AppResult<Response> {
    let off = tz(&jar);
    let today = Utc::now().with_timezone(&off).date_naive();
    let view = match q.view.as_deref() {
        Some("month") => "month",
        Some("list") => "list",
        Some("day") => "day",
        Some("week") => "week",
        _ => jar.get("view").map(|c| c.value().to_string()).filter(|v| ["week", "month", "list", "day"].contains(&v.as_str())).unwrap_or_else(|| "week".into()).leak(),
    };
    let anchor = q.date.as_deref().and_then(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok()).unwrap_or(today);

    let (start, days, prev, next, label) = match view {
        "day" => (
            anchor,
            1,
            anchor - Duration::days(1),
            anchor + Duration::days(1),
            anchor.format("%A, %B %-d, %Y").to_string(),
        ),
        "month" => {
            let first = anchor.with_day(1).unwrap();
            let start = first - Duration::days(first.weekday().num_days_from_monday() as i64);
            let next_month = if first.month() == 12 {
                NaiveDate::from_ymd_opt(first.year() + 1, 1, 1).unwrap()
            } else {
                NaiveDate::from_ymd_opt(first.year(), first.month() + 1, 1).unwrap()
            };
            let prev_month = (first - Duration::days(1)).with_day(1).unwrap();
            let span = (next_month - start).num_days();
            let weeks = (span + 6) / 7;
            (start, weeks * 7, prev_month, next_month, first.format("%B %Y").to_string())
        }
        "list" => (today, 60, today, today, "Upcoming".to_string()),
        _ => {
            let start = anchor - Duration::days(anchor.weekday().num_days_from_monday() as i64);
            let end = start + Duration::days(6);
            let label = if start.month() == end.month() {
                format!("{} {} – {}, {}", start.format("%B"), start.day(), end.day(), end.year())
            } else {
                format!("{} – {}", start.format("%b %-d"), end.format("%b %-d, %Y"))
            };
            (start, 7, start - Duration::days(7), start + Duration::days(7), label)
        }
    };

    let to_ts = |d: NaiveDate| off.from_local_datetime(&d.and_hms_opt(0, 0, 0).unwrap()).unwrap().timestamp();
    let from = if view == "list" { now() - 86400 * 2 } else { to_ts(start) };
    let to = to_ts(start + Duration::days(days));
    let mut posts = load_posts(&st, from, to, off, None).await?;

    // Customer focus: only posts that go to at least one of that customer's channels.
    let accounts = accounts::list(&st).await?;
    let customers = crate::customers::list(&st).await?;
    let picked = q.customer.clone().or_else(|| jar.get("customer").map(|c| c.value().to_string()));
    // Only customers with channels can be focused (an empty one would show nothing).
    let focusable: Vec<crate::customers::Customer> = customers.iter().filter(|c| c.channels > 0).cloned().collect();
    let current = picked
        .as_deref()
        .and_then(|v| v.parse::<i64>().ok())
        .and_then(|id| focusable.iter().find(|c| c.id == id).cloned());
    if let Some(cu) = &current {
        let ids: std::collections::HashSet<i64> =
            accounts.iter().filter(|a| a.customer_id == Some(cu.id)).map(|a| a.id).collect();
        posts.retain(|p| p.targets.iter().any(|t| ids.contains(&t.account_id)));
    }
    // Sidebar: channels without a customer first, then every customer by name, empty ones too
    // (they stay as drop targets until deleted).
    let mut groups: Vec<serde_json::Value> = vec![];
    let loose: Vec<&accounts::Account> = accounts.iter().filter(|a| a.customer_id.is_none()).collect();
    if !loose.is_empty() {
        groups.push(json!({ "id": null, "name": null, "accounts": loose }));
    }
    for c in &customers {
        let mine: Vec<&accounts::Account> = accounts.iter().filter(|a| a.customer_id == Some(c.id)).collect();
        groups.push(json!({ "id": c.id, "name": c.name, "accounts": mine }));
    }

    let mut cols = vec![];
    if view != "list" {
        for i in 0..days {
            let d = start + Duration::days(i);
            let (a, b) = (to_ts(d), to_ts(d + Duration::days(1)));
            let day_posts: Vec<PostView> = posts
                .iter()
                .filter(|p| p.scheduled_at.map(|s| s >= a && s < b).unwrap_or(false))
                .cloned()
                .collect();
            let mut hours = vec![vec![]; 24];
            for p in &day_posts {
                hours[p.hour as usize].push(p.clone());
            }
            cols.push(DayCol {
                date: d.format("%Y-%m-%d").to_string(),
                dow: d.format("%a").to_string(),
                dow_long: d.format("%A").to_string(),
                nice: d.format("%b %-d").to_string(),
                day: d.day(),
                is_today: d == today,
                is_past: d < today,
                in_month: view != "month" || d.month() == anchor.month(),
                posts: day_posts,
                hours,
                start_ts: a,
            });
        }
    }

    let local_now = Utc::now().with_timezone(&off);
    let drafts = posts.iter().filter(|p| p.scheduled_at.is_none()).count();
    let ctx = json!({
        "page": "launches",
        "view": view,
        "label": label,
        "date": anchor.format("%Y-%m-%d").to_string(),
        "prev": prev.format("%Y-%m-%d").to_string(),
        "next": next.format("%Y-%m-%d").to_string(),
        "today": today.format("%Y-%m-%d").to_string(),
        "cols": cols,
        "posts": posts,
        "drafts": drafts,
        "accounts": accounts,
        "groups": groups,
        "customers": customers,
        "focusable": focusable,
        "customer": current,
        "now_hour": chrono::Timelike::hour(&local_now),
        "now_pct": chrono::Timelike::minute(&local_now) as f64 / 60.0 * 100.0,
        "now_label": local_now.format("%-I:%M %p").to_string(),
        "now_ts": now(),
        "has_today": view != "list" && cols.iter().any(|c| c.is_today),
        "toast": q.toast,
        "toast_kind": q.kind,
        "platforms": platforms_ctx(&st),
    });
    let tpl = if crate::app::is_htmx(&headers) && headers.get("hx-target").is_some_and(|v| v == "calendar") {
        "calendar.html"
    } else {
        "launches.html"
    };
    let mut res = st.render(tpl, ctx)?.into_response();
    if q.view.is_some() {
        res.headers_mut().append(
            axum::http::header::SET_COOKIE,
            format!("view={view}; Path=/; Max-Age=31536000; SameSite=Lax").parse().unwrap(),
        );
    }
    if q.customer.is_some() {
        let v = current.as_ref().map(|c| c.id.to_string()).unwrap_or_else(|| "all".into());
        res.headers_mut().append(
            axum::http::header::SET_COOKIE,
            format!("customer={v}; Path=/; Max-Age=31536000; SameSite=Lax").parse().unwrap(),
        );
    }
    Ok(res)
}

pub fn platforms_ctx(st: &AppState) -> serde_json::Value {
    json!([
        {"id": "youtube", "name": "YouTube", "configured": st.cfg.youtube.is_some(), "note": "One login per channel. Pick the channel on Google's account chooser."},
        {"id": "facebook", "name": "Facebook Pages", "configured": st.cfg.facebook.is_some(), "note": "One login connects all your Pages."},
        {"id": "tiktok", "name": "TikTok", "configured": st.cfg.tiktok.is_some(), "note": "One login per TikTok account. Videos go to your TikTok inbox."},
    ])
}

// ---------- Create / edit ----------

#[derive(Deserialize)]
pub struct NewQuery {
    at: Option<i64>,
    from: Option<i64>,
    date: Option<String>,
    channel: Option<i64>,
}

pub async fn new_form(State(st): State<AppState>, jar: CookieJar, Query(q): Query<NewQuery>) -> AppResult<Response> {
    let off = tz(&jar);
    let accounts = accounts::list(&st).await?;
    let mut post = None;
    if let Some(id) = q.from {
        post = load_posts(&st, 0, 0, off, Some(id)).await?.into_iter().next();
    }
    let at = q
        .at
        .or_else(|| {
            q.date.as_deref().and_then(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok()).map(|d| {
                off.from_local_datetime(&d.and_hms_opt(chrono::Timelike::hour(&Utc::now().with_timezone(&off)).min(22) + 1, 0, 0).unwrap())
                    .unwrap()
                    .timestamp()
            })
        })
        .filter(|t| *t > now())
        .unwrap_or_else(|| {
            // Next round hour.
            let n = Utc::now().with_timezone(&off) + Duration::hours(1);
            off.from_local_datetime(&n.date_naive().and_hms_opt(chrono::Timelike::hour(&n), 0, 0).unwrap()).unwrap().timestamp()
        });
    let at_local = off.timestamp_opt(at, 0).unwrap().format("%Y-%m-%dT%H:%M").to_string();
    // With the calendar focused on one customer, a new post starts with that customer's channels.
    let customers: Vec<crate::customers::Customer> =
        crate::customers::list(&st).await?.into_iter().filter(|c| c.channels > 0).collect();
    let focus: Vec<i64> = match (q.channel, q.from, jar.get("customer").and_then(|c| c.value().parse::<i64>().ok())) {
        (None, None, Some(cid)) => accounts
            .iter()
            .filter(|a| a.customer_id == Some(cid) && !a.disabled && a.status == "ok")
            .map(|a| a.id)
            .collect(),
        _ => vec![],
    };
    Ok(st
        .render(
            "post_form.html",
            json!({ "accounts": accounts, "customers": customers, "focus": focus, "post": post, "duplicate": q.from.is_some(), "preselect": q.channel, "tiktok_direct": st.cfg.tiktok_direct_post, "fb_presets": crate::platform::facebook::PRESETS, "at_local": at_local, "tz": off.local_minus_utc() / 60 }),
        )?
        .into_response())
}

pub async fn edit_form(State(st): State<AppState>, jar: CookieJar, Path(id): Path<i64>) -> AppResult<Response> {
    let off = tz(&jar);
    let post = load_posts(&st, 0, 0, off, Some(id))
        .await?
        .into_iter()
        .next()
        .ok_or_else(|| AppError::new(StatusCode::NOT_FOUND, "No such post"))?;
    let accounts = accounts::list(&st).await?;
    let at_local = if post.local_input.is_empty() {
        (Utc::now().with_timezone(&off) + Duration::hours(1)).format("%Y-%m-%dT%H:00").to_string()
    } else {
        post.local_input.clone()
    };
    Ok(st
        .render(
            "post_form.html",
            json!({ "accounts": accounts, "post": post, "editing": true, "tiktok_direct": st.cfg.tiktok_direct_post, "fb_presets": crate::platform::facebook::PRESETS, "at_local": at_local, "tz": off.local_minus_utc() / 60 }),
        )?
        .into_response())
}

fn field<'a>(f: &'a [(String, String)], k: &str) -> Option<&'a str> {
    f.iter().find(|(a, _)| a == k).map(|(_, b)| b.as_str())
}

pub(crate) struct Draft {
    media_id: Option<String>,
    thumb_id: Option<String>,
    title: String,
    caption: String,
    accounts: Vec<Account>,
    run_at: Option<i64>,
    pub(crate) action: String,
    per_account: HashMap<i64, (Option<String>, Option<String>, serde_json::Value)>,
}

pub(crate) async fn parse_form(st: &AppState, f: &[(String, String)]) -> Result<Draft, String> {
    let action = field(f, "action").unwrap_or("schedule").to_string();
    let media_id = field(f, "media_id").filter(|s| !s.is_empty()).map(String::from);
    let thumb_id = field(f, "thumbnail_media_id").filter(|s| !s.is_empty()).map(String::from);
    let title = field(f, "title").unwrap_or("").trim().to_string();
    let caption = field(f, "caption").unwrap_or("").replace("\r\n", "\n").trim().to_string();
    let ids: Vec<i64> = f.iter().filter(|(k, _)| k == "accounts").filter_map(|(_, v)| v.parse().ok()).collect();
    let all = accounts::list(st).await.map_err(|e| e.to_string())?;
    let accounts: Vec<Account> = all.into_iter().filter(|a| ids.contains(&a.id)).collect();

    if action != "draft" {
        if accounts.is_empty() {
            return Err("Pick at least one channel at the top.".into());
        }
    }
    let media = match &media_id {
        Some(id) => Some(media::get(st, id).await.map_err(|e| e.to_string())?.ok_or("That video was deleted.")?),
        None => None,
    };
    if let Some(m) = &media {
        if m.state != "ready" {
            return Err("The video is still uploading. Wait for it to finish.".into());
        }
    }
    if action != "draft" {
        let kind = media.as_ref().map(|m| m.kind.as_str()).unwrap_or("");
        for a in &accounts {
            let plat = if a.platform == "youtube" { "YouTube" } else { "TikTok" };
            if a.platform != "facebook" && kind != "video" {
                return Err(if kind.is_empty() {
                    format!("{}: {plat} needs a video. Add one, or untick this channel to post text to Facebook only.", a.name)
                } else {
                    format!("{}: {plat} needs a video, not a photo. Photos can only go to Facebook.", a.name)
                });
            }
        }
    }
    if let Some(tid) = &thumb_id {
        let t = media::get(st, tid).await.map_err(|e| e.to_string())?.ok_or("Thumbnail was deleted.")?;
        if t.kind != "image" {
            return Err("The thumbnail must be an image (jpg or png).".into());
        }
        if t.size > 2 * 1024 * 1024 {
            return Err("YouTube thumbnails must be 2 MB or smaller.".into());
        }
    }

    let tzmin: i32 = field(f, "tz").and_then(|s| s.parse().ok()).unwrap_or(390);
    let off = FixedOffset::east_opt(tzmin * 60).unwrap_or(FixedOffset::east_opt(390 * 60).unwrap());
    let run_at = match action.as_str() {
        "now" => Some(now()),
        "draft" => field(f, "scheduled_at")
            .and_then(|s| NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M").ok())
            .and_then(|d| off.from_local_datetime(&d).single())
            .map(|d: DateTime<FixedOffset>| d.timestamp()),
        _ => {
            let s = field(f, "scheduled_at").unwrap_or("");
            let d = NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M").map_err(|_| "Pick a date and time.")?;
            let ts = off.from_local_datetime(&d).single().ok_or("Invalid time.")?.timestamp();
            if ts < now() - 120 {
                return Err("That time is in the past. Pick a future time or use Post now.".into());
            }
            Some(ts)
        }
    };

    let mut per_account = HashMap::new();
    for a in &accounts {
        let ov = |k: &str| field(f, &format!("{k}_{}", a.id)).map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        let settings = match a.platform.as_str() {
            "youtube" => {
                let t = ov("title").unwrap_or_else(|| title.clone());
                if action != "draft" && t.is_empty() && media.is_some() {
                    // Filename fallback happens at publish time; that's fine.
                }
                if t.chars().count() > 100 {
                    return Err(format!("{}: YouTube titles can be at most 100 characters.", a.name));
                }
                json!({
                    "privacy": field(f, "yt_privacy").unwrap_or("public"),
                    "category": field(f, "yt_category").unwrap_or("22"),
                    "tags": field(f, "yt_tags").unwrap_or(""),
                    "made_for_kids": field(f, "yt_made_for_kids") == Some("on"),
                    "notify_subscribers": field(f, "yt_notify").is_some_and(|v| v == "on"),
                })
            }
            "tiktok" => {
                if let Some(m) = &media {
                    if m.size as u64 > crate::platform::tiktok::MAX_SIZE {
                        return Err(format!("{}: TikTok accepts videos up to 4 GB; this one is {}.", a.name, crate::app::filesize(m.size)));
                    }
                }
                let cap = ov("caption").unwrap_or_else(|| caption.clone());
                if cap.chars().count() > 2200 {
                    return Err(format!("{}: TikTok captions can be at most 2200 characters.", a.name));
                }
                if action != "draft" {
                    let id = a.id;
                    let pending: i64 = st
                        .db
                        .call(move |c| {
                            Ok(c.query_row(
                                "SELECT COUNT(*) FROM post_targets WHERE account_id=?1 AND ((state='inbox_sent' AND published_at > ?2) OR state IN ('uploading','processing'))",
                                rusqlite::params![id, now() - 86400],
                                |r| r.get(0),
                            )?)
                        })
                        .await
                        .map_err(|e| e.to_string())?;
                    if pending >= 5 {
                        return Err(format!(
                            "{}: 5 videos are already waiting or queued for the TikTok inbox in the last 24 hours (TikTok's limit). Post them from the TikTok app, then click \"Mark published\" on each, or schedule this one for later.",
                            a.name
                        ));
                    }
                }
                json!({
                    "mode": field(f, "tt_mode").unwrap_or("inbox"),
                    "privacy": field(f, "tt_privacy").unwrap_or("SELF_ONLY"),
                    "allow_comments": field(f, "tt_comments").is_some(),
                    "allow_duet": field(f, "tt_duet").is_some(),
                    "allow_stitch": field(f, "tt_stitch").is_some(),
                })
            }
            "facebook" => {
                if let Some(m) = &media {
                    if m.size > 10 * 1024 * 1024 * 1024 {
                        return Err(format!("{}: Facebook accepts videos up to 10 GB.", a.name));
                    }
                }
                let post_type = if field(f, "fb_post_type") == Some("story") { "story" } else { "post" };
                let url = field(f, "fb_url").map(str::trim).unwrap_or("").to_string();
                if !url.is_empty() && !(url.starts_with("https://") || url.starts_with("http://")) {
                    return Err(format!("{}: the Embedded URL must start with https://", a.name));
                }
                if action != "draft" {
                    let cap = ov("caption").unwrap_or_else(|| caption.clone());
                    if post_type == "story" && media.is_none() {
                        return Err(format!("{}: a Facebook story needs a photo or a video.", a.name));
                    }
                    if post_type == "post" && media.is_none() && cap.is_empty() && url.is_empty() {
                        return Err(format!("{}: write something (or add a link, photo or video) to post on Facebook.", a.name));
                    }
                    if cap.chars().count() > 63206 {
                        return Err(format!("{}: Facebook posts can be at most 63,206 characters.", a.name));
                    }
                }
                let first_comment = if post_type == "story" { "" } else { field(f, "fb_first_comment").map(str::trim).unwrap_or("") };
                if first_comment.chars().count() > 8000 {
                    return Err(format!("{}: the first comment can be at most 8,000 characters.", a.name));
                }
                json!({
                    "post_type": post_type,
                    "url": url,
                    "title": field(f, "fb_title").map(str::trim).unwrap_or(""),
                    "made_with_ai": field(f, "fb_ai").is_some(),
                    "text_format_preset_id": field(f, "fb_bg").unwrap_or(""),
                    "first_comment": first_comment,
                })
            }
            _ => json!({}),
        };
        per_account.insert(a.id, (ov("title"), ov("caption"), settings));
    }

    Ok(Draft { media_id, thumb_id, title, caption, accounts, run_at, action, per_account })
}

pub(crate) async fn save(st: &AppState, existing: Option<i64>, d: Draft) -> anyhow::Result<i64> {
    let t = now();
    let state = if d.action == "draft" { "draft" } else { "scheduled" };
    st.db
        .call(move |c| {
            let tx = c.transaction()?;
            let post_id = match existing {
                Some(id) => {
                    let busy: i64 = tx.query_row(
                        "SELECT COUNT(*) FROM post_targets WHERE post_id=?1 AND state IN ('uploading','publishing','processing','published','inbox_sent')",
                        [id],
                        |r| r.get(0),
                    )?;
                    anyhow::ensure!(busy == 0, "This post already started publishing and can no longer be edited.");
                    tx.execute(
                        "UPDATE posts SET media_id=?2, thumbnail_media_id=?3, title=?4, caption=?5, scheduled_at=?6, updated_at=?7 WHERE id=?1",
                        rusqlite::params![id, d.media_id, d.thumb_id, d.title, d.caption, d.run_at, t],
                    )?;
                    tx.execute("DELETE FROM post_targets WHERE post_id=?1", [id])?;
                    id
                }
                None => {
                    tx.execute(
                        "INSERT INTO posts(media_id,thumbnail_media_id,title,caption,scheduled_at,created_at,updated_at) VALUES(?1,?2,?3,?4,?5,?6,?6)",
                        rusqlite::params![d.media_id, d.thumb_id, d.title, d.caption, d.run_at, t],
                    )?;
                    tx.last_insert_rowid()
                }
            };
            for a in &d.accounts {
                let (title, caption, settings) = d.per_account.get(&a.id).cloned().unwrap_or((None, None, json!({})));
                tx.execute(
                    "INSERT INTO post_targets(post_id,account_id,title,caption,settings_json,state,run_at,created_at,updated_at)
                     VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?8)",
                    rusqlite::params![post_id, a.id, title, caption, settings.to_string(), state, d.run_at, t],
                )?;
            }
            tx.commit()?;
            Ok(post_id)
        })
        .await
}

fn form_error(st: &AppState, msg: &str) -> AppResult<Response> {
    let mut res = st.render("form_error.html", json!({ "error": msg }))?.into_response();
    res.headers_mut().insert("hx-retarget", "#form-error".parse().unwrap());
    res.headers_mut().insert("hx-reswap", "innerHTML".parse().unwrap());
    Ok(res)
}

fn saved_response(msg: &str) -> Response {
    let trigger = json!({ "post-saved": { "message": msg } }).to_string();
    let mut res = StatusCode::NO_CONTENT.into_response();
    res.headers_mut().insert("hx-trigger", trigger.parse().unwrap());
    res
}

pub async fn create(State(st): State<AppState>, Form(f): Form<Vec<(String, String)>>) -> AppResult<Response> {
    let d = match parse_form(&st, &f).await {
        Ok(d) => d,
        Err(e) => return form_error(&st, &e),
    };
    let action = d.action.clone();
    save(&st, None, d).await?;
    st.wake.notify_one();
    Ok(saved_response(match action.as_str() {
        "now" => "Posting now. Progress shows on the calendar.",
        "draft" => "Saved as draft.",
        _ => "Scheduled.",
    }))
}

pub async fn update(State(st): State<AppState>, Path(id): Path<i64>, Form(f): Form<Vec<(String, String)>>) -> AppResult<Response> {
    let d = match parse_form(&st, &f).await {
        Ok(d) => d,
        Err(e) => return form_error(&st, &e),
    };
    let action = d.action.clone();
    if let Err(e) = save(&st, Some(id), d).await {
        return form_error(&st, &format!("{e:#}"));
    }
    st.wake.notify_one();
    Ok(saved_response(if action == "now" { "Posting now." } else { "Post updated." }))
}

pub async fn show(State(st): State<AppState>, jar: CookieJar, Path(id): Path<i64>) -> AppResult<Response> {
    let off = tz(&jar);
    let post = load_posts(&st, 0, 0, off, Some(id))
        .await?
        .into_iter()
        .next()
        .ok_or_else(|| AppError::new(StatusCode::NOT_FOUND, "No such post"))?;
    let any_active = post.targets.iter().any(|t| ACTIVE.contains(&t.state.as_str()));
    Ok(st.render("post_show.html", json!({ "post": post, "live": any_active }))?.into_response())
}

pub async fn delete(State(st): State<AppState>, Path(id): Path<i64>) -> AppResult<Response> {
    let res = st
        .db
        .call(move |c| {
            let busy: i64 = c.query_row(
                &format!(
                    "SELECT COUNT(*) FROM post_targets t JOIN accounts a ON a.id=t.account_id
                     WHERE t.post_id=?1 AND t.state IN ('uploading','publishing','processing') AND NOT {}",
                    IDLE_SQL.replace("?NOW", "?2")
                ),
                rusqlite::params![id, now()],
                |r| r.get(0),
            )?;
            if busy > 0 {
                return Ok(false);
            }
            c.execute("DELETE FROM posts WHERE id=?1", [id])?;
            Ok(true)
        })
        .await?;
    if !res {
        return Err(AppError::new(StatusCode::CONFLICT, "This post is uploading right now. Cancel it first."));
    }
    Ok(saved_response("Post deleted. Anything already published stays on the platform."))
}

pub async fn retry(State(st): State<AppState>, Path(id): Path<i64>) -> AppResult<Response> {
    let t = now();
    st.db
        .call(move |c| {
            // Resume from the saved upload session when there is one.
            c.execute(
                "UPDATE post_targets SET state=CASE WHEN session_json IS NOT NULL THEN 'uploading' ELSE 'scheduled' END,
                   run_at=?2, next_retry_at=NULL, attempt=0, updated_at=?2
                 WHERE id=?1 AND state IN ('failed','unknown','canceled','uploading','processing')",
                rusqlite::params![id, t],
            )?;
            Ok(())
        })
        .await?;
    st.wake.notify_one();
    Ok(saved_response("Retrying. It continues from where it stopped."))
}

pub async fn cancel(State(st): State<AppState>, Path(id): Path<i64>) -> AppResult<Response> {
    st.db
        .call(move |c| {
            c.execute(
                &format!(
                    "UPDATE post_targets SET state='canceled', next_retry_at=NULL, updated_at=?2 WHERE id=?1 AND (state IN ('scheduled','draft','failed','unknown')
                       OR id IN (SELECT t.id FROM post_targets t JOIN accounts a ON a.id=t.account_id WHERE t.id=?1 AND {}))",
                    IDLE_SQL.replace("?NOW", "?2")
                ),
                rusqlite::params![id, now()],
            )?;
            Ok(())
        })
        .await?;
    Ok(saved_response("Canceled."))
}

pub async fn mark_done(State(st): State<AppState>, Path(id): Path<i64>) -> AppResult<Response> {
    // For 'unknown' outcomes the user checked and it did go out.
    st.db
        .call(move |c| {
            c.execute(
                "UPDATE post_targets SET state='published', published_at=?2, updated_at=?2 WHERE id=?1 AND state IN ('unknown','inbox_sent','failed')",
                rusqlite::params![id, now()],
            )?;
            Ok(())
        })
        .await?;
    Ok(saved_response("Marked as published."))
}

pub async fn _exists(st: &AppState, id: i64) -> anyhow::Result<bool> {
    st.db
        .call(move |c| Ok(c.query_row("SELECT 1 FROM posts WHERE id=?1", [id], |_| Ok(())).optional()?.is_some()))
        .await
}

#[derive(Deserialize)]
pub struct MoveForm {
    at: i64,
}

/// Drag-and-drop reschedule from the calendar.
pub async fn move_post(State(st): State<AppState>, Path(id): Path<i64>, axum::Form(f): axum::Form<MoveForm>) -> AppResult<Response> {
    match reschedule(&st, id, f.at, false).await {
        Ok(()) => Ok(saved_response("Rescheduled.")),
        Err(e) => Err(AppError::new(StatusCode::CONFLICT, e)),
    }
}

/// Move a post that hasn't started publishing. `activate` turns drafts into scheduled posts (used by MCP).
pub(crate) async fn reschedule(st: &AppState, id: i64, at: i64, activate: bool) -> Result<(), String> {
    if at < now() - 300 {
        return Err("Can't move a post into the past.".into());
    }
    let at = at.max(now() + 60);
    let ok = st
        .db
        .call(move |c| {
            let exists: Option<i64> = c.query_row("SELECT id FROM posts WHERE id=?1", [id], |r| r.get(0)).optional()?;
            if exists.is_none() {
                return Ok(Some("No such post."));
            }
            let busy: i64 = c.query_row(
                "SELECT COUNT(*) FROM post_targets WHERE post_id=?1 AND state NOT IN ('scheduled','draft','canceled','failed')",
                [id],
                |r| r.get(0),
            )?;
            if busy > 0 {
                return Ok(Some("This post already started publishing and can't be moved."));
            }
            let tx = c.transaction()?;
            tx.execute("UPDATE posts SET scheduled_at=?2, updated_at=?3 WHERE id=?1", rusqlite::params![id, at, now()])?;
            tx.execute(
                "UPDATE post_targets SET run_at=?2, state=CASE WHEN state='failed' OR (?4 AND state='draft') THEN 'scheduled' ELSE state END, attempt=0, updated_at=?3 WHERE post_id=?1 AND state IN ('scheduled','draft','failed')",
                rusqlite::params![id, at, now(), activate],
            )?;
            tx.commit()?;
            Ok(None)
        })
        .await
        .map_err(|e| e.to_string())?;
    if let Some(e) = ok {
        return Err(e.to_string());
    }
    st.wake.notify_one();
    Ok(())
}
