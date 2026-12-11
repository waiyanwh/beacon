//! Facebook Pages: OAuth (one login → every Page), Resumable Upload API, publish, status poll.
//! https://developers.facebook.com/docs/video-api/guides/publishing
//! https://developers.facebook.com/docs/graph-api/guides/upload

use std::time::Duration;

use anyhow::{anyhow, bail};
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncSeekExt};

use super::{body_snippet, Job, Outcome, PublishError};
use crate::accounts::{self, Discovered};
use crate::app::{now, AppState};

fn ver() -> String {
    std::env::var("FACEBOOK_GRAPH_VERSION").unwrap_or_else(|_| "v27.0".into())
}
fn graph() -> String {
    format!("{}/{}", super::host("https://graph.facebook.com"), ver())
}
fn graph_video() -> String {
    format!("{}/{}", super::host("https://graph-video.facebook.com"), ver())
}

fn app(st: &AppState) -> anyhow::Result<&crate::config::OAuthApp> {
    st.cfg.facebook.as_ref().ok_or_else(|| anyhow!("FACEBOOK_APP_ID / FACEBOOK_APP_SECRET are not set"))
}

pub fn auth_url(st: &AppState, state: &str) -> anyhow::Result<String> {
    let a = app(st)?;
    Ok(format!(
        "https://www.facebook.com/{}/dialog/oauth?client_id={}&redirect_uri={}&state={}&scope={}&response_type=code",
        ver(),
        urlencoding::encode(&a.client_id),
        urlencoding::encode(&super::redirect_uri(st, "facebook")),
        state,
        urlencoding::encode(&a.scopes),
    ))
}

/// Facebook errors come back as {"error":{"message","type","code","error_subcode","error_user_msg"}}.
fn fb_error(v: &Value) -> Option<(i64, i64, String)> {
    let e = v.get("error")?;
    let msg = e["error_user_msg"].as_str().or(e["message"].as_str()).unwrap_or("unknown error").to_string();
    Some((e["code"].as_i64().unwrap_or(0), e["error_subcode"].as_i64().unwrap_or(0), msg))
}

async fn get_json(st: &AppState, url: &str) -> anyhow::Result<Value> {
    let res = st.http.get(url).timeout(Duration::from_secs(60)).send().await?;
    let status = res.status();
    let v: Value = res.json().await.unwrap_or(Value::Null);
    if let Some((code, sub, msg)) = fb_error(&v) {
        bail!("Facebook error {code}/{sub} ({status}): {msg}");
    }
    if !status.is_success() {
        bail!("Facebook returned {status}: {}", body_snippet(&v.to_string()));
    }
    Ok(v)
}

