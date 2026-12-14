use std::path::PathBuf;

#[derive(Clone, Debug)]
pub struct OAuthApp {
    pub client_id: String,
    pub client_secret: String,
    pub scopes: String,
}

/// The Telegram bot that posts to every connected channel or group.
#[derive(Clone)]
pub struct TelegramBot {
    pub token: String,
    /// https://api.telegram.org, or a self-hosted Bot API server (uploads up to 2000 MB instead of 50 MB).
    pub api_base: String,
}

// The token must never reach a log line.
impl std::fmt::Debug for TelegramBot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TelegramBot").field("api_base", &self.api_base).finish_non_exhaustive()
    }
}

#[derive(Clone, Debug)]
pub struct Config {
    pub bind: String,
    pub base_url: String,
    pub data_dir: PathBuf,
    pub secure_cookie: bool,
    /// Days to keep media after every target using it is done. 0 = keep forever.
    pub retention_days: i64,
    pub upload_concurrency: usize,
    /// Largest single tus PATCH body we accept (Cloudflare caps requests at 100 MB).
    pub max_patch_bytes: u64,
    /// Refuse uploads that would leave less than this much free disk.
    pub disk_reserve_bytes: u64,
    pub youtube: Option<OAuthApp>,
    pub facebook: Option<OAuthApp>,
    pub tiktok: Option<OAuthApp>,
    pub tiktok_direct_post: bool,
    pub telegram: Option<TelegramBot>,
}

fn env(k: &str) -> Option<String> {
    std::env::var(k).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

fn env_or(k: &str, d: &str) -> String {
    env(k).unwrap_or_else(|| d.to_string())
}

fn app(id: &str, secret: &str, scopes_key: &str, default_scopes: &str) -> Option<OAuthApp> {
    Some(OAuthApp {
        client_id: env(id)?,
        client_secret: env(secret)?,
        scopes: env_or(scopes_key, default_scopes),
    })
}

impl Config {
    pub fn from_env() -> Self {
        let base_url = env_or("BEACON_BASE_URL", "http://localhost:4010")
            .trim_end_matches('/')
            .to_string();
        Config {
            bind: env_or("BEACON_BIND", "0.0.0.0:4010"),
            secure_cookie: base_url.starts_with("https://"),
            base_url,
            data_dir: PathBuf::from(env_or("BEACON_DATA", "./data")),
            retention_days: env_or("BEACON_RETENTION_DAYS", "14").parse().unwrap_or(14),
            upload_concurrency: env_or("BEACON_UPLOAD_CONCURRENCY", "2").parse().unwrap_or(2).max(1),
            max_patch_bytes: env_or("BEACON_MAX_PATCH_MB", "95").parse::<u64>().unwrap_or(95) * 1024 * 1024,
            disk_reserve_bytes: env_or("BEACON_DISK_RESERVE_GB", "2").parse::<u64>().unwrap_or(2)
                * 1024
                * 1024
                * 1024,
            youtube: app(
                "YOUTUBE_CLIENT_ID",
                "YOUTUBE_CLIENT_SECRET",
                "YOUTUBE_SCOPES",
                "https://www.googleapis.com/auth/youtube.upload https://www.googleapis.com/auth/youtube.readonly https://www.googleapis.com/auth/youtube",
            ),
            facebook: app(
                "FACEBOOK_APP_ID",
                "FACEBOOK_APP_SECRET",
                "FACEBOOK_SCOPES",
                "pages_show_list,business_management,pages_manage_posts,pages_manage_engagement,pages_read_engagement,read_insights",
            ),
            tiktok: app(
                "TIKTOK_CLIENT_KEY",
                "TIKTOK_CLIENT_SECRET",
                "TIKTOK_SCOPES",
                "user.info.basic,video.upload,video.publish",
            ),
            tiktok_direct_post: env_or("TIKTOK_DIRECT_POST", "false") == "true",
            // A token never contains quotes; drop any that were copied in with it.
            telegram: env("TELEGRAM_BOT_TOKEN").map(|t| t.trim_matches(['"', '\'']).trim().to_string()).filter(|t| !t.is_empty()).map(|token| TelegramBot {
                token,
                api_base: env_or("TELEGRAM_API_BASE", crate::platform::telegram::CLOUD).trim_end_matches('/').to_string(),
            }),
        }
    }

    pub fn media_dir(&self) -> PathBuf {
        self.data_dir.join("media")
    }
    pub fn tmp_dir(&self) -> PathBuf {
        self.data_dir.join("tmp")
    }
    pub fn thumb_dir(&self) -> PathBuf {
        self.data_dir.join("thumbs")
    }
    /// Channel pictures a platform will not serve to a browser (Telegram).
    pub fn avatar_dir(&self) -> PathBuf {
        self.data_dir.join("avatars")
    }
}
