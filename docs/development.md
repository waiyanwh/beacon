# Development

## Run it

You need Rust (stable, edition 2024) and `ffmpeg`/`ffprobe`.

```sh
git clone https://github.com/waiyanwh/beacon && cd beacon
BEACON_INITIAL_PASSWORD=dev-password-123 BEACON_DISABLE_WORKER=1 cargo run
```

Open http://localhost:4010. `BEACON_DISABLE_WORKER=1` keeps it from publishing anything while you work on the UI; leave it out to test real publishing. Templates and assets are embedded at build time, so restart (`cargo run`) after editing them.

## Tests

```sh
cargo test
```

`src/mock_tests.rs` starts a fake YouTube, Facebook Graph, TikTok and Telegram Bot API on a local port (`BEACON_MOCK_BASE`) and runs the real publishers against it: resumable uploads with a failure injected mid-transfer (checking that the upload resumes and the bytes match exactly), single publish after an ambiguous error, Facebook text/link/photo/story flows, background preset fallback, the "Made with AI" label, the first comment, the chunked-upload fallback when Facebook refuses an upload handle, and analytics collection.

## Layout

```
src/
├── main.rs          routes, startup, CLI (serve / set-password)
├── app.rs           shared state, template rendering, embedded assets
├── config.rs        environment variables
├── db.rs            SQLite connection + migrations (migrations/*.sql)
├── crypto.rs        token encryption (XChaCha20-Poly1305, per-row AAD)
├── auth.rs          password login, sessions, rate limits, CSRF origin check
├── tus.rs           resumable browser uploads (tus 1.0)
├── media.rs         media library, ffprobe checks, thumbnails, retention
├── posts.rs         calendar, editor, validation, scheduling
├── customers.rs     customers (channel groups by brand)
├── worker.rs        the publishing loop: claims due targets, retries with backoff,
│                    polls processing, daily backups and cleanup
├── platform/
│   ├── mod.rs       OAuth start/callback, Job/Outcome/PublishError types
│   ├── youtube.rs   resumable videos.insert, thumbnails, private-lock detection
│   ├── facebook.rs  feed/photos/videos/stories, link cards, text backgrounds
│   ├── tiktok.rs    inbox upload and Direct Post
│   └── telegram.rs  bot connect (/connect code), sendMessage/sendPhoto/sendVideo
├── analytics.rs     metrics collection (every 3 h) and the Analytics page
├── pages.rs         channels menu actions, customer windows, settings, legal pages
├── api.rs           API keys, /api/v1/media upload & import, MCP page
├── mcp.rs           MCP server (JSON-RPC over Streamable HTTP)
└── mock_tests.rs    fake platforms + end-to-end tests
templates/           minijinja templates (htmx for interactivity)
assets/              app.css, app.js, fonts, icons
skill/beacon/        SKILL.md for agents (served at /agent/skill.md)
```

## How publishing works

1. Saving a post creates one **target** per channel, with `run_at` set to the scheduled time.
2. The worker claims due targets (`BEACON_UPLOAD_CONCURRENCY` at a time) and calls the platform's `publish`. Upload progress and resumable-session URLs are saved as it goes, so a restart resumes instead of starting over.
3. The platform returns `Published`, `Processing` (the worker polls until it's live) or `InboxSent` (TikTok inbox).
4. Errors are classified: `Retry` (network, 5xx, quota: backed off 30 s → 2 min → 10 min → 30 min → 1 h → 3 h, then failed), `Fail` (needs a change by you), `Reauth` (channel needs reconnecting; its posts wait), or `Unknown` (the request may have gone through). Before retrying anything ambiguous, the publisher looks for the post on the platform, so it never posts twice.

## Contributing

- Keep it one binary with SQLite and no external services.
- Match the existing UI (see `assets/app.css`); avoid browser-default widgets.
- Add a mock test for any new platform call.
- Run `cargo test` and `cargo clippy` before opening a pull request.