pub async fn exchange_and_discover(st: &AppState, code: &str) -> anyhow::Result<Vec<Discovered>> {
    let a = app(st)?;
    let short = get_json(
        st,
        &format!(
            "{}/oauth/access_token?client_id={}&client_secret={}&redirect_uri={}&code={}",
            graph(),
            urlencoding::encode(&a.client_id),
            urlencoding::encode(&a.client_secret),
            urlencoding::encode(&super::redirect_uri(st, "facebook")),
            urlencoding::encode(code)
        ),
    )
    .await?;
    let short_token = short["access_token"].as_str().ok_or_else(|| anyhow!("no access_token from Facebook"))?;

    // Long-lived user token (~60 days). Page tokens derived from it do not expire.
    let long = get_json(
        st,
        &format!(
            "{}/oauth/access_token?grant_type=fb_exchange_token&client_id={}&client_secret={}&fb_exchange_token={}",
            graph(),
            urlencoding::encode(&a.client_id),
            urlencoding::encode(&a.client_secret),
            urlencoding::encode(short_token)
        ),
    )
    .await?;
    let user_token = long["access_token"].as_str().unwrap_or(short_token).to_string();
    let user_exp = long["expires_in"].as_i64().map(|e| now() + e);

    // Check what was actually granted.
    let perms = get_json(st, &format!("{}/me/permissions?access_token={}", graph(), urlencoding::encode(&user_token))).await?;
    let granted: Vec<String> = perms["data"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter(|p| p["status"] == "granted")
                .filter_map(|p| p["permission"].as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();
    for need in ["pages_manage_posts", "pages_show_list"] {
        if !granted.iter().any(|g| g == need) {
            bail!("Facebook did not grant '{need}'. Connect again and allow every permission (and tick all your Pages).");
        }
    }

    let mut pages: Vec<Value> = vec![];
    let mut url = format!(
        "{}/me/accounts?fields=id,name,username,access_token,picture.type(large){{url}},tasks&limit=100&access_token={}",
        graph(),
        urlencoding::encode(&user_token)
    );
    for _ in 0..10 {
        let v = get_json(st, &url).await?;
        pages.extend(v["data"].as_array().cloned().unwrap_or_default());
        match v["paging"]["next"].as_str() {
            Some(n) => url = n.to_string(),
            None => break,
        }
    }
    // Pages owned through Business Manager do not always appear in me/accounts.
    if granted.iter().any(|g| g == "business_management") {
        if let Ok(b) = get_json(st, &format!("{}/me/businesses?fields=id&limit=50&access_token={}", graph(), urlencoding::encode(&user_token))).await {
            for biz in b["data"].as_array().cloned().unwrap_or_default() {
                let id = biz["id"].as_str().unwrap_or_default();
                for edge in ["owned_pages", "client_pages"] {
                    if let Ok(v) = get_json(
                        st,
                        &format!(
                            "{}/{id}/{edge}?fields=id,name,username,access_token,picture.type(large){{url}}&limit=100&access_token={}",
                            graph(),
                            urlencoding::encode(&user_token)
                        ),
                    )
                    .await
                    {
                        for p in v["data"].as_array().cloned().unwrap_or_default() {
                            if p["access_token"].is_string() && !pages.iter().any(|x| x["id"] == p["id"]) {
                                pages.push(p);
                            }
                        }
                    }
                }
            }
        }
    }

    Ok(pages
        .into_iter()
        .filter(|p| p["access_token"].is_string())
        .map(|p| Discovered {
            external_id: p["id"].as_str().unwrap_or_default().to_string(),
            name: p["name"].as_str().unwrap_or("Facebook Page").to_string(),
            username: p["username"].as_str().map(String::from),
            avatar_url: p["picture"]["data"]["url"].as_str().map(String::from),
            access_token: p["access_token"].as_str().unwrap_or_default().to_string(),
            refresh_token: None,
            user_token: Some(user_token.clone()),
            expires_at: None,
            // We keep the *user* token's expiry here: uploads need it.
            refresh_expires_at: user_exp,
            scopes: Some(granted.join(",")),
            meta: json!({}),
        })
        .collect())
}

#[derive(Serialize, Deserialize, Debug, Default)]
struct Session {
    upload_id: Option<String>,
    size: u64,
    handle: Option<String>,
    publish_started_at: Option<i64>,
    video_id: Option<String>,
    /// post | photo | text | story_video | story_photo
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    photo_id: Option<String>,
    #[serde(default)]
    story_uploaded: bool,
    #[serde(default)]
    ai_marked: bool,
    /// The Page's chunked upload (start → transfer → finish), used when Facebook refuses the
    /// Resumable Upload API handle.
    #[serde(default)]
    chunked: bool,
    #[serde(default)]
    chunk_session: Option<String>,
    #[serde(default)]
    chunk_video: Option<String>,
    #[serde(default)]
    chunk_start: u64,
    #[serde(default)]
    chunk_end: u64,
}

/// Postiz-compatible Facebook settings.
struct Opts {
    story: bool,
    url: Option<String>,
    title: Option<String>,
    ai: bool,
    preset: Option<String>,
}
fn opts(job: &Job) -> Opts {
    let st = |k: &str| job.settings[k].as_str().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    Opts {
        story: job.settings["post_type"] == "story",
        url: st("url"),
        title: st("title"),
        ai: job.settings["made_with_ai"].as_bool().unwrap_or(false),
        preset: st("text_format_preset_id"),
    }
}

/// Facebook background presets for short text-only posts (same list Postiz uses).
pub const PRESET_MAX_CHARS: usize = 130;
pub const PRESETS: &[(&str, &str)] = &[
    ("106018623298955", "Solid purple"), ("365653833956649", "Pink tropical plants"), ("618093735238824", "Brown illustration"),
    ("191761991491375", "3D hearts"), ("2193627793985415", "3D heart-eyes emojis"), ("200521337465306", "3D flame emojis"),
    ("1821844087883360", "Walking yellow illustration"), ("177465482945164", "Light purple 3D cube pattern"),
    ("160419724814650", "Orange with pink illustration"), ("248623902401250", "3D smiling emoji"), ("240401816771706", "3D rose emojis"),
    ("1868855943417360", "3D crying-laughter emoji"), ("255989551804163", "Eye pink illustration"), ("1792915444087912", "Illustration"),
    ("1654916007940525", "Light grey illustration"), ("1679248482160767", "Light blue illustration"),
    ("518948401838663", "Pink heart pattern on pink"), ("423339708139719", "Illustration"), ("204187940028597", "Solid red"),
    ("621731364695726", "Solid red"), ("518596398537417", "Red illustration"), ("134273813910336", "Tree red illustration"),
    ("217321755510854", "Pink and purple hearts on pink"), ("323371698179784", "Sunset red illustration"),
    ("901751159967576", "Gradient, dark orange-red"), ("552118025129095", "Brown illustration"), ("263789377694911", "Apple red illustration"),
    ("606643333067842", "Tulip light-orange illustration"), ("458988134561491", "Cat dark-orange illustration"),
    ("548109108916650", "Unicorn red illustration"), ("175493843120364", "Pink and yellow gradient"), ("338976169966519", "Stairs beige illustration"),
    ("206513879997925", "Spiral beige illustration"), ("168373304017982", "Cube beige illustration"), ("1271157196337260", "Solid red"),
    ("174496469882866", "Lemon yellow illustration"), ("862667370603267", "Egg light-yellow illustration"), ("127541261450947", "Ball green illustration"),
    ("218067308976029", "Light grey illustration"), ("688479024672716", "Gradient, teal light-green"), ("238863426886624", "Cat light-blue illustration"),
    ("301029513638534", "Solid teal"), ("154977255088164", "Solid teal"), ("1941912679424590", "Gradient, grey dark-grey"),
    ("396343990807392", "Flower teal illustration"), ("143093446467972", "Blue clouds on dark blue"), ("161409924510923", "Rocket ship makes heart in sky"),
    ("145893972683590", "Solid dark purple"), ("217761075370932", "Solid blue"), ("931584293685988", "Wave blue illustration"),
    ("148862695775447", "Pink and purple hearts on purple"), ("100114277230063", "Deep sea blue illustration"), ("558836317844129", "Spiral purple illustration"),
    ("172497526576609", "Watermelon light-purple illustration"), ("433967226963128", "Solid purple"), ("197865920864520", "Donut light-purple illustration"),
    ("643122496026756", "Pink illustration"), ("762009070855346", "Balloon light-grey illustration"), ("228164237768720", "Grey heart pattern on black"),
    ("146487026137131", "Rain black illustration"), ("221828835275596", "Glasses light-grey illustration"), ("1903718606535395", "Solid red"),
    ("1881421442117417", "Solid black"), ("249307305544279", "Gradient, red-blue"), ("1777259169190672", "Gradient, purple-magenta"),
    ("303063890126415", "Yellow/orange/pink gradient"), ("122708641613922", "Gradient, dark-grey-black"), ("319468561816672", "Dark blue illustration"),
    ("121945541697934", "Pink illustration"), ("288211338285858", "Blue illustration"), ("446330032368780", "Gradient, red"),
    ("219266485227663", "Solid magenta"), ("1289741387813798", "Solid dark red"), ("1365883126823705", "Solid blue"),
];

async fn save_session(st: &AppState, target_id: i64, s: &Session) -> anyhow::Result<()> {
    let v = serde_json::to_string(s)?;
    st.db
        .call(move |c| {
            c.execute("UPDATE post_targets SET session_json=?2 WHERE id=?1", rusqlite::params![target_id, v])?;
            Ok(())
        })
        .await
}

async fn save_progress(st: &AppState, target_id: i64, bytes: u64) {
    let _ = st
        .db
        .call(move |c| {
            c.execute(
                "UPDATE post_targets SET progress_bytes=?2, updated_at=?3 WHERE id=?1",
                rusqlite::params![target_id, bytes as i64, now()],
            )?;
            Ok(())
        })
        .await;
}

fn classify(status: StatusCode, v: &Value, during: &str) -> PublishError {
    let (code, sub, msg) = fb_error(v).unwrap_or((0, 0, body_snippet(&v.to_string())));
    let text = format!("Facebook {during} failed ({status}, code {code}/{sub}): {msg}");
    if code == 190 || [458, 459, 460, 463, 464, 467].contains(&sub) {
        return PublishError::Reauth(format!("{text}\n\nReconnect Facebook (Add Channel → Facebook Pages)."));
    }
    if code == 10 || (200..300).contains(&code) {
        return PublishError::Fail(format!("{text}\n\nThe app is missing a permission for this Page. Reconnect Facebook and allow every permission."));
    }
    if [1, 2, 4, 17, 32, 341, 368, 613].contains(&code) || status.is_server_error() || status == StatusCode::TOO_MANY_REQUESTS {
        return PublishError::retry(text);
    }
    PublishError::Fail(text)
}

async fn user_token(st: &AppState, job: &Job) -> Result<String, PublishError> {
    let t = accounts::tokens(st, job.account.id).await.map_err(|e| PublishError::Fail(e.to_string()))?;
    match t.user {
        Some(u) => Ok(u),
        None => Err(PublishError::Reauth("No Facebook user login stored. Reconnect Facebook.".into())),
    }
}

async fn start_upload(st: &AppState, utok: &str, job: &Job) -> Result<String, PublishError> {
    let a = app(st).map_err(|e| PublishError::Fail(e.to_string()))?;
    let name = job.media_path.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "video.mp4".into());
    let res = st
        .http
        .post(format!("{}/{}/uploads", graph(), a.client_id))
        .query(&[
            ("file_name", name.as_str()),
            ("file_length", &job.media_size.to_string()),
            ("file_type", "video/mp4"),
            ("access_token", utok),
        ])
        .timeout(Duration::from_secs(60))
        .send()
        .await?;
    let status = res.status();
    let v: Value = res.json().await.unwrap_or(Value::Null);
    if !status.is_success() || v.get("error").is_some() {
        return Err(classify(status, &v, "upload start"));
    }
    v["id"].as_str().map(String::from).ok_or_else(|| PublishError::retry(format!("No upload id: {v}")))
}

async fn upload_offset(st: &AppState, utok: &str, upload_id: &str) -> Result<Option<u64>, PublishError> {
    let res = st
        .http
        .get(format!("{}/{}", graph(), upload_id))
        .header("Authorization", format!("OAuth {utok}"))
        .timeout(Duration::from_secs(60))
        .send()
        .await?;
    let status = res.status();
    let v: Value = res.json().await.unwrap_or(Value::Null);
    if status == StatusCode::NOT_FOUND || v.get("error").is_some() && status.is_client_error() {
        return Ok(None); // session gone
    }
    if !status.is_success() {
        return Err(classify(status, &v, "upload status"));
    }
    Ok(v["file_offset"].as_u64().or_else(|| v["file_offset"].as_str().and_then(|s| s.parse().ok())).or(Some(0)))
}

/// Streams the file from `offset` to the end in one request. Returns the handle.
async fn send_bytes(st: &AppState, utok: &str, upload_id: &str, job: &Job, offset: u64) -> Result<String, PublishError> {
    let mut f = tokio::fs::File::open(&job.media_path).await?;
    f.seek(std::io::SeekFrom::Start(offset)).await?;
    let st2 = st.clone();
    let target = job.target_id;
    let mut sent = offset;
    let mut last_save = std::time::Instant::now();
    let stream = futures_util::StreamExt::map(tokio_util::io::ReaderStream::with_capacity(f, 256 * 1024), move |chunk| {
        if let Ok(b) = &chunk {
            sent += b.len() as u64;
            if last_save.elapsed() > Duration::from_secs(3) {
                last_save = std::time::Instant::now();
                let st3 = st2.clone();
                let s = sent;
                tokio::spawn(async move { save_progress(&st3, target, s).await });
            }
        }
        chunk
    });
    let res = st
        .http
        .post(format!("{}/{}", graph(), upload_id))
        .header("Authorization", format!("OAuth {utok}"))
        .header("file_offset", offset.to_string())
        .header("Content-Length", (job.media_size - offset).to_string())
        .timeout(Duration::from_secs(12 * 3600))
        .body(reqwest::Body::wrap_stream(stream))
        .send()
        .await?;
    let status = res.status();
    let v: Value = res.json().await.unwrap_or(Value::Null);
    if !status.is_success() || v.get("error").is_some() {
        return Err(classify(status, &v, "upload"));
    }
    v["h"].as_str().map(String::from).ok_or_else(|| PublishError::retry(format!("Upload finished without a handle: {v}")))
}

pub async fn publish(st: &AppState, job: &Job) -> Result<Outcome, PublishError> {
    let o = opts(job);
    match (o.story, job.media_kind.as_str()) {
        (false, "video") => publish_video(st, job, &o).await,
        (false, "image") => publish_feed(st, job, &o, true).await,
        (false, _) => publish_feed(st, job, &o, false).await,
        (true, "video") => story_video(st, job, &o).await,
        (true, "image") => story_photo(st, job, &o).await,
        (true, _) => Err(PublishError::Fail("A Facebook story needs a photo or a video.".into())),
    }
}

async fn publish_video(st: &AppState, job: &Job, o: &Opts) -> Result<Outcome, PublishError> {
    if job.media_size > 10 * 1024 * 1024 * 1024 {
        return Err(PublishError::Fail("Facebook accepts videos up to 10 GB.".into()));
    }
    let mut s: Session = job
        .session
        .as_ref()
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .filter(|s: &Session| s.size == job.media_size)
        .unwrap_or_else(|| Session { size: job.media_size, ..Default::default() });

    // Publish already attempted: never post twice, reconcile instead.
    if let Some(vid) = &s.video_id {
        return Ok(Outcome::Processing { external_id: vid.clone(), url: None });
    }
    if s.chunked {
        return publish_chunked(st, job, o, s).await;
    }
    if let Some(started) = s.publish_started_at {
        if let Some(vid) = find_published(st, job, started).await? {
            s.video_id = Some(vid.clone());
            save_session(st, job.target_id, &s).await?;
            return Ok(Outcome::Processing { external_id: vid, url: None });
        }
        if s.handle.is_none() || now() - started > 600 {
            return Err(PublishError::Unknown(
                "Beacon sent the publish request but never got an answer, and the video is not on the Page yet. Check the Page: if the video is there, click Mark published; otherwise click Retry.".into(),
            ));
        }
    }

    let utok = user_token(st, job).await?;

    if s.handle.is_none() {
        let mut tries = 0;
        loop {
            let upload_id = match &s.upload_id {
                Some(u) => u.clone(),
                None => {
                    let u = start_upload(st, &utok, job).await?;
                    s.upload_id = Some(u.clone());
                    save_session(st, job.target_id, &s).await?;
                    u
                }
            };
            let offset = match upload_offset(st, &utok, &upload_id).await? {
                Some(o) => o,
                None => {
                    s.upload_id = None;
                    save_session(st, job.target_id, &s).await?;
                    continue;
                }
            };
            save_progress(st, job.target_id, offset).await;
            match send_bytes(st, &utok, &upload_id, job, offset).await {
                Ok(h) => {
                    s.handle = Some(h);
                    save_session(st, job.target_id, &s).await?;
                    save_progress(st, job.target_id, job.media_size).await;
                    break;
                }
                Err(PublishError::Retry { msg, after: None }) if tries < 6 => {
                    tries += 1;
                    tracing::warn!("facebook upload: {msg} (retry {tries})");
                    tokio::time::sleep(Duration::from_secs(5 * tries)).await;
                }
                Err(e) => return Err(e),
            }
        }
    }

    // Publish with the Page token.
    let page_token = accounts::access_token(st, &job.account).await?;
    s.publish_started_at = Some(now());
    save_session(st, job.target_id, &s).await?;
    let title: String = o.title.clone().unwrap_or_else(|| job.title.clone()).chars().take(255).collect();
    let mut form = vec![
        ("access_token", page_token.clone()),
        ("fbuploader_video_file_chunk", s.handle.clone().unwrap_or_default()),
        ("description", job.caption.clone()),
        ("published", "true".to_string()),
    ];
    if !title.trim().is_empty() {
        form.push(("title", title));
    }
    let res = match st
        .http
        .post(format!("{}/{}/videos", graph_video(), job.account.external_id))
        .form(&form)
        .timeout(Duration::from_secs(300))
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => {
            return Err(PublishError::Retry { msg: format!("Network error while publishing: {e}. Will check the Page before trying again."), after: Some(now() + 60) });
        }
    };
    let status = res.status();
    let v: Value = res.json().await.unwrap_or(Value::Null);
    if !status.is_success() || v.get("error").is_some() {
        // A clean API error means nothing was created; allow a fresh publish later.
        s.publish_started_at = None;
        save_session(st, job.target_id, &s).await?;
        // 6000/1363019 "problem with uploading your video": Facebook refuses the upload handle,
        // and does so again on every retry. Its own chunked Page upload still works.
        if let Some((code, sub, msg)) = fb_error(&v) {
            if code == 6000 || sub == 1363019 {
                tracing::warn!("facebook refused the upload handle ({code}/{sub}: {msg}); switching to chunked upload");
                s.chunked = true;
                s.handle = None;
                s.upload_id = None;
                save_session(st, job.target_id, &s).await?;
                return publish_chunked(st, job, o, s).await;
            }
        }
        let e = classify(status, &v, "publish");
        if let PublishError::Fail(m) = &e {
            if m.contains("handle") || m.contains("fbuploader") {
                // Handle expired/invalid: upload again next time.
                s.handle = None;
                s.upload_id = None;
                save_session(st, job.target_id, &s).await?;
                return Err(PublishError::retry(m.clone()));
            }
        }
        return Err(e);
    }
    let vid = v["id"].as_str().map(String::from).ok_or_else(|| PublishError::Unknown(format!("Facebook answered without a video id: {v}")))?;
    s.video_id = Some(vid.clone());
    save_session(st, job.target_id, &s).await?;
    Ok(Outcome::Processing { external_id: vid, url: None })
}

