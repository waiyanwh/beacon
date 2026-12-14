# Configuration

Beacon is configured with environment variables, normally in `.env` next to `docker-compose.yaml`. A commented template is in [`.env.example`](../.env.example). Restart after changes: `docker compose up -d`.

## Core

| Variable | Default | Meaning |
|---|---|---|
| `BEACON_BASE_URL` | `http://localhost:4010` | The public address you open Beacon at, without a trailing slash. OAuth redirect URIs are built from it, and cookies are marked `Secure` when it starts with `https://`. |
| `BEACON_INITIAL_PASSWORD` | | Login password set on start **only if no password exists yet** (min 10 characters). Remove it after the first start. |
| `BEACON_BIND` | `0.0.0.0:4010` | Address and port to listen on (inside the container). |
| `BEACON_DATA` | `./data` (`/data` in Docker) | Where the database, media and backups live. |
| `BEACON_MASTER_KEY` | generated | 64 hex characters (32 bytes) used to encrypt platform tokens. If unset, a key is generated once into `data/secret.key`. Generate one with `openssl rand -hex 32`. |

## Uploads and storage

| Variable | Default | Meaning |
|---|---|---|
| `BEACON_RETENTION_DAYS` | `14` | Delete a media file this many days after every post using it has finished. `0` keeps files forever. Files still used by a scheduled post are never deleted. |
| `BEACON_UPLOAD_CONCURRENCY` | `2` | How many platform uploads run at the same time. |
| `BEACON_MAX_PATCH_MB` | `95` | Largest chunk the browser sends per upload request. Cloudflare rejects request bodies over 100 MB, so keep it below that behind Cloudflare. Raise it on a direct connection for slightly faster uploads. |
| `BEACON_DISK_RESERVE_GB` | `2` | Refuse new uploads that would leave less free disk than this. |

## YouTube

| Variable | Meaning |
|---|---|
| `YOUTUBE_CLIENT_ID`, `YOUTUBE_CLIENT_SECRET` | OAuth client from Google Cloud. See [platforms/youtube.md](platforms/youtube.md). |
| `YOUTUBE_SCOPES` | Override the requested scopes (default: `youtube.upload youtube.readonly youtube`). |

## Facebook Pages

| Variable | Meaning |
|---|---|
| `FACEBOOK_APP_ID`, `FACEBOOK_APP_SECRET` | Meta app credentials. See [platforms/facebook.md](platforms/facebook.md). |
| `FACEBOOK_SCOPES` | Override the requested permissions (default: `pages_show_list,business_management,pages_manage_posts,pages_manage_engagement,pages_read_engagement,read_insights`). |
| `FACEBOOK_GRAPH_VERSION` | Graph API version (default `v27.0`). |

## TikTok

| Variable | Default | Meaning |
|---|---|---|
| `TIKTOK_CLIENT_KEY`, `TIKTOK_CLIENT_SECRET` | | TikTok app credentials. See [platforms/tiktok.md](platforms/tiktok.md). |
| `TIKTOK_DIRECT_POST` | `false` | `true` publishes straight to the profile (needs an audited app). `false` sends videos to the creator's TikTok inbox to finish in the app. |
| `TIKTOK_SCOPES` | `user.info.basic,video.upload,video.publish` | Add `user.info.stats` to collect follower counts for analytics. |

## Telegram

| Variable | Default | Meaning |
|---|---|---|
| `TELEGRAM_BOT_TOKEN` | | Token of your bot from @BotFather. See [platforms/telegram.md](platforms/telegram.md). |
| `TELEGRAM_API_BASE` | `https://api.telegram.org` | Address of a self-hosted [local Bot API server](https://core.telegram.org/bots/api#using-a-local-bot-api-server). With it, videos can be up to 2,000 MB instead of 50 MB. |

A platform whose variables are empty simply doesn't appear under **Add Channel**.

## Logging

| Variable | Default | Meaning |
|---|---|---|
| `RUST_LOG` | `beacon=info,tower_http=warn` | Log filter, e.g. `beacon=debug`. |

## Development and testing only

| Variable | Meaning |
|---|---|
| `BEACON_DISABLE_WORKER=1` | Don't publish anything or refresh analytics (useful for demos and UI work). |
| `BEACON_MOCK_BASE` | Send every platform API call to this base URL instead (used by the test suite). |
