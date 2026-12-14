<p align="center">
  <img src="docs/assets/banner.webp" alt="Beacon: schedule once, land everywhere" width="100%">
</p>

<p align="center">
  <a href="https://github.com/waiyanwh/beacon/actions/workflows/ci.yml"><img src="https://github.com/waiyanwh/beacon/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="https://github.com/waiyanwh/beacon/pkgs/container/beacon"><img src="https://img.shields.io/badge/docker-ghcr.io%2Fwaiyanwh%2Fbeacon-7c3aed?logo=docker&logoColor=white" alt="Docker image"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-AGPL--3.0-db2777" alt="License: AGPL-3.0"></a>
  <img src="https://img.shields.io/badge/built%20with-Rust-orange?logo=rust" alt="Built with Rust">
  <img src="https://img.shields.io/badge/MCP-ready-8b5cf6" alt="MCP ready">
</p>

<p align="center">
  <b>Beacon</b> is a self-hosted social media scheduler for <b>YouTube</b>, <b>Facebook Pages</b>, <b>TikTok</b> and <b>Telegram</b>.<br>
  Upload once, schedule it everywhere, and let your AI agent do the posting through the built-in <b>MCP server</b>.<br>
  One small Rust binary, one SQLite file, no limits and no subscription.
</p>

<p align="center">
  <a href="#-quick-start">Quick start</a> ·
  <a href="#-features">Features</a> ·
  <a href="docs/README.md">Docs</a> ·
  <a href="docs/mcp.md">AI agents (MCP)</a> ·
  <a href="docs/platforms/README.md">Connect channels</a>
</p>

<br>

<p align="center">
  <img src="docs/assets/calendar-week.webp" alt="Beacon calendar, week view" width="100%">
</p>

## ✨ Features

<table>
<tr>
<td width="50%" valign="top">

### 🗓️ A calendar you'll actually enjoy
Day, week, month and list views. Drag a post to reschedule it, duplicate it, or preview it as it will look on each platform. Every channel avatar carries its platform badge, so two channels with the same name never get mixed up.

### 🏷️ Customers
Running several brands? Create a customer per brand and drag its channels onto it, then focus the calendar on one customer at a time. New posts start with that customer's channels, and one click in the editor swaps to another's.

### 📤 Big uploads that don't break
Resumable uploads of any size, straight from the browser. A dropped connection, a closed laptop or a server restart just resumes where it stopped. Import from a URL too, and keep everything in a media library.

### 🔁 Checks before retrying
Each channel is published, polled and confirmed on its own, with automatic retries and backoff. If a platform never answers, Beacon checks before trying again, and when it can't tell, it asks you instead of guessing.

</td>
<td width="50%" valign="top">