/// Facebook sends offsets as strings or numbers.
fn num(v: &Value) -> Option<u64> {
    v.as_u64().or_else(|| v.as_str()?.parse().ok())
}

/// The Page's chunked video upload, all with the Page token:
/// https://developers.facebook.com/docs/video-api/guides/publishing (upload_phase start/transfer/finish).
/// The video id is fixed at start, so finishing twice can never post a second video.
async fn publish_chunked(st: &AppState, job: &Job, o: &Opts, mut s: Session) -> Result<Outcome, PublishError> {
    let page_token = accounts::access_token(st, &job.account).await?;
    let url = format!("{}/{}/videos", graph_video(), job.account.external_id);

    // finish was sent before but its answer was lost
    let refinish = s.publish_started_at.is_some() && s.chunk_session.is_some();

    if s.chunk_session.is_none() {
        let v = post_form(
            st,
            url.clone(),
            vec![("access_token", page_token.clone()), ("upload_phase", "start".into()), ("file_size", job.media_size.to_string())],
            "upload start",
        )
        .await?;
        let (Some(sess), Some(vid)) = (v["upload_session_id"].as_str(), v["video_id"].as_str()) else {
            return Err(PublishError::retry(format!("Facebook upload start returned no session: {}", body_snippet(&v.to_string()))));
        };
        s.chunk_session = Some(sess.into());
        s.chunk_video = Some(vid.into());
        s.chunk_start = num(&v["start_offset"]).unwrap_or(0);
        s.chunk_end = num(&v["end_offset"]).unwrap_or(job.media_size);
        save_session(st, job.target_id, &s).await?;
    }
    let sess = s.chunk_session.clone().unwrap_or_default();
    let vid = s.chunk_video.clone().unwrap_or_default();

    // Transfer: Facebook names each next chunk; start == end means it has every byte.
    let mut tries = 0u64;
    while s.chunk_start < s.chunk_end && !refinish {
        let (a, b) = (s.chunk_start, s.chunk_end.min(job.media_size));
        let mut buf = vec![0u8; (b - a) as usize];
        let mut f = tokio::fs::File::open(&job.media_path).await?;
        f.seek(std::io::SeekFrom::Start(a)).await?;
        f.read_exact(&mut buf).await?;
        let form = reqwest::multipart::Form::new()
            .text("access_token", page_token.clone())
            .text("upload_phase", "transfer")
            .text("upload_session_id", sess.clone())
            .text("start_offset", a.to_string())
            .part("video_file_chunk", reqwest::multipart::Part::bytes(buf).file_name("chunk").mime_str("application/octet-stream").unwrap());
        let res = st.http.post(&url).multipart(form).timeout(Duration::from_secs(1800)).send().await;
        let err = match res {
            Err(e) => PublishError::retry(format!("Network error uploading to Facebook: {e}")),
            Ok(res) => {
                let status = res.status();
                let v: Value = res.json().await.unwrap_or(Value::Null);
                if status.is_success() && v.get("error").is_none() {
                    s.chunk_start = num(&v["start_offset"]).unwrap_or(b);
                    s.chunk_end = num(&v["end_offset"]).unwrap_or(b);
                    save_session(st, job.target_id, &s).await?;
                    save_progress(st, job.target_id, s.chunk_start).await;
                    tries = 0;
                    continue;
                }
                let sub = fb_error(&v).map(|e| e.1).unwrap_or(0);
                if sub == 1363037 {
                    // Facebook wants a different chunk: it says which.
                    let d = &v["error"]["error_data"];
                    let d = d.as_str().and_then(|t| serde_json::from_str::<Value>(t).ok()).unwrap_or_else(|| d.clone());
                    if let (Some(x), Some(y)) = (num(&d["start_offset"]), num(&d["end_offset"])) {
                        s.chunk_start = x;
                        s.chunk_end = y;
                        save_session(st, job.target_id, &s).await?;
                        continue;
                    }
                }
                if sub == 1363041 {
                    // Upload session expired: begin a new one next run.
                    s.chunk_session = None;
                    s.chunk_video = None;
                    save_session(st, job.target_id, &s).await?;
                    return Err(PublishError::retry(format!("Facebook upload session expired ({})", body_snippet(&v.to_string()))));
                }
                let e = classify(status, &v, "upload");
                if sub == 1363019 {
                    PublishError::retry(e.message())
                } else {
                    e
                }
            }
        };
        match err {
            PublishError::Retry { msg, after: None } if tries < 6 => {
                tries += 1;
                tracing::warn!("facebook chunked upload: {msg} (retry {tries})");
                tokio::time::sleep(Duration::from_secs(5 * tries)).await;
            }
            e => return Err(e),
        }
    }

    // Finish = publish.
    s.publish_started_at = Some(now());
    save_session(st, job.target_id, &s).await?;
    let title: String = o.title.clone().unwrap_or_else(|| job.title.clone()).chars().take(255).collect();
    let mut form = vec![
        ("access_token", page_token.clone()),
        ("upload_phase", "finish".to_string()),
        ("upload_session_id", sess),
        ("description", job.caption.clone()),
        ("published", "true".to_string()),
    ];
    if !title.trim().is_empty() {
        form.push(("title", title));
    }
    match post_form(st, url, form, "publish").await {
        Ok(_) => {}
        // A finish we never heard back from: this video id is the only one it could have made.
        Err(_) if refinish => {}
        Err(e @ PublishError::Retry { .. }) => return Err(e),
        Err(e) => {
            s.publish_started_at = None;
            save_session(st, job.target_id, &s).await?;
            return Err(e);
        }
    }
    s.video_id = Some(vid.clone());
    save_session(st, job.target_id, &s).await?;
    Ok(Outcome::Processing { external_id: vid, url: None })
}

