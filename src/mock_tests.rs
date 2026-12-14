//! End-to-end publisher tests against a local fake of YouTube, Facebook, TikTok and Telegram.
//! Each fake injects a failure mid-upload, so these prove resume works and the
//! bytes that arrive are exactly the file.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde_json::{json, Value};

use crate::accounts::{self, Discovered};
use crate::app::{now, AppState};

#[derive(Default)]
struct Mock {
    base: String,
    yt: Vec<u8>,
    yt_failed: bool,
    fb: Vec<u8>,
    fb_failed: bool,
    fb_published: Vec<String>,
    fb_handle_broken: bool,
    fb_chunked: Vec<u8>,
    fb_chunk_total: u64,
    fb_chunk_failed: bool,
    fb_finished: Vec<String>,
    fb_comments: Vec<(String, String)>,
    fb_feed: Vec<String>,
    fb_photos: Vec<(bool, usize)>,
    fb_ai: Vec<String>,
    fb_story: Vec<String>,
    fb_story_bytes: usize,
    tt: Vec<u8>,
    tt_failed: bool,
    tt_polls: u32,
    tt_total: u64,
    tt_chunk: u64,
    tt_chunks: u64,
    /// (method, fields without the file, file bytes) of every Telegram send.
    tg_sent: Vec<(String, HashMap<String, String>, Vec<u8>)>,
    /// One-shot answers for the next Telegram send: "flood", "kicked", "gateway".
    tg_next: Vec<&'static str>,
    tg_updates: Vec<Value>,
    tg_offsets: Vec<Option<i64>>,
    tg_can_post: bool,
    hits: HashMap<String, u32>,
}
type M = Arc<Mutex<Mock>>;

fn bump(m: &M, k: &str) {
    *m.lock().unwrap().hits.entry(k.into()).or_default() += 1;
}

fn parse_range(h: &HeaderMap) -> Option<(Option<(u64, u64)>, u64)> {
    let v = h.get("content-range")?.to_str().ok()?.strip_prefix("bytes ")?.to_string();
    let (r, total) = v.split_once('/')?;
    let total = total.parse().ok()?;
    if r == "*" {
        return Some((None, total));
    }
    let (a, b) = r.split_once('-')?;
    Some((Some((a.parse().ok()?, b.parse().ok()?)), total))
}

// ---------- YouTube ----------
async fn yt_init(State(m): State<M>, h: HeaderMap) -> Response {
    bump(&m, "yt_init");
    assert!(h.get("x-upload-content-length").is_some());
    let base = m.lock().unwrap().base.clone();
    (StatusCode::OK, [("location", format!("{base}/yt-session/1"))], "").into_response()
}
fn yt_state(len: usize, total: u64) -> Response {
    if len as u64 == total {
        return (StatusCode::OK, Json(json!({"id": "yt-video-1"}))).into_response();
    }
    if len == 0 {
        return StatusCode::PERMANENT_REDIRECT.into_response();
    }
    (StatusCode::PERMANENT_REDIRECT, [("range", format!("bytes=0-{}", len - 1))], "").into_response()
}
async fn yt_put(State(m): State<M>, h: HeaderMap, body: Bytes) -> Response {
    let (range, total) = parse_range(&h).expect("content-range");
    let mut s = m.lock().unwrap();
    match range {
        None => yt_state(s.yt.len(), total),
        Some((a, b)) => {
            if a > 0 && !s.yt_failed {
                s.yt_failed = true;
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            }
            assert_eq!(a as usize, s.yt.len(), "YouTube chunk must start at the committed offset");
            assert_eq!(body.len() as u64, b - a + 1);
            s.yt.extend_from_slice(&body);
            if s.yt.len() as u64 == total {
                return (StatusCode::CREATED, Json(json!({"id": "yt-video-1"}))).into_response();
            }
            yt_state(s.yt.len(), total)
        }
    }
}
async fn yt_status(State(m): State<M>, axum::extract::Query(q): axum::extract::Query<HashMap<String, String>>) -> Response {
    if q.get("part").map(String::as_str) == Some("statistics") {
        return Json(json!({"items": [{"id": "yt-video-1", "statistics": {"viewCount": "1234", "likeCount": "56", "commentCount": "7"}}]})).into_response();
    }
    let id = q.get("id").expect("video ID");
    bump(&m, "yt_status");
    let status = match id.as_str() {
        "yt-rejected" => json!({"uploadStatus": "rejected", "rejectionReason": "duplicate"}),
        "yt-failed" => json!({"uploadStatus": "failed", "failureReason": "codec"}),
        "yt-outage" => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
        "yt-missing" => return Json(json!({"items": []})).into_response(),
        "yt-video-1" if m.lock().unwrap().hits["yt_status"] == 1 => json!({"uploadStatus": "uploaded"}),
        _ => json!({"privacyStatus": "private", "uploadStatus": "processed"}),
    };
    Json(json!({"items": [{"id":id, "status":status}]})).into_response()
}
async fn yt_channels() -> Json<Value> {
    Json(json!({"items": [{"statistics": {"subscriberCount": "5000", "viewCount": "90000", "videoCount": "42"}}]}))
}

