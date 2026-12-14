# AI agents (MCP)

Beacon has a built-in [Model Context Protocol](https://modelcontextprotocol.io) server. Connect an agent once, and it can do everything you do in the editor: get videos into the library, schedule or publish posts, approve drafts, follow progress, retry failures and read analytics. Nothing to install on the server.

- **Endpoint:** `https://beacon.example.com/mcp` (Streamable HTTP, JSON responses; protocol versions 2024-11-05 to 2025-11-25)
- **Auth:** `Authorization: Bearer <key>` with an API key from Beacon

## 1. Create a key

Open **MCP** in Beacon's left bar → name the key (e.g. "Claude Code on my laptop") → **Create key**. The key is shown once; Beacon stores only its hash. Delete a key on the same page to revoke it immediately.

Anyone with a key can post to your channels: treat it like a password.

## 2. Connect your agent

**Claude Code**

```sh
claude mcp add --transport http --scope user beacon https://beacon.example.com/mcp \
  --header "Authorization: Bearer YOUR_KEY"
```

**Clients with a JSON config** (Cursor, Windsurf, VS Code, and others that support remote HTTP servers)

```json
{
  "mcpServers": {
    "beacon": {
      "type": "http",
      "url": "https://beacon.example.com/mcp",
      "headers": { "Authorization": "Bearer YOUR_KEY" }
    }
  }
}
```

**Clients that only run local (stdio) servers** can bridge with [`mcp-remote`](https://www.npmjs.com/package/mcp-remote):

```json
{
  "mcpServers": {
    "beacon": {
      "command": "npx",
      "args": ["-y", "mcp-remote", "https://beacon.example.com/mcp", "--header", "Authorization: Bearer YOUR_KEY"]
    }
  }
}
```

The MCP page in Beacon shows these snippets with your own address filled in; click one to copy it.

## 3. Give it the skill

Tools say *what* they do; the [skill file](../skill/beacon/SKILL.md) tells the agent *how you want it done*: never publish unless asked, write drafts for content it wrote itself, convert times to your time zone, remind you to finish TikTok inbox videos, report URLs back.

- **Claude Code:** download **SKILL.md** from the MCP page (or from this repo) to `~/.claude/skills/beacon/SKILL.md`.
- **Other agents:** paste it into their system prompt or project instructions.

Edit it freely: it's the place for your own rules ("always add #shorts on YouTube", "post recipes to Green Fork Kitchen only", "my time zone is Europe/Berlin").

## Uploading files from your computer

Videos on the internet are easy: the agent calls `import_media_from_url` and Beacon downloads them itself, with no size limit.

For local files, the agent calls `get_upload_url` and runs the `curl` command it returns. That command reads the key from an environment variable, so add this to your shell profile:

```sh
export BEACON_API_KEY=YOUR_KEY
```

Behind Cloudflare a single upload request is capped at 100 MB. For bigger local files, upload over your local network, put the file somewhere reachable by URL, or use the web UI (which uploads in resumable chunks).

## Tools

| Tool | Changes things | What it does |
|---|:---:|---|
| `list_channels` | | Connected channels with ids, platform, status (ok / needs reconnect), whether they're disabled, and their customer (brand) |
| `list_media` | | Files in the media library, newest first |
| `get_media` | | One media item's state: `uploading`, `ready` or `failed` |
| `import_media_from_url` | ✓ | Download a video or image from an http(s) URL into the library |
| `get_upload_url` | | A PUT URL and a ready `curl` command for uploading a local file |
| `create_post` | ✓ | Publish now, schedule, or save as draft, for one or more channels. Same validation as the editor |
| `list_posts` | | Posts in a time range, filterable by status |
| `get_post` | | One post with each channel's state, progress, error and public URL |
| `reschedule_post` | ✓ | Move a post to a new time. Turns a draft into a scheduled post (this is how drafts get approved) |
| `delete_post` | ✓ | Delete a post from Beacon. Anything already published stays online |
| `retry_target` | ✓ | Retry or resume one failed channel of a post |
| `cancel_target` | ✓ | Stop one channel of a post from publishing |
| `mark_published` | ✓ | Mark a channel as published by hand (e.g. after finishing a TikTok inbox video) |
| `list_facebook_backgrounds` | | Background presets for short text-only Facebook posts |
| `get_analytics` | | Views, likes, comments, shares per post and follower history per channel |

Every tool carries a full JSON schema and description, so agents discover the details themselves. The interesting one is `create_post`:

```jsonc
{
  "channel_ids": [1, 3, 4],
  "when": "2026-12-24T19:00:00+01:00",   // or "now" / "draft"
  "media_id": "6f0c…",
  "title": "Why octopuses have three hearts",  // YouTube title
  "text": "Two pump blood to the gills, one to the body 🐙",
  "per_channel": [{ "channel_id": 4, "text": "3 hearts?! 🐙 #ocean #facts" }],
  "youtube": { "privacy": "public", "tags": "ocean,science" },
  "facebook": { "post_type": "post", "made_with_ai": false, "first_comment": "Link in bio 👇" },
  "tiktok": { "mode": "inbox" }
}
```

Telegram channels need no settings block: they get `text` plus the media, and ignore `title`. With a photo or video the text must fit in 1,024 characters; use `per_channel` to give Telegram a shorter one.

Instead of `channel_ids` you can give `"customer": "Green Fork"` to post to every channel of that customer that is ready (not disabled, not waiting for a reconnect).

## Example prompts

- "Upload ~/Videos/bees.mp4 and post it to YouTube and TikTok tomorrow at 9am. Title: How do bees make honey?"
- "Write a Facebook caption for the pasta photo in the library and show it to me before scheduling it for Friday lunch."
- "Did last night's posts go out? Give me the links."
- "How did my posts do this month? Which channel is growing fastest?"
- "Move everything on Saturday to Sunday, same times."

## Security notes

- Keys are 48 random hex characters (`pk_…`), stored as SHA-256 hashes, and shown once.
- `/mcp` and `/api/v1/*` accept only API keys, never the browser session, so web pages you visit can't call them.
- Keys can't create or delete other keys, change the password, or connect or disconnect channels. Those need the web UI.