/// Look for a video on the Page created after `since` with our title/description.
async fn find_published(st: &AppState, job: &Job, since: i64) -> Result<Option<String>, PublishError> {
    let page_token = accounts::access_token(st, &job.account).await?;
    let url = format!(
        "{}/{}/videos?type=uploaded&fields=id,title,description,created_time&limit=15&access_token={}",
        graph(),
        job.account.external_id,
        urlencoding::encode(&page_token)
    );
    let v = get_json(st, &url).await.map_err(|e| PublishError::retry(format!("{e:#}")))?;
    for item in v["data"].as_array().cloned().unwrap_or_default() {
        let created = item["created_time"]
            .as_str()
            .and_then(|s| chrono::DateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S%z").ok())
            .map(|d| d.timestamp())
            .unwrap_or(0);
        let same_text = item["description"].as_str().unwrap_or("") == job.caption
            || (!job.title.is_empty() && item["title"].as_str().unwrap_or("") == job.title);
        if created >= since - 120 && same_text {
            return Ok(item["id"].as_str().map(String::from));
        }
    }
    Ok(None)
}

fn session(job: &Job) -> Session {
    job.session.as_ref().and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default()
}

pub async fn poll(st: &AppState, job: &Job) -> Result<Outcome, PublishError> {
    let mut s = session(job);
    if s.kind.as_deref() == Some("story_video") {
        return poll_story_video(st, job, &mut s).await;
    }
    let vid = job.external_id.clone().ok_or_else(|| PublishError::Fail("No video id to check.".into()))?;
    let page_token = accounts::access_token(st, &job.account).await?;
    let v = get_json(
        st,
        &format!("{}/{vid}?fields=status,permalink_url,published&access_token={}", graph(), urlencoding::encode(&page_token)),
    )
    .await
    .map_err(|e| PublishError::retry(format!("{e:#}")))?;
    let url = v["permalink_url"].as_str().map(|p| if p.starts_with("http") { p.to_string() } else { format!("https://www.facebook.com{p}") });
    let vs = v["status"]["video_status"].as_str().unwrap_or("");
    match vs {
        "ready" | "published" => {
            if opts(job).ai && !s.ai_marked {
                mark_video_ai(st, job, &vid, &page_token).await;
                s.ai_marked = true;
                let _ = save_session(st, job.target_id, &s).await;
            }
            Ok(Outcome::Published { external_id: vid, url, warning: None })
        }
        "error" | "upload_failed" | "expired" => {
            let detail = v["status"]["processing_phase"]["errors"].to_string();
            Err(PublishError::Fail(format!("Facebook could not process the video ({vs}). {}", body_snippet(&detail))))
        }
        _ => Ok(Outcome::Processing { external_id: vid, url }),
    }
}

// ---------- text / photo posts ----------

async fn post_form(st: &AppState, url: String, form: Vec<(&str, String)>, during: &str) -> Result<Value, PublishError> {
    let res = st.http.post(url).form(&form).timeout(Duration::from_secs(120)).send().await.map_err(|e| PublishError::Retry {
        msg: format!("Network error during Facebook {during}: {e}. Will check the Page before trying again."),
        after: Some(now() + 60),
    })?;
    let status = res.status();
    let v: Value = res.json().await.unwrap_or(Value::Null);
    if !status.is_success() || v.get("error").is_some() {
        return Err(classify(status, &v, during));
    }
    Ok(v)
}

async fn upload_photo(st: &AppState, job: &Job, page_token: &str, published: bool, message: Option<&str>) -> Result<Value, PublishError> {
    let bytes = tokio::fs::read(&job.media_path).await?;
    let name = job.media_path.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "photo.jpg".into());
    let part = reqwest::multipart::Part::bytes(bytes).file_name(name).mime_str(&job.media_mime).map_err(|e| PublishError::Fail(e.to_string()))?;
    let mut form = reqwest::multipart::Form::new()
        .text("access_token", page_token.to_string())
        .text("published", published.to_string())
        .part("source", part);
    if let Some(m) = message {
        form = form.text("message", m.to_string());
    }
    let res = st
        .http
        .post(format!("{}/{}/photos", graph(), job.account.external_id))
        .multipart(form)
        .timeout(Duration::from_secs(600))
        .send()
        .await
        .map_err(|e| PublishError::Retry { msg: format!("Network error uploading the photo: {e}"), after: Some(now() + 60) })?;
    let status = res.status();
    let v: Value = res.json().await.unwrap_or(Value::Null);
    if !status.is_success() || v.get("error").is_some() {
        return Err(classify(status, &v, "photo upload"));
    }
    Ok(v)
}