### 🤖 Built for AI agents
A [Model Context Protocol](https://modelcontextprotocol.io) server is built in. Connect Claude Code (or any MCP client) with one command, and your agent can upload, schedule, approve drafts, check what went out and read analytics. A ready-made [skill file](skill/beacon/SKILL.md) teaches it the rules.

### 📊 Analytics
Views, likes, comments and shares per post, plus follower growth per channel, refreshed every 3 hours.

### 🔐 Yours
Self-hosted, single owner, no telemetry. Tokens are encrypted at rest (XChaCha20-Poly1305), the password is hashed with Argon2, logins are rate-limited, and the database is backed up daily.

</td>
</tr>
</table>

### Every platform, done properly

<p align="center">
  <img src="docs/assets/how-it-works.webp" alt="One post goes to YouTube, Facebook Pages and TikTok" width="100%">
</p>

| | What you can post | Options |
|---|---|---|
| <img src="assets/img/youtube.svg" height="14"> **YouTube** | Videos (Shorts included) | Title, description, privacy, category, tags, made for kids, notify subscribers, custom thumbnail |
| <img src="assets/img/facebook.png" height="14"> **Facebook Pages** | Video, photo, text, link posts, stories | Coloured text backgrounds, link cards, video title, first comment, "Made with AI" label |
| <img src="assets/img/tiktok.png" height="14"> **TikTok** | Videos | Inbox upload (finish in the app) or direct post, privacy, comments, duet, stitch |
| <img src="assets/img/telegram.png" height="14"> **Telegram** | Video, photo, text to channels and groups | Posts through your own bot; no developer app or review |

## 🚀 Quick start

You need a machine with Docker, and a domain pointing at it.

```sh
mkdir beacon && cd beacon
curl -fsSLO https://raw.githubusercontent.com/waiyanwh/beacon/main/docker-compose.yaml
curl -fsSL https://raw.githubusercontent.com/waiyanwh/beacon/main/.env.example -o .env
nano .env        # set BEACON_BASE_URL and BEACON_INITIAL_PASSWORD
docker compose up -d
```

Beacon now listens on `127.0.0.1:4010`. Put HTTPS in front of it (two lines of [Caddy](docs/reverse-proxy.md#caddy), or a [Cloudflare Tunnel](docs/reverse-proxy.md#cloudflare-tunnel)), open your domain and sign in.

Then connect your channels. Each platform needs a free developer app that you create once:

| Platform | Guide |
|---|---|
| YouTube | [docs/platforms/youtube.md](docs/platforms/youtube.md) |
| Facebook Pages | [docs/platforms/facebook.md](docs/platforms/facebook.md) |
| TikTok | [docs/platforms/tiktok.md](docs/platforms/tiktok.md) |
| Telegram | [docs/platforms/telegram.md](docs/platforms/telegram.md) |

> [!TIP]
> Just want to look around first?
> `docker run --rm -p 4010:4010 -e BEACON_INITIAL_PASSWORD=change-me-please ghcr.io/waiyanwh/beacon`
> and open http://localhost:4010.

## 🤖 Let your agent post for you

<p align="center">
  <img src="docs/assets/mcp.webp" alt="MCP page" width="100%">
</p>

1. In Beacon, open **MCP** in the left bar and create a key.
2. Connect your agent:
   ```sh
   claude mcp add --transport http --scope user beacon https://beacon.example.com/mcp \
     --header "Authorization: Bearer YOUR_KEY"
   ```
3. Give it the skill: download **SKILL.md** from the same page into `~/.claude/skills/beacon/`.

Then just ask: *"Post this video to all my channels tomorrow at 7pm"*, *"What did best this week?"*, *"Write a TikTok caption for the octopus video and schedule it once I approve."*

15 tools cover the whole workflow: `list_channels`, `import_media_from_url`, `get_upload_url`, `create_post`, `reschedule_post`, `get_post`, `get_analytics` and more. See [docs/mcp.md](docs/mcp.md).

## 📸 Tour

**Editor with a live preview for each platform**
<img src="docs/assets/editor.webp" alt="Post editor with live per-platform preview" width="100%">

**Month view**
<img src="docs/assets/calendar-month.webp" alt="Month view" width="100%">

**Customers: one brand at a time**
<img src="docs/assets/customers.webp" alt="Channels grouped by customer, calendar focused on one customer" width="100%">

**Analytics**
<img src="docs/assets/analytics.webp" alt="Analytics" width="100%">

**Media library**
<img src="docs/assets/media.webp" alt="Media library" width="100%">

## 📚 Documentation

| | |
|---|---|
| [Installation](docs/installation.md) | Docker, from source, updating |
| [Configuration](docs/configuration.md) | Every setting in `.env` |
| [Reverse proxy & HTTPS](docs/reverse-proxy.md) | Caddy, nginx, Cloudflare Tunnel |
| [Connecting channels](docs/platforms/README.md) | YouTube, Facebook Pages, TikTok, Telegram |
| [Customers](docs/customers.md) | Group channels by brand, focus on one at a time |
| [AI agents (MCP)](docs/mcp.md) | Tools, the skill file, uploads from your PC |
| [HTTP API](docs/api.md) | Upload and import media with a key |
| [Operations](docs/operations.md) | Backups, restore, logs, troubleshooting |
| [Development](docs/development.md) | Building, tests, architecture |

## 🧱 How it's built

Rust ([axum](https://github.com/tokio-rs/axum) + [tokio](https://tokio.rs)), SQLite, server-rendered templates with [htmx](https://htmx.org), and [tus](https://tus.io) for resumable uploads. No Node, no Redis, no Postgres, no queue service: a 14 MB binary that idles at about 15 MB of RAM. The look and feel is modelled on [Postiz](https://github.com/gitroomhq/postiz-app), an excellent open-source scheduler; Beacon is a smaller, focused take on the same idea.

## 🤝 Contributing

Issues and pull requests are welcome. See [docs/development.md](docs/development.md) to get a dev server running in a minute; `cargo test` runs every publisher against a fake YouTube, Facebook, TikTok and Telegram, including failures injected mid-upload.

## 📄 License

[AGPL-3.0](LICENSE). Use it, self-host it and change it freely; if you offer a modified version as a service, share your changes.

<p align="center"><img src="docs/assets/logo.png" width="56" alt=""></p>
