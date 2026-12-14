# Changelog

All notable changes to Beacon. Versions follow [semantic versioning](https://semver.org); Docker images are tagged with the version (`ghcr.io/waiyanwh/beacon:0.3.0`) and `latest`.

## 0.3.0 (2026-12-14)

### Added

- **Telegram.** Post text, a photo or a video to Telegram channels and groups through your own bot. Set `TELEGRAM_BOT_TOKEN`, then **Add Channel → Telegram**: add the bot to the channel as an administrator and send the `/connect` command shown there. Telegram's bot limits apply: video 50 MB (2,000 MB with a local Bot API server via `TELEGRAM_API_BASE`), photo 10 MB, 1,024 characters of text with media and 4,096 without. See [docs/platforms/telegram.md](docs/platforms/telegram.md).
- **Facebook first comment.** A "First comment" field in Facebook Settings (and `facebook.first_comment` in MCP `create_post`): the Page comments on its own post right after it goes live. Stories are skipped. A failed comment leaves the post published with a warning. Needs the `pages_manage_engagement` permission: reconnect Facebook once after updating.

### Fixed

- **Editing no longer reactivates canceled channels.** A canceled channel stays canceled unless it is explicitly selected again. Stale forms and edits that would silently drop an unavailable channel are rejected.
- **YouTube waits for processing confirmation.** Beacon saves the video ID before clearing the upload session, checks that ID after a restart, and no longer marks a rejected or failed upload as published. If a session can't be verified, Beacon asks you to check YouTube Studio instead of starting another upload automatically.
- **Post details window that couldn't be closed.** When a post failed or published while the calendar was open, the calendar's live refresh reused the chip's body as its header, and that element kept opening the post: the details window appeared inside the chip and came back on every click (Close, Delete, anything). The refresh now re-wires changed elements, and chips keep the same structure in every state.
- **Posts stuck in "Uploading" can be cancelled or deleted.** A post waiting on a channel reconnect (or on a later retry) refused both; it can now be cancelled or deleted. Posts that are actually uploading are still protected.
- **Facebook video "There was a problem with uploading your video" (6000/1363019).** When Facebook refuses the uploaded file handle, Beacon now uploads the video again with the Page's chunked upload and publishes that, instead of failing.

## 0.2.1 (2026-12-11)

### Changed

- **Customers stay until you delete them.** A customer whose channels have all left it is now kept as an empty group ("No channels yet. Drag a channel here.") instead of disappearing, so you can drag channels back in.
- **New customer** button next to the Channels heading: create the brands first, then drag channels onto them.
- **Delete customer** (bin icon on the group): its channels stay connected, without a customer; no posts are deleted.
- The calendar's Select Customer list and the editor's customer button only list customers that have channels.

## 0.2.0 (2026-12-11)

### Added

- **Customers.** Group channels by brand or client, as in Postiz ([guide](docs/customers.md)).
  - "Move / add to customer" in each channel's menu, or drag a channel onto a customer's group in the sidebar.
  - Collapsible customer groups, with rename (renaming onto an existing name merges the two).
  - "Select Customer" in the calendar toolbar focuses the calendar on one customer; the choice is remembered.
  - New posts start with the focused customer's channels, and the editor can select one customer's channels in one click.
  - MCP: `list_channels` reports each channel's customer, and `create_post` accepts `customer` instead of `channel_ids`.
- **YouTube tags as chips.** Enter or comma adds a tag, × or Backspace removes one, pasted lists are split, and a counter tracks YouTube's 500-character limit. Tags beyond the limit are dropped at upload instead of failing it.
- The editor's YouTube preview shows the custom thumbnail as the video cover; other previews show the frame Beacon grabbed. The post details window shows the custom thumbnail too.

### Fixed

- Photo thumbnails were missing with the ffmpeg in the Docker image (it reports success without writing a frame when seeking into a still image). Missing thumbnails are now rebuilt on first view, so existing photos repair themselves.
- The calendar and post details no longer flicker while a post uploads: they update in place instead of re-rendering, keep the week view's scroll position, and stop refreshing once nothing is uploading.

### Upgrading

Pull the new image and restart (`docker compose pull && docker compose up -d`). A database migration adds the customers table on start; existing data is unchanged.

## 0.1.0 (2026-12-10)

First public version: calendar (day, week, month, list), post editor with per-platform previews, resumable uploads and media library, YouTube / Facebook Pages / TikTok publishing with retries, analytics, MCP server and HTTP API.