async fn permalink(st: &AppState, id: &str, page_token: &str) -> Option<String> {
    let v = get_json(st, &format!("{}/{id}?fields=permalink_url&access_token={}", graph(), urlencoding::encode(page_token))).await.ok()?;
    v["permalink_url"].as_str().map(|p| if p.starts_with("http") { p.to_string() } else { format!("https://www.facebook.com{p}") })
}

/// Facebook only accepts the AI label as an edit of the published post. Best effort: the post is live.
async fn mark_ai(st: &AppState, post_id: &str, page_token: &str) -> bool {
    match post_form(st, format!("{}/{post_id}", graph()), vec![("access_token", page_token.to_string()), ("is_ai_generated", "true".into())], "AI label").await {
        Ok(_) => true,
        Err(e) => {
            tracing::warn!("facebook AI label not added to {post_id}: {e:?}");
            false
        }
    }
}

async fn mark_video_ai(st: &AppState, job: &Job, vid: &str, page_token: &str) {
    // The label only shows when the edit goes to the video's Page post.
    if let Ok(v) = get_json(st, &format!("{}/{vid}?fields=post_id&access_token={}", graph(), urlencoding::encode(page_token))).await {
        if let Some(pid) = v["post_id"].as_str() {
            mark_ai(st, &format!("{}_{pid}", job.account.external_id), page_token).await;
        }
    }
}