// ---------- Facebook ----------
async fn fb_uploads(State(m): State<M>) -> Json<Value> {
    bump(&m, "fb_start");
    Json(json!({"id": "upload:sess1"}))
}
async fn fb_get(State(m): State<M>, Path(id): Path<String>) -> Json<Value> {
    if id.starts_with("upload:") {
        let n = m.lock().unwrap().fb.len();
        return Json(json!({"id": id, "file_offset": n}));
    }
    if id == "page-1" {
        return Json(json!({"id": id, "followers_count": 777}));
    }
    if id.starts_with("page-1_") {
        return Json(json!({"id": id, "reactions": {"summary": {"total_count": 9}}, "comments": {"summary": {"total_count": 3}}, "shares": {"count": 2}}));
    }
    if id == "story-vid" {
        return Json(json!({"id": id, "status": {"video_status": "upload_complete"}}));
    }
    Json(json!({"id": id, "permalink_url": format!("/page/videos/{id}"), "status": {"video_status": "ready"}}))
}
async fn fb_post(State(m): State<M>, Path(id): Path<String>, h: HeaderMap, body: Bytes) -> Response {
    if !id.starts_with("upload:") {
        // Edit of a published post: the AI label.
        let b = String::from_utf8_lossy(&body).to_string();
        assert!(b.contains("is_ai_generated=true"), "{b}");
        m.lock().unwrap().fb_ai.push(id);
        return Json(json!({"success": true})).into_response();
    }
    let off: usize = h.get("file_offset").unwrap().to_str().unwrap().parse().unwrap();
    assert!(h.get("authorization").unwrap().to_str().unwrap().starts_with("OAuth "));
    let mut s = m.lock().unwrap();
    assert_eq!(off, s.fb.len(), "Facebook resume must continue at file_offset");
    if !s.fb_failed {
        // Keep half the bytes, then fail like a dropped connection.
        s.fb_failed = true;
        let half = body.len() / 2;
        s.fb.extend_from_slice(&body[..half]);
        return StatusCode::BAD_GATEWAY.into_response();
    }
    s.fb.extend_from_slice(&body);
    Json(json!({"h": "handle-123"})).into_response()
}
const FB_CHUNK: u64 = 16 * 1024 * 1024;
async fn fb_publish(State(m): State<M>, Path(page): Path<String>, req: axum::extract::Request) -> Response {
    use axum::extract::FromRequest;
    assert_eq!(page, "page-1");
    let multipart = req.headers().get("content-type").is_some_and(|v| v.to_str().unwrap().starts_with("multipart/form-data"));
    if multipart {
        // Chunked upload: transfer phase.
        let mut mp = axum::extract::Multipart::from_request(req, &()).await.unwrap();
        let (mut off, mut chunk, mut phase, mut sess) = (0u64, Bytes::new(), String::new(), String::new());
        while let Some(f) = mp.next_field().await.unwrap() {
            match f.name().unwrap_or("") {
                "start_offset" => off = f.text().await.unwrap().parse().unwrap(),
                "upload_phase" => phase = f.text().await.unwrap(),
                "upload_session_id" => sess = f.text().await.unwrap(),
                "video_file_chunk" => chunk = f.bytes().await.unwrap(),
                _ => {}
            }
        }
        assert_eq!((phase.as_str(), sess.as_str()), ("transfer", "chunk-sess"));
        let mut s = m.lock().unwrap();
        assert_eq!(off as usize, s.fb_chunked.len(), "chunk must start where Facebook said");
        if off > 0 && !s.fb_chunk_failed {
            s.fb_chunk_failed = true;
            return StatusCode::BAD_GATEWAY.into_response();
        }
        s.fb_chunked.extend_from_slice(&chunk);
        let n = s.fb_chunked.len() as u64;
        return Json(json!({"start_offset": n.to_string(), "end_offset": (n + FB_CHUNK).min(s.fb_chunk_total).to_string()})).into_response();
    }
    let body = String::from_utf8(axum::body::to_bytes(req.into_body(), usize::MAX).await.unwrap().to_vec()).unwrap();
    let mut s = m.lock().unwrap();
    if body.contains("upload_phase=start") {
        let total: u64 = body.split('&').find_map(|kv| kv.strip_prefix("file_size=")).unwrap().parse().unwrap();
        s.fb_chunk_total = total;
        return Json(json!({"upload_session_id": "chunk-sess", "video_id": "fb-video-2", "start_offset": "0", "end_offset": FB_CHUNK.min(total).to_string()})).into_response();
    }
    if body.contains("upload_phase=finish") {
        assert!(body.contains("upload_session_id=chunk-sess"), "{body}");
        assert_eq!(s.fb_chunked.len() as u64, s.fb_chunk_total, "finish only after every byte");
        s.fb_finished.push(body);
        return Json(json!({"success": true})).into_response();
    }
    assert!(body.contains("fbuploader_video_file_chunk=handle-123"), "{body}");
    if s.fb_handle_broken {
        return (StatusCode::BAD_REQUEST, Json(json!({"error": {"code": 6000, "error_subcode": 1363019, "is_transient": false,
            "message": "There was a problem with uploading your video. Please wait a few minutes and try again."}}))).into_response();
    }
    s.fb_published.push(body);
    Json(json!({"id": "fb-video-1"})).into_response()
}

async fn fb_feed(State(m): State<M>, body: String) -> Response {
    let mut s = m.lock().unwrap();
    if body.contains("text_format_preset_id=999") {
        // A retired background: Facebook rejects the whole post.
        return (StatusCode::BAD_REQUEST, Json(json!({"error": {"code": 100, "message": "Invalid parameter text_format_preset_id"}}))).into_response();
    }
    s.fb_feed.push(body);
    Json(json!({"id": format!("page-1_feed{}", s.fb_feed.len())})).into_response()
}
async fn fb_photos(State(m): State<M>, mut mp: axum::extract::Multipart) -> Json<Value> {
    let (mut published, mut size) = (false, 0);
    while let Some(f) = mp.next_field().await.unwrap() {
        match f.name().unwrap_or("") {
            "published" => published = f.text().await.unwrap() == "true",
            "source" => size = f.bytes().await.unwrap().len(),
            _ => {}
        }
    }
    let mut s = m.lock().unwrap();
    s.fb_photos.push((published, size));
    Json(json!({"id": "photo-1", "post_id": "page-1_photo1"}))
}
async fn fb_photo_story(State(m): State<M>, body: String) -> Json<Value> {
    assert!(body.contains("photo_id=photo-1"));
    m.lock().unwrap().fb_story.push(body);
    Json(json!({"success": true, "post_id": "story-photo-post"}))
}
async fn fb_video_story(State(m): State<M>, body: String) -> Json<Value> {
    let base = m.lock().unwrap().base.clone();
    if body.contains("upload_phase=start") {
        return Json(json!({"video_id": "story-vid", "upload_url": format!("{base}/fb-rupload/story-vid")}));
    }
    assert!(body.contains("upload_phase=finish") && body.contains("video_id=story-vid"), "{body}");
    m.lock().unwrap().fb_story.push(body);
    Json(json!({"success": true, "post_id": "story-video-post"}))
}
async fn fb_rupload(State(m): State<M>, h: HeaderMap, body: Bytes) -> Json<Value> {
    assert_eq!(h.get("offset").unwrap(), "0");
    assert_eq!(h.get("file_size").unwrap().to_str().unwrap(), body.len().to_string());
    m.lock().unwrap().fb_story_bytes = body.len();
    Json(json!({"success": true}))
}

