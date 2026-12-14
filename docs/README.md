# Beacon documentation

**Getting started**

1. [Installation](installation.md): run Beacon with Docker (or build it from source).
2. [Reverse proxy & HTTPS](reverse-proxy.md): put it on your domain with Caddy, nginx or a Cloudflare Tunnel.
3. [Connecting channels](platforms/README.md): create the developer apps for [YouTube](platforms/youtube.md), [Facebook Pages](platforms/facebook.md) and [TikTok](platforms/tiktok.md), or the bot for [Telegram](platforms/telegram.md).

**Using Beacon**

- [Customers](customers.md): group channels by brand and focus on one at a time.
- [AI agents (MCP)](mcp.md): let Claude Code or any MCP client post for you.
- [HTTP API](api.md): upload and import media from scripts.

**Running it**

- [Configuration](configuration.md): every `.env` setting.
- [Operations](operations.md): backups, restore, updates, logs, troubleshooting.
- [Development](development.md): building, tests, how the code is laid out.

## Concepts in one minute

- **Channel**: a connected YouTube channel, Facebook Page, TikTok account, or Telegram channel or group. You can connect as many as you like, including several of each.
- **Customer**: an optional group of channels, usually one brand or client. A channel belongs to at most one customer.
- **Post**: one piece of content (a video, a photo, or text) with a time, sent to one or more channels. Each channel gets its own text if you want.
- **Target**: one channel of a post. Targets are published independently: if YouTube fails and Facebook succeeds, only YouTube is retried.
- **States** a target goes through: `draft` → `scheduled` → `uploading` → `publishing` → `processing` → `published`. TikTok inbox uploads end in `inbox_sent` (finish them in the TikTok app). Errors end in `failed` (fix and retry) or `unknown` (Beacon couldn't tell whether it went out: check the platform, then mark it published or retry).
- **Media library**: every upload or import lands here first and is checked (type, size, duration) before it can be posted.