/// The "first comment" setting: posts it as the Page under the live post (video id, photo post or feed post).
/// Returns None when there is nothing to comment.
pub async fn first_comment(st: &AppState, job: &Job, object_id: &str) -> Option<Result<String, String>> {
    let text = job.settings["first_comment"].as_str().map(str::trim).unwrap_or("");
    if text.is_empty() || opts(job).story || object_id.is_empty() {
        return None;
    }
    let token = match accounts::access_token(st, &job.account).await {
        Ok(t) => t,
        Err(e) => return Some(Err(e.message().to_string())),
    };
    let form = vec![("access_token", token), ("message", text.to_string())];
    Some(match post_form(st, format!("{}/{object_id}/comments", graph()), form, "first comment").await {
        Ok(v) => Ok(v["id"].as_str().unwrap_or_default().to_string()),
        Err(PublishError::Fail(m)) if m.contains("missing a permission") || m.contains("code 200/") || m.contains("code 10/") => Err(format!(
            "{m}\n\nCommenting needs the pages_manage_engagement permission: reconnect Facebook (Add Channel → Facebook Pages) and allow it."
        )),
        Err(e) => Err(e.message().to_string()),
    })
}

/// Find a feed post created after `since` with this message (to never post twice after a lost answer).
async fn find_feed_post(st: &AppState, job: &Job, since: i64, page_token: &str) -> Result<Option<String>, PublishError> {
    let url = format!(
        "{}/{}/posts?fields=id,message,created_time&limit=15&since={}&access_token={}",
        graph(),
        job.account.external_id,
        since - 120,
        urlencoding::encode(page_token)
    );
    let v = get_json(st, &url).await.map_err(|e| PublishError::retry(format!("{e:#}")))?;
    Ok(v["data"]
        .as_array()
        .and_then(|a| a.iter().find(|p| p["message"].as_str().unwrap_or("").trim() == job.caption.trim()))
        .and_then(|p| p["id"].as_str().map(String::from)))
}