async fn fb_comment(State(m): State<M>, Path(id): Path<String>, body: String) -> Response {
    assert!(body.contains("access_token=tok"), "comment as the Page: {body}");
    if body.contains("message=refuse+me") {
        return (StatusCode::FORBIDDEN, Json(json!({"error": {"code": 200, "message": "(#200) The permission(s) pages_manage_engagement are not available"}}))).into_response();
    }
    let mut s = m.lock().unwrap();
    s.fb_comments.push((id, body));
    Json(json!({"id": format!("comment-{}", s.fb_comments.len())})).into_response()
}

// ---------- TikTok ----------
async fn tt_init(State(m): State<M>, Json(v): Json<Value>) -> Json<Value> {
    bump(&m, "tt_init");
    let si = &v["source_info"];
    let (size, chunk, count) = (si["video_size"].as_u64().unwrap(), si["chunk_size"].as_u64().unwrap(), si["total_chunk_count"].as_u64().unwrap());
    assert_eq!(si["source"], "FILE_UPLOAD");
    assert_eq!(count, size / chunk, "total_chunk_count = floor(size/chunk)");
    let mut s = m.lock().unwrap();
    (s.tt_total, s.tt_chunk, s.tt_chunks) = (size, chunk, count);
    Json(json!({"data": {"publish_id": "v_inbox_file~1", "upload_url": format!("{}/tt-up/1", s.base)}, "error": {"code": "ok"}}))
}
async fn tt_put(State(m): State<M>, h: HeaderMap, body: Bytes) -> Response {
    let (range, total) = parse_range(&h).unwrap();
    let (a, b) = range.unwrap();
    let mut s = m.lock().unwrap();
    assert_eq!(total, s.tt_total);
    if a > 0 && !s.tt_failed {
        s.tt_failed = true;
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    assert_eq!(a as usize, s.tt.len(), "TikTok chunks must arrive in order");
    let len = b - a + 1;
    assert_eq!(body.len() as u64, len);
    let is_last = b + 1 == total;
    if is_last {
        assert!(len <= 128 * 1024 * 1024);
    } else {
        assert_eq!(len, s.tt_chunk);
    }
    s.tt.extend_from_slice(&body);
    if is_last { StatusCode::CREATED } else { StatusCode::PARTIAL_CONTENT }.into_response()
}
async fn tt_status(State(m): State<M>) -> Json<Value> {
    let mut s = m.lock().unwrap();
    s.tt_polls += 1;
    let st = if s.tt_polls < 2 { "PROCESSING_UPLOAD" } else { "SEND_TO_USER_INBOX" };
    Json(json!({"data": {"status": st}, "error": {"code": "ok"}}))
}

// ---------- Telegram ----------
const TG_CHAT: i64 = -1001234567890;
async fn tg(State(m): State<M>, Path((token, method)): Path<(String, String)>, req: axum::extract::Request) -> Response {
    use axum::extract::FromRequest;
    assert_eq!(token, "bot123:tg-secret");
    let ok = |result: Value| Json(json!({"ok": true, "result": result})).into_response();
    let multipart = req.headers().get("content-type").is_some_and(|v| v.to_str().unwrap().starts_with("multipart/form-data"));
    let (mut fields, mut file) = (HashMap::new(), vec![]);
    if multipart {
        let mut mp = axum::extract::Multipart::from_request(req, &()).await.unwrap();
        while let Some(f) = mp.next_field().await.unwrap() {
            let name = f.name().unwrap_or("").to_string();
            if let Some(file_name) = f.file_name().map(String::from) {
                fields.insert("file_field".into(), name);
                fields.insert("file_name".into(), file_name);
                file = f.bytes().await.unwrap().to_vec();
            } else {
                fields.insert(name, f.text().await.unwrap());
            }
        }
    } else {
        let body = axum::body::to_bytes(req.into_body(), usize::MAX).await.unwrap();
        let v: Value = serde_json::from_slice(&body).unwrap_or(json!({}));
        for (k, x) in v.as_object().cloned().unwrap_or_default() {
            fields.insert(k, x.as_str().map(String::from).unwrap_or_else(|| x.to_string()));
        }
    }
    let mut s = m.lock().unwrap();
    match method.as_str() {
        "getMe" => ok(json!({"id": 123, "is_bot": true, "first_name": "Beacon", "username": "beacon_test_bot"})),
        "getChat" => {
            assert_eq!(fields["chat_id"], TG_CHAT.to_string());
            ok(json!({"id": TG_CHAT, "type": "channel", "title": "Test Channel"}))
        }
        "getChatMember" => {
            assert_eq!(fields["user_id"], "123");
            ok(json!({"status": "administrator", "user": {"id": 123}, "can_post_messages": s.tg_can_post}))
        }
        "getChatMemberCount" => ok(json!(321)),
        "getUpdates" => {
            let offset = fields.get("offset").and_then(|o| o.parse::<i64>().ok());
            s.tg_offsets.push(offset);
            let list: Vec<Value> = s.tg_updates.iter().filter(|u| u["update_id"].as_i64() >= offset).cloned().collect();
            ok(json!(list))
        }
        "sendMessage" | "sendPhoto" | "sendVideo" => {
            assert_eq!(fields["chat_id"], TG_CHAT.to_string());
            match s.tg_next.pop() {
                Some("flood") => return (StatusCode::TOO_MANY_REQUESTS, Json(json!({"ok": false, "error_code": 429,
                    "description": "Too Many Requests: retry after 7", "parameters": {"retry_after": 7}}))).into_response(),
                Some("kicked") => return (StatusCode::FORBIDDEN, Json(json!({"ok": false, "error_code": 403,
                    "description": "Forbidden: bot was kicked from the channel chat"}))).into_response(),
                // The post may or may not exist: Telegram's gateway answered instead of the API.
                Some("gateway") => {
                    s.tg_sent.push((method, fields, file));
                    return (StatusCode::BAD_GATEWAY, "<html>502 Bad Gateway</html>").into_response();
                }
                _ => {}
            }
            s.tg_sent.push((method, fields, file));
            ok(json!({"message_id": 40 + s.tg_sent.len(), "chat": {"id": TG_CHAT, "type": "channel", "title": "Test Channel"}}))
        }
        other => (StatusCode::NOT_FOUND, Json(json!({"ok": false, "error_code": 404, "description": format!("Not Found: {other}")}))).into_response(),
    }
}

async fn start_mock() -> M {
    let m: M = Arc::new(Mutex::new(Mock::default()));
    let app = Router::new()
        .route("/upload/youtube/v3/videos", post(yt_init))
        .route("/yt-session/1", put(yt_put))
        .route("/youtube/v3/videos", get(yt_status))
        .route("/youtube/v3/channels", get(yt_channels))
        .route("/v27.0/app-1/uploads", post(fb_uploads))
        .route("/v27.0/{id}", get(fb_get).post(fb_post))
        .route("/v27.0/{page}/videos", post(fb_publish))
        .route("/v27.0/{page}/feed", post(fb_feed))
        .route("/v27.0/{page}/comments", post(fb_comment))
        .route("/v27.0/{page}/photos", post(fb_photos))
        .route("/v27.0/{page}/photo_stories", post(fb_photo_story))
        .route("/v27.0/{page}/video_stories", post(fb_video_story))
        .route("/fb-rupload/{vid}", post(fb_rupload))
        .route("/v2/post/publish/inbox/video/init/", post(tt_init))
        .route("/tt-up/1", put(tt_put))
        .route("/v2/post/publish/status/fetch/", post(tt_status))
        .route("/{token}/{method}", post(tg))
        .layer(axum::extract::DefaultBodyLimit::disable())
        .with_state(m.clone());
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    m.lock().unwrap().base = base.clone();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    unsafe {
        std::env::set_var("BEACON_MOCK_BASE", &base);
        for (k, v) in [
            ("YOUTUBE_CLIENT_ID", "yt"), ("YOUTUBE_CLIENT_SECRET", "s"),
            ("FACEBOOK_APP_ID", "app-1"), ("FACEBOOK_APP_SECRET", "s"),
            ("TIKTOK_CLIENT_KEY", "tt"), ("TIKTOK_CLIENT_SECRET", "s"),
            ("TELEGRAM_BOT_TOKEN", "123:tg-secret"),
        ] {
            std::env::set_var(k, v);
        }
    }
    m
}

async fn setup(dir: &std::path::Path, size: usize) -> (AppState, Vec<u8>, String) {
    let mut cfg = crate::config::Config::from_env();
    cfg.data_dir = dir.to_owned();
    for d in [cfg.data_dir.clone(), cfg.media_dir(), cfg.tmp_dir(), cfg.thumb_dir()] {
        std::fs::create_dir_all(&d).unwrap();
    }
    let db = crate::db::Db::open(&cfg.data_dir.join("app.db")).unwrap();
    let st = AppState::new(cfg, db).unwrap();
    let data: Vec<u8> = (0..size).map(|i| (i * 31 % 251) as u8).collect();
    let path = st.cfg.media_dir().join("v.mp4");
    std::fs::write(&path, &data).unwrap();
    std::fs::write(format!("{}.jpg", path.to_string_lossy()), vec![7u8; 300000]).unwrap();
    let p = path.to_string_lossy().to_string();
    let n = data.len() as i64;
    st.db
        .call(move |c| {
            c.execute(
                "INSERT INTO media(id,filename,path,size,mime,kind,state,created_at,updated_at) VALUES('m1','v.mp4',?1,?2,'video/mp4','video','ready',0,0)",
                rusqlite::params![p, n],
            )?;
            c.execute(
                "INSERT INTO media(id,filename,path,size,mime,kind,state,created_at,updated_at) VALUES('i1','p.jpg',?1,300000,'image/jpeg','image','ready',0,0)",
                [format!("{p}.jpg")],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    (st, data, "m1".into())
}

async fn add_target(st: &AppState, platform: &str, ext: &str, user: Option<&str>, media: &str) -> i64 {
    add_target_with(st, platform, ext, user, Some(media), "Caption #tag", json!({"privacy": "public"})).await
}

async fn add_target_with(st: &AppState, platform: &str, ext: &str, user: Option<&str>, media: Option<&str>, caption: &str, settings: Value) -> i64 {
    let acc = accounts::upsert(
        st,
        platform,
        Discovered {
            external_id: ext.into(),
            name: format!("{platform} test"),
            username: Some("tester".into()),
            avatar_url: None,
            access_token: "tok".into(),
            refresh_token: Some("rt".into()),
            user_token: user.map(String::from),
            expires_at: Some(now() + 3600 * 24),
            refresh_expires_at: None,
            scopes: None,
            meta: json!({}),
        },
    )
    .await
    .unwrap();
    let media = media.map(String::from);
    let caption = caption.to_string();
    let settings = settings.to_string();
    st.db
        .call(move |c| {
            c.execute(
                "INSERT INTO posts(media_id,title,caption,scheduled_at,created_at,updated_at) VALUES(?1,'Title',?2,0,0,0)",
                rusqlite::params![media, caption],
            )?;
            let pid = c.last_insert_rowid();
            c.execute(
                "INSERT INTO post_targets(post_id,account_id,state,run_at,settings_json,created_at,updated_at) VALUES(?1,?2,'scheduled',0,?3,0,0)",
                rusqlite::params![pid, acc, settings],
            )?;
            Ok(c.last_insert_rowid())
        })
        .await
        .unwrap()
}

async fn drive(st: &AppState, target: i64) -> (String, Option<String>, Option<String>) {
    for _ in 0..12 {
        let state: String = st
            .db
            .call(move |c| Ok(c.query_row("SELECT state FROM post_targets WHERE id=?1", [target], |r| r.get(0))?))
            .await
            .unwrap();
        if ["published", "inbox_sent", "failed", "unknown"].contains(&state.as_str()) {
            break;
        }
        crate::worker::run_target(st, target, state == "processing").await.unwrap();
    }
    st.db
        .call(move |c| {
            Ok(c.query_row(
                "SELECT state, external_id, last_error FROM post_targets WHERE id=?1",
                [target],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?)
        })
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn publishers_resume_and_deliver_exact_bytes() {
    let m = start_mock().await;
    let dir = std::env::temp_dir().join(format!("beacon-mock-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    // 70 MB: two+ YouTube chunks, four TikTok chunks (last one absorbs the remainder).
    let (st, data, media) = setup(&dir, 70 * 1024 * 1024 + 12345).await;

    // YouTube
    let t = add_target(&st, "youtube", "UC-test", None, &media).await;
    crate::worker::run_target(&st, t, false).await.unwrap();
    // Delivery checkpoint: no status request yet and the session still exists.
    // After a restart, even a stale upload-path dispatch must only resume status.
    st.db.blocking(|c| {
        let durable: bool = c.query_row(
            "SELECT state='processing' AND external_id='yt-video-1' AND session_json IS NOT NULL AND published_at IS NULL
             FROM post_targets WHERE id=?1", [t], |r| r.get(0),
        )?;
        assert!(durable);
        Ok(())
    }).unwrap();
    assert!(!m.lock().unwrap().hits.contains_key("yt_status"));
    crate::worker::run_target(&st, t, false).await.unwrap();
    crate::worker::run_target(&st, t, true).await.unwrap();
    st.db.blocking(|c| {
        let pending: bool = c.query_row(
            "SELECT state='processing' AND published_at IS NULL FROM post_targets WHERE id=?1", [t], |r| r.get(0),
        )?;
        assert!(pending, "uploaded is not processed");
        Ok(())
    }).unwrap();
    let (state, ext, warn) = drive(&st, t).await;
    assert_eq!(state, "published", "youtube error: {warn:?}");
    assert_eq!(ext.as_deref(), Some("yt-video-1"));
    assert!(warn.unwrap_or_default().contains("instead of"), "private-lock warning expected");
    assert!(m.lock().unwrap().yt_failed);
    assert!(m.lock().unwrap().yt == data, "YouTube bytes differ");
    assert_eq!(m.lock().unwrap().hits["yt_init"], 1, "no second upload session");

    assert_eq!(m.lock().unwrap().hits["yt_status"], 2);
    // Keep provider failures and temporary loss of visibility out of published.
    for (remote, expected, detail) in [
        ("yt-rejected", "failed", "duplicate"),
        ("yt-failed", "failed", "codec"),
        ("yt-outage", "processing", "503"),
        ("yt-missing", "processing", "not returned"),
    ] {
        let target = add_target(&st, "youtube", "UC-test", None, &media).await;
        st.db.blocking(|c| {
            c.execute("UPDATE post_targets SET state='processing', external_id=?1 WHERE id=?2", rusqlite::params![remote, target])?;
            Ok(())
        }).unwrap();
        crate::worker::run_target(&st, target, true).await.unwrap();
        st.db.blocking(|c| {
            let (state, err, published_at, id): (String, String, Option<i64>, String) = c.query_row(
                "SELECT state, last_error, published_at, external_id FROM post_targets WHERE id=?1", [target],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )?;
            assert_eq!(state, expected, "{remote}: {err}");
            assert!(err.contains(detail), "{remote}: {err}");
            assert!(published_at.is_none());
            assert_eq!(id, remote);
            Ok(())
        }).unwrap();
    }
    // A corrupt or expired checkpoint must not silently start a fresh upload.
    let base = m.lock().unwrap().base.clone();
    for session in ["not-json".to_string(), json!({
        "upload_uri": format!("{base}/yt-expired"),
        "size": data.len(),
    }).to_string()] {
        let target = add_target(&st, "youtube", "UC-test", None, &media).await;
        st.db.blocking(|c| {
            c.execute("UPDATE post_targets SET state='uploading', session_json=?1 WHERE id=?2", rusqlite::params![session, target])?;
            Ok(())
        }).unwrap();
        let (state, id, _) = drive(&st, target).await;
        assert_eq!(state, "unknown");
        assert!(id.is_none());
    }
    assert_eq!(m.lock().unwrap().hits["yt_init"], 1, "confirmation must not start a fresh upload");

    // Facebook
    let t = add_target(&st, "facebook", "page-1", Some("user-tok"), &media).await;
    let (state, ext, err) = drive(&st, t).await;
    assert_eq!(state, "published", "facebook error: {err:?}");
    assert_eq!(ext.as_deref(), Some("fb-video-1"));
    assert!(m.lock().unwrap().fb == data, "Facebook bytes differ");
    assert_eq!(m.lock().unwrap().fb_published.len(), 1, "published exactly once");
    assert_eq!(m.lock().unwrap().hits["fb_start"], 1);

    // Facebook refuses the upload handle (6000/1363019) → chunked Page upload, resumed after a dropped chunk.
    {
        let mut s = m.lock().unwrap();
        s.fb_handle_broken = true;
        s.fb.clear();
    }
    let t = add_target_with(&st, "facebook", "page-1", Some("user-tok"), Some(&media), "Caption #tag", json!({"first_comment": "Link in bio 👇"})).await;
    let (state, ext, err) = drive(&st, t).await;
    assert_eq!(state, "published", "facebook chunked error: {err:?}");
    assert_eq!(err, None, "no warning");
    assert_eq!(ext.as_deref(), Some("fb-video-2"));
    {
        let s = m.lock().unwrap();
        assert!(s.fb_chunk_failed, "a chunk failure was injected");
        assert!(s.fb_chunked == data, "Facebook chunked bytes differ");
        assert_eq!(s.fb_finished.len(), 1, "finished exactly once");
        assert!(s.fb_finished[0].contains("description=Caption+%23tag") && s.fb_finished[0].contains("published=true"), "{}", s.fb_finished[0]);
        assert_eq!(s.fb_published.len(), 1, "handle never published");
        assert_eq!(s.fb_comments.len(), 1, "one first comment");
        assert_eq!(s.fb_comments[0].0, "fb-video-2", "comment goes on the video once it is live");
        assert!(s.fb_comments[0].1.contains("message=Link+in+bio+%F0%9F%91%87"), "{}", s.fb_comments[0].1);
    }

    // TikTok inbox
    let t = add_target(&st, "tiktok", "open-1", None, &media).await;
    let (state, ext, err) = drive(&st, t).await;
    assert_eq!(state, "inbox_sent", "tiktok error: {err:?}");
    assert_eq!(ext.as_deref(), Some("v_inbox_file~1"));
    assert!(m.lock().unwrap().tt == data, "TikTok bytes differ");
    assert_eq!(m.lock().unwrap().hits["tt_init"], 1);
    assert_eq!(m.lock().unwrap().tt_chunks, 4);

    // Facebook text post with a retired background → falls back to plain text, link + AI label kept.
    let t = add_target_with(&st, "facebook", "page-1", Some("user-tok"), None, "Short text",
        json!({"post_type": "post", "made_with_ai": true, "text_format_preset_id": "999"})).await;
    let (state, ext, warn) = drive(&st, t).await;
    assert_eq!(state, "published", "fb text: {warn:?}");
    assert_eq!(ext.as_deref(), Some("page-1_feed1"));
    assert!(warn.unwrap_or_default().contains("plain text"));
    {
        let s = m.lock().unwrap();
        assert_eq!(s.fb_feed.len(), 1, "posted once");
        assert!(s.fb_feed[0].contains("message=Short+text"), "{}", s.fb_feed[0]);
        assert!(!s.fb_feed[0].contains("text_format_preset_id"));
        assert!(s.fb_ai.contains(&"page-1_feed1".to_string()), "AI label on text post");
    }

    // Text post with a link card.
    let t = add_target_with(&st, "facebook", "page-1", Some("user-tok"), None, "Read this", json!({"post_type": "post", "url": "https://example.com/a"})).await;
    let (state, _, err) = drive(&st, t).await;
    assert_eq!(state, "published", "fb link: {err:?}");
    assert!(m.lock().unwrap().fb_feed[1].contains("link=https%3A%2F%2Fexample.com%2Fa"), "{}", m.lock().unwrap().fb_feed[1]);

    // Facebook photo post.
    let t = add_target_with(&st, "facebook", "page-1", Some("user-tok"), Some("i1"), "A photo", json!({"post_type": "post", "first_comment": "Shop: example.com"})).await;
    let (state, ext, err) = drive(&st, t).await;
    assert_eq!(state, "published", "fb photo: {err:?}");
    assert_eq!(ext.as_deref(), Some("page-1_photo1"));
    assert_eq!(m.lock().unwrap().fb_comments.last().unwrap().0, "page-1_photo1");

    // A refused first comment leaves the post published, with a warning that says how to fix it.
    let t = add_target_with(&st, "facebook", "page-1", Some("user-tok"), None, "Text", json!({"post_type": "post", "first_comment": "refuse me"})).await;
    let (state, _, warn) = drive(&st, t).await;
    assert_eq!(state, "published");
    let warn = warn.unwrap_or_default();
    assert!(warn.contains("first comment was not added") && warn.contains("pages_manage_engagement"), "{warn}");
    assert_eq!(m.lock().unwrap().fb_photos.last(), Some(&(true, 300000)));

    // Facebook photo story (unpublished upload, then photo_stories).
    let comments_before = m.lock().unwrap().fb_comments.len();
    let t = add_target_with(&st, "facebook", "page-1", Some("user-tok"), Some("i1"), "", json!({"post_type": "story", "made_with_ai": true, "first_comment": "x"})).await;
    let (state, ext, err) = drive(&st, t).await;
    assert_eq!(state, "published", "fb photo story: {err:?}");
    assert_eq!(ext.as_deref(), Some("story-photo-post"));
    assert_eq!(m.lock().unwrap().fb_photos.last(), Some(&(false, 300000)));
    assert!(m.lock().unwrap().fb_story[0].contains("is_ai_generated=true"));
    assert_eq!(m.lock().unwrap().fb_comments.len(), comments_before, "stories get no comment");

    // Facebook video story (start → upload → wait → finish).
    let t = add_target_with(&st, "facebook", "page-1", Some("user-tok"), Some("m1"), "", json!({"post_type": "story"})).await;
    let (state, ext, err) = drive(&st, t).await;
    assert_eq!(state, "published", "fb video story: {err:?}");
    assert_eq!(ext.as_deref(), Some("story-video-post"));
    assert_eq!(m.lock().unwrap().fb_story_bytes, data.len());
    assert_eq!(m.lock().unwrap().fb_story.len(), 2);

    // Analytics collector.
    crate::analytics::refresh(&st, true).await;
    let a = crate::analytics::summary(&st, None, 30).await.unwrap();
    let yt = a["posts"].as_array().unwrap().iter().find(|p| p["platform"] == "youtube").unwrap().clone();
    assert_eq!(yt["views"], 1234, "{a}");
    assert_eq!(yt["likes"], 56);
    let fbp = a["posts"].as_array().unwrap().iter().find(|p| p["platform"] == "facebook" && p["likes"] == 9).cloned();
    assert!(fbp.is_some(), "facebook engagement: {a}");
    let followers: Vec<i64> = a["channels"].as_array().unwrap().iter().filter_map(|c| c["followers"].as_i64()).collect();
    assert!(followers.contains(&5000) && followers.contains(&777), "{followers:?}");

    telegram(&st, &m, &data).await;

    // YouTube refuses a text-only post cleanly.
    let t = add_target_with(&st, "youtube", "UC-test", None, None, "x", json!({})).await;
    let (state, _, err) = drive(&st, t).await;
    assert_eq!(state, "failed");
    assert!(err.unwrap_or_default().contains("needs a video"));

    let _ = std::fs::remove_dir_all(&dir);
}

async fn tg_state(st: &AppState, target: i64) -> (String, Option<String>, Option<String>, Option<i64>, Option<String>) {
    st.db
        .call(move |c| {
            Ok(c.query_row(
                "SELECT state, external_url, last_error, next_retry_at, session_json FROM post_targets WHERE id=?1",
                [target],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )?)
        })
        .await
        .unwrap()
}

/// Telegram: connect by "/connect <code>", then text, photo and video posts, and every answer
/// that must not lead to a second copy of the post.
async fn telegram(st: &AppState, m: &M, data: &[u8]) {
    use crate::platform::telegram;
    let chat = TG_CHAT.to_string();
    let sent = |m: &M| m.lock().unwrap().tg_sent.len();

    // Connect: the command in the channel is found once, and read updates are confirmed.
    m.lock().unwrap().tg_updates = vec![
        json!({"update_id": 7, "message": {"text": "/connect 00000000", "chat": {"id": 55, "type": "private"}}}),
        json!({"update_id": 8, "channel_post": {"text": "/connect a1b2c3d4", "chat": {"id": TG_CHAT, "type": "channel"}}}),
    ];
    assert_eq!(telegram::find_connect(st, "ffffffff").await.unwrap(), None);
    assert_eq!(telegram::find_connect(st, "a1b2c3d4").await.unwrap(), None, "already confirmed updates are gone");
    m.lock().unwrap().tg_updates.push(json!({"update_id": 9, "channel_post": {"text": "/connect a1b2c3d4", "chat": {"id": TG_CHAT, "type": "channel"}}}));
    assert_eq!(telegram::find_connect(st, "a1b2c3d4").await.unwrap(), Some(TG_CHAT));
    assert_eq!(m.lock().unwrap().tg_offsets, vec![None, Some(9), Some(9)]);

    // A bot without the "Post messages" right is refused with instructions; with it the channel connects.
    let refused = telegram::check_chat(st, &chat).await.unwrap_err().to_string();
    assert!(refused.contains("Post messages") && refused.contains("@beacon_test_bot"), "{refused}");
    m.lock().unwrap().tg_can_post = true;
    let found = telegram::check_chat(st, &chat).await.unwrap();
    assert_eq!((found.external_id.as_str(), found.name.as_str(), found.username.as_deref()), (chat.as_str(), "Test Channel", None));
    let account = accounts::upsert(st, "telegram", found).await.unwrap();
    let add = |media: Option<&'static str>, caption: &'static str| async move {
        let media = media.map(String::from);
        st.db
            .call(move |c| {
                c.execute("INSERT INTO posts(media_id,title,caption,scheduled_at,created_at,updated_at) VALUES(?1,'Title',?2,0,0,0)", rusqlite::params![media, caption])?;
                let pid = c.last_insert_rowid();
                c.execute("INSERT INTO post_targets(post_id,account_id,state,run_at,created_at,updated_at) VALUES(?1,?2,'scheduled',0,0,0)", [pid, account])?;
                Ok(c.last_insert_rowid())
            })
            .await
            .unwrap()
    };

    // Text post: a private channel gets a t.me/c link.
    let t = add(None, "Hello မင်္ဂလာပါ").await;
    let (state, ext, err) = drive(st, t).await;
    assert_eq!(state, "published", "telegram text: {err:?}");
    assert_eq!(ext.as_deref(), Some("41"));
    assert_eq!(tg_state(st, t).await.1.as_deref(), Some("https://t.me/c/1234567890/41"));
    {
        let s = m.lock().unwrap();
        assert_eq!(s.tg_sent[0].0, "sendMessage");
        assert_eq!(s.tg_sent[0].1["text"], "Hello မင်္ဂလာပါ");
    }

    // Photo with a caption.
    let t = add(Some("i1"), "A photo").await;
    let (state, _, err) = drive(st, t).await;
    assert_eq!(state, "published", "telegram photo: {err:?}");
    {
        let s = m.lock().unwrap();
        let (method, f, bytes) = &s.tg_sent[1];
        assert_eq!((method.as_str(), f["file_field"].as_str(), f["file_name"].as_str(), f["caption"].as_str()), ("sendPhoto", "photo", "photo.jpg", "A photo"));
        assert_eq!(bytes.len(), 300000);
    }

    // Telegram's own limits are checked before anything is sent: 70 MB is over the 50 MB bot limit.
    let t = add(Some("m1"), "Too big").await;
    let (state, _, err) = drive(st, t).await;
    assert_eq!(state, "failed");
    assert!(err.unwrap_or_default().contains("50 MB"));
    let t = add(Some("i1"), Box::leak("x".repeat(1025).into_boxed_str())).await;
    let (state, _, err) = drive(st, t).await;
    assert_eq!(state, "failed");
    assert!(err.unwrap_or_default().contains("1,024"));
    assert_eq!(sent(m), 2, "refused posts never reach Telegram");

    // Video: exact bytes, streaming flag, no caption field when there is no text.
    let small = &data[..3 * 1024 * 1024 + 7];
    let path = st.cfg.media_dir().join("small.mp4");
    std::fs::write(&path, small).unwrap();
    let (p, n) = (path.to_string_lossy().to_string(), small.len() as i64);
    st.db
        .call(move |c| {
            c.execute(
                "INSERT INTO media(id,filename,path,size,mime,kind,width,height,duration,state,created_at,updated_at)
                 VALUES('m2','small.mp4',?1,?2,'video/mp4','video',1080,1920,12.4,'ready',0,0)",
                rusqlite::params![p, n],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let t = add(Some("m2"), "").await;
    let (state, _, err) = drive(st, t).await;
    assert_eq!(state, "published", "telegram video: {err:?}");
    {
        let s = m.lock().unwrap();
        let (method, f, bytes) = &s.tg_sent[2];
        assert_eq!((method.as_str(), f["file_name"].as_str(), f["supports_streaming"].as_str()), ("sendVideo", "video.mp4", "true"));
        assert_eq!((f["width"].as_str(), f["height"].as_str(), f["duration"].as_str()), ("1080", "1920", "12"));
        assert!(!f.contains_key("caption"));
        assert!(bytes == small, "Telegram bytes differ");
    }

    // Flood control: Telegram created nothing, so Beacon waits the time it was told and sends once.
    m.lock().unwrap().tg_next = vec!["flood"];
    let t = add(None, "After the flood").await;
    crate::worker::run_target(st, t, false).await.unwrap();
    let (state, _, _, retry_at, session) = tg_state(st, t).await;
    assert_eq!(state, "uploading");
    assert!(retry_at.unwrap() >= now() + 7 && session.is_none());
    let (state, _, _) = drive(st, t).await;
    assert_eq!(state, "published");
    assert_eq!(sent(m), 4);

    // An answer that proves nothing (502 from the gateway): never sent again without a person.
    m.lock().unwrap().tg_next = vec!["gateway"];
    let t = add(None, "Maybe posted").await;
    let (state, _, err) = drive(st, t).await;
    assert_eq!(state, "unknown");
    assert!(err.unwrap_or_default().contains("Mark published"));
    assert_eq!(sent(m), 5);
    // Retry is the owner's decision to send it again.
    assert!(crate::posts::retry(State(st.clone()), Path(t)).await.is_ok());
    let (state, _, _) = drive(st, t).await;
    assert_eq!(state, "published");
    assert_eq!(sent(m), 6);

    // Beacon stopped between sending and recording: the next run must not send again.
    let t = add(None, "Interrupted").await;
    st.db
        .call(move |c| {
            c.execute("UPDATE post_targets SET state='uploading', session_json=?2 WHERE id=?1", rusqlite::params![t, json!({"sent_at": now()}).to_string()])?;
            Ok(())
        })
        .await
        .unwrap();
    let (state, _, _) = drive(st, t).await;
    assert_eq!(state, "unknown");
    assert_eq!(sent(m), 6, "an interrupted send is not repeated");
    assert!(crate::posts::cancel(State(st.clone()), Path(t)).await.is_ok());

    // Bot removed from the channel: the channel asks to be reconnected and the post waits.
    m.lock().unwrap().tg_next = vec!["kicked"];
    let t = add(None, "After reconnect").await;
    crate::worker::run_target(st, t, false).await.unwrap();
    let acc = accounts::get(st, account).await.unwrap().unwrap();
    assert_eq!(acc.status, "needs_reauth");
    assert!(acc.status_detail.unwrap_or_default().contains("Post messages"));
    assert_ne!(tg_state(st, t).await.0, "failed");
    let again = telegram::check_chat(st, &chat).await.unwrap();
    assert_eq!(accounts::upsert(st, "telegram", again).await.unwrap(), account, "reconnecting keeps the same channel");
    crate::worker::run_target(st, t, false).await.unwrap();
    assert_eq!(tg_state(st, t).await.0, "published");
    assert_eq!(sent(m), 7);

    // The editor applies the same limits before a post is saved.
    let form = |media: Option<&str>, text: &str| {
        let mut f: Vec<(String, String)> = vec![("action".into(), "now".into()), ("accounts".into(), account.to_string()), ("caption".into(), text.into())];
        if let Some(id) = media {
            f.push(("media_id".into(), id.into()));
        }
        f
    };
    assert!(crate::posts::parse_form(st, &form(None, "Hi")).await.is_ok());
    assert!(crate::posts::parse_form(st, &form(None, "")).await.err().unwrap().contains("Write something"));
    assert!(crate::posts::parse_form(st, &form(Some("m1"), "Hi")).await.err().unwrap().contains("50 MB"));
    assert!(crate::posts::parse_form(st, &form(Some("m2"), &"x".repeat(1025))).await.err().unwrap().contains("1,024"));
    assert!(crate::posts::parse_form(st, &form(Some("m2"), "Hi")).await.is_ok());

    // Analytics: the member count is the one number a bot can read.
    crate::analytics::refresh(st, true).await;
    let a = crate::analytics::summary(st, Some(account), 30).await.unwrap();
    assert!(a["channels"].as_array().unwrap().iter().any(|c| c["followers"] == 321), "{a}");
}

#[tokio::test]
async fn approval_rechecks_incomplete_drafts() {
    use crate::posts::{parse_form, reschedule, save};
    let dir = std::env::temp_dir().join(format!("beacon-draft-{}", uuid::Uuid::new_v4()));
    let (st, _, media) = setup(&dir, 32).await;
    add_target(&st, "youtube", "yt", None, &media).await;
    let mut fields = vec![("action".into(), "draft".into())];
    let id = save(&st, None, parse_form(&st, &fields).await.unwrap()).await.unwrap();
    let at = now() + 3600;
    assert!(reschedule(&st, id, at, true).await.is_err());

    fields.push(("accounts".into(), "1".into()));
    save(&st, Some(id), parse_form(&st, &fields).await.unwrap()).await.unwrap();
    reschedule(&st, id, at, false).await.unwrap();
    assert!(reschedule(&st, id, at, true).await.unwrap_err().contains("video"));
    fields.push(("media_id".into(), media));
    save(&st, Some(id), parse_form(&st, &fields).await.unwrap()).await.unwrap();
    reschedule(&st, id, at, true).await.unwrap();
    st.db.blocking(|c| {
        let scheduled: bool = c.query_row(
            "SELECT state='scheduled' AND run_at=?2 FROM post_targets WHERE post_id=?1",
            [id, at], |r| r.get(0),
        )?;
        assert!(scheduled);
        Ok(())
    }).unwrap();
    fields.push(("accounts".into(), "999".into()));
    assert!(parse_form(&st, &fields).await.is_err());
    drop(st);
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn retry_processing_checks_status_without_republishing() {
    let dir = std::env::temp_dir().join(format!("beacon-retry-{}", uuid::Uuid::new_v4()));
    let (st, _, media) = setup(&dir, 32).await;
    let id = add_target(&st, "youtube", "yt", None, &media).await;
    st.db.blocking(|c| {
        c.execute(
            "UPDATE post_targets SET state='processing', external_id='remote', session_json='{}', next_retry_at=?1",
            [now() + 300],
        )?;
        Ok(())
    }).unwrap();
    assert!(crate::posts::retry(State(st.clone()), Path(id)).await.is_ok());
    st.db.blocking(|c| {
        let polling: bool = c.query_row(
            "SELECT state='processing' AND next_retry_at IS NULL AND external_id='remote' FROM post_targets",
            [], |r| r.get(0),
        )?;
        assert!(polling);
        Ok(())
    }).unwrap();
    assert!(crate::posts::retry(State(st.clone()), Path(id)).await.is_err());
    assert!(crate::posts::cancel(State(st.clone()), Path(id)).await.is_err());
    drop(st);
    std::fs::remove_dir_all(dir).unwrap();
}
