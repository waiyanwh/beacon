---
name: beacon
description: Publish, schedule and track videos, photos and text on the user's YouTube channels, Facebook Pages, TikTok accounts and Telegram channels through their self-hosted Beacon server (MCP tools named mcp__beacon__*), and read post analytics. Use whenever the user asks to post, upload, schedule, reschedule, cross-post, check whether something went out, or how posts are performing.
---

# Beacon: posting for the user

Beacon is the user's own self-hosted social media scheduler. Its MCP server (tools named `mcp__beacon__*`) does the posting. Every tool explains its own inputs; this skill covers how to use them well.

## Time

- Use the user's local time zone. If you don't know it, ask once and remember it. Turn every time they say ("tonight 7", "tomorrow morning", "Friday 8pm") into ISO 8601 with their UTC offset, e.g. `2026-12-24T19:00:00+02:00`.
- If the time is ambiguous (no AM/PM, "next week"), pick the obvious reading and say which one you used.

## Posting now vs. scheduling vs. drafts

- Posts go public on real channels and can't be taken back. Use `when: "now"` only when the user said to post now / right away.
- A time the user gave → schedule it with that time.
- Content you wrote or chose yourself (caption, title, which video) and the user hasn't seen → `when: "draft"`, show them the text, and once they approve call `reschedule_post` with the time (that turns the draft into a scheduled post).
- Never post the same thing twice. If a call errored or timed out, run `list_posts` / `get_post` first to see whether it was created.

## Getting the media in

1. `list_channels` to get channel ids. Skip channels whose status says "needs reconnect" and tell the user to reconnect them in Beacon (Add Channel). Channels can belong to a customer (a brand): when the user names a brand ("post this to Green Fork"), pass `customer` to `create_post` instead of `channel_ids`.
2. Media:
   - File on the internet → `import_media_from_url`.
   - Local file → `get_upload_url`, then run its curl command with the key from `$BEACON_API_KEY`. If Beacon sits behind a proxy with a body-size limit (Cloudflare allows 100 MB per request) and the upload fails with 413, ask the user to make the file reachable by URL instead.
   - Already in the library → `list_media`.
3. Poll `get_media` until `state` is `ready` (videos take a moment to be checked). `failed` → report the error.

## Platform rules (the server checks these too)

- **YouTube**: needs a video. Title ≤ 100 characters (required: write one if the user didn't). Description ≤ 5,000. Privacy defaults to public; use `unlisted`/`private` when asked. Thumbnail: an image ≤ 2 MB via `thumbnail_media_id`.
- **TikTok**: needs a video, caption ≤ 2,200. Unless the server has direct posting enabled, videos go to the **TikTok inbox**: the user must open the TikTok app and press post. Tell them so, with the caption ready to paste. At most 5 videos may wait in the inbox per day.
- **Facebook Pages**: video, one photo, or text only. `facebook.post_type: "story"` for stories (photo/video, no text). `facebook.url` adds a link card to text posts. `background_preset_id` (from `list_facebook_backgrounds`) only for text-only posts ≤ 130 characters with no link. `facebook.first_comment` makes the Page comment on its own post once it is live (not stories).
- **Telegram** (channels and groups): text only (≤ 4,096 characters), one photo (≤ 10 MB) or one video (≤ 50 MB unless the server says otherwise); with a photo or video the text must be ≤ 1,024 characters. No title, thumbnail or post statistics. Use `per_channel` to give Telegram a shorter text when the main one is too long.
- Different text per platform → `per_channel` (e.g. hashtags on TikTok, a longer description on YouTube).
- Write captions in the language the user writes to you in, unless they ask otherwise. Keep non-English text exactly as given.

## After creating a post

- Report: what was scheduled, where, and when (in the user's time zone).
- For "now" posts, poll `get_post` about every 30 s until each channel is `published`, `inbox_sent` or `failed` (big YouTube uploads can take minutes; tell the user you're waiting and the upload continues even if you stop). Give the public URLs.
- `failed`: read `error_or_warning`. Network/quota errors are retried by Beacon on its own (see `next_retry_at`); a "Reconnect" message needs the user. Use `retry_target` only after the cause is fixed. `unknown` means Beacon can't tell whether it went out: ask the user to check the platform, then `mark_published` or `retry_target`.
- A warning on a published post (e.g. YouTube kept it private, Facebook dropped the background) must be passed on to the user.

## Analytics

`get_analytics` (optionally `channel_id`, `days` 7/30/90) gives views, likes, comments, shares per post and follower history. Numbers refresh every 3 hours. Lead with what changed and the best and worst posts, not the raw table. TikTok numbers are missing until the TikTok app has the stats permission; say so instead of reporting zeros.