async fn publish_feed(st: &AppState, job: &Job, o: &Opts, photo: bool) -> Result<Outcome, PublishError> {
    let mut s = session(job);
    s.kind = Some(if photo { "photo" } else { "text" }.into());
    let page_token = accounts::access_token(st, &job.account).await?;
    if !photo && job.caption.trim().is_empty() && o.url.is_none() {
        return Err(PublishError::Fail("A text post needs some text or a link.".into()));
    }
    if let Some(started) = s.publish_started_at {
        if let Some(id) = find_feed_post(st, job, started, &page_token).await? {
            let url = permalink(st, &id, &page_token).await;
            return Ok(Outcome::Published { external_id: id, url, warning: None });
        }
        if now() - started < 600 {
            return Err(PublishError::Retry { msg: "Waiting to see whether the earlier publish went through…".into(), after: Some(now() + 60) });
        }
        return Err(PublishError::Unknown(
            "Beacon sent the post but never got an answer, and it isn't on the Page. Check the Page: if it's there, click Mark published; otherwise click Retry.".into(),
        ));
    }
    s.publish_started_at = Some(now());
    save_session(st, job.target_id, &s).await?;

    let mut warning = None;
    let result = if photo {
        upload_photo(st, job, &page_token, true, Some(&job.caption)).await.map(|v| {
            v["post_id"].as_str().or(v["id"].as_str()).unwrap_or_default().to_string()
        })
    } else {
        let preset = o.preset.clone().filter(|_| job.caption.chars().count() <= PRESET_MAX_CHARS && o.url.is_none());
        let build = |with_preset: bool| {
            let mut f = vec![("access_token", page_token.clone()), ("message", job.caption.clone()), ("published", "true".to_string())];
            if let Some(u) = &o.url {
                f.push(("link", u.clone()));
            }
            if let (true, Some(p)) = (with_preset, &preset) {
                f.push(("text_format_preset_id", p.clone()));
            }
            f
        };
        let url = format!("{}/{}/feed", graph(), job.account.external_id);
        match post_form(st, url.clone(), build(preset.is_some()), "post").await {
            Ok(v) => Ok(v["id"].as_str().unwrap_or_default().to_string()),
            // Facebook retires backgrounds without notice; a rejected preset must not lose the post.
            Err(PublishError::Fail(m)) | Err(PublishError::Retry { msg: m, .. })
                if preset.is_some() && (m.contains("text_format_preset_id") || m.contains("code 1/") || m.contains("code 100/")) =>
            {
                warning = Some("Facebook refused that background, so the post went out as plain text.".to_string());
                post_form(st, url, build(false), "post").await.map(|v| v["id"].as_str().unwrap_or_default().to_string())
            }
            Err(e) => Err(e),
        }
    };
    let id = match result {
        Ok(id) if !id.is_empty() => id,
        Ok(_) => return Err(PublishError::Unknown("Facebook answered without a post id. Check the Page.".into())),
        Err(e) => {
            if !matches!(e, PublishError::Retry { after: Some(_), .. }) {
                // Clean API error: nothing was created.
                s.publish_started_at = None;
                save_session(st, job.target_id, &s).await?;
            }
            return Err(e);
        }
    };
    if o.ai {
        mark_ai(st, &id, &page_token).await;
    }
    let url = permalink(st, &id, &page_token).await;
    Ok(Outcome::Published { external_id: id, url, warning })
}

// ---------- stories ----------

async fn story_photo(st: &AppState, job: &Job, o: &Opts) -> Result<Outcome, PublishError> {
    let mut s = session(job);
    s.kind = Some("story_photo".into());
    if s.publish_started_at.is_some() {
        return Err(PublishError::Unknown(
            "Beacon sent the story but never got an answer. Facebook can't tell us whether it went out: check the Page's stories, then Mark published or Retry.".into(),
        ));
    }
    let page_token = accounts::access_token(st, &job.account).await?;
    let photo_id = match &s.photo_id {
        Some(p) => p.clone(),
        None => {
            // Unpublished upload: invisible until the story call, safe to repeat.
            let v = upload_photo(st, job, &page_token, false, None).await?;
            let p = v["id"].as_str().unwrap_or_default().to_string();
            s.photo_id = Some(p.clone());
            save_session(st, job.target_id, &s).await?;
            p
        }
    };
    s.publish_started_at = Some(now());
    save_session(st, job.target_id, &s).await?;
    let mut f = vec![("access_token", page_token.clone()), ("photo_id", photo_id)];
    if o.ai {
        f.push(("is_ai_generated", "true".into()));
    }
    match post_form(st, format!("{}/{}/photo_stories", graph(), job.account.external_id), f, "story").await {
        Ok(v) => {
            let id = v["post_id"].as_str().unwrap_or_default().to_string();
            Ok(Outcome::Published { url: Some(format!("https://www.facebook.com/stories/{id}")), external_id: id, warning: None })
        }
        Err(e) => {
            if !matches!(e, PublishError::Retry { after: Some(_), .. }) {
                s.publish_started_at = None;
                save_session(st, job.target_id, &s).await?;
            }
            Err(e)
        }
    }
}

async fn story_video(st: &AppState, job: &Job, _o: &Opts) -> Result<Outcome, PublishError> {
    let mut s = session(job);
    s.kind = Some("story_video".into());
    if s.story_uploaded {
        if let Some(v) = &s.video_id {
            return Ok(Outcome::Processing { external_id: v.clone(), url: None });
        }
    }
    let page_token = accounts::access_token(st, &job.account).await?;
    let v = post_form(
        st,
        format!("{}/{}/video_stories", graph(), job.account.external_id),
        vec![("access_token", page_token.clone()), ("upload_phase", "start".into())],
        "story start",
    )
    .await?;
    let vid = v["video_id"].as_str().unwrap_or_default().to_string();
    let upload_url = v["upload_url"].as_str().unwrap_or_default().to_string();
    if vid.is_empty() || upload_url.is_empty() {
        return Err(PublishError::retry(format!("Facebook story start returned no upload URL: {}", body_snippet(&v.to_string()))));
    }
    s.video_id = Some(vid.clone());
    save_session(st, job.target_id, &s).await?;
    let f = tokio::fs::File::open(&job.media_path).await?;
    let res = st
        .http
        .post(&upload_url)
        .header("Authorization", format!("OAuth {page_token}"))
        .header("offset", "0")
        .header("file_size", job.media_size.to_string())
        .header("Content-Length", job.media_size.to_string())
        .timeout(Duration::from_secs(3 * 3600))
        .body(reqwest::Body::wrap_stream(tokio_util::io::ReaderStream::with_capacity(f, 256 * 1024)))
        .send()
        .await?;
    let status = res.status();
    let r: Value = res.json().await.unwrap_or(Value::Null);
    if !status.is_success() || r.get("error").is_some() {
        return Err(classify(status, &r, "story upload"));
    }
    save_progress(st, job.target_id, job.media_size).await;
    s.story_uploaded = true;
    save_session(st, job.target_id, &s).await?;
    Ok(Outcome::Processing { external_id: vid, url: None })
}

async fn poll_story_video(st: &AppState, job: &Job, s: &mut Session) -> Result<Outcome, PublishError> {
    let vid = s.video_id.clone().ok_or_else(|| PublishError::Fail("No story video id.".into()))?;
    if s.publish_started_at.is_some() {
        return Err(PublishError::Unknown(
            "Beacon sent the story but never got an answer. Facebook can't tell us whether it went out: check the Page's stories, then Mark published or Retry.".into(),
        ));
    }
    let page_token = accounts::access_token(st, &job.account).await?;
    let v = get_json(st, &format!("{}/{vid}?fields=status&access_token={}", graph(), urlencoding::encode(&page_token)))
        .await
        .map_err(|e| PublishError::retry(format!("{e:#}")))?;
    match v["status"]["video_status"].as_str().unwrap_or("processing") {
        "error" | "upload_failed" | "expired" => {
            return Err(PublishError::Fail(format!("Facebook could not process the story video. {}", body_snippet(&v["status"].to_string()))))
        }
        "ready" | "upload_complete" => {}
        _ => return Ok(Outcome::Processing { external_id: vid, url: None }),
    }
    s.publish_started_at = Some(now());
    save_session(st, job.target_id, s).await?;
    let mut f = vec![("access_token", page_token), ("upload_phase", "finish".to_string()), ("video_id", vid)];
    if opts(job).ai {
        f.push(("is_ai_generated", "true".into()));
    }
    match post_form(st, format!("{}/{}/video_stories", graph(), job.account.external_id), f, "story publish").await {
        Ok(r) => {
            let id = r["post_id"].as_str().unwrap_or_default().to_string();
            Ok(Outcome::Published { url: Some(format!("https://www.facebook.com/stories/{id}")), external_id: id, warning: None })
        }
        Err(e) => {
            if !matches!(e, PublishError::Retry { after: Some(_), .. }) {
                s.publish_started_at = None;
                save_session(st, job.target_id, s).await?;
            }
            Err(e)
        }
    }
}
