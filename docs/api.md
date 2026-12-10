# HTTP API

Besides the [MCP server](mcp.md), Beacon has a small HTTP API for getting media into the library from scripts. Authenticate with an API key from the **MCP** page:

```
Authorization: Bearer pk_…
```

Scheduling and everything else goes through MCP (`POST /mcp`), which any HTTP client can call too: it's JSON-RPC 2.0.

## Upload a file

`PUT /api/v1/media?filename=<name>` with the raw file as the body.

```sh
curl -sS -X PUT -H "Authorization: Bearer $BEACON_API_KEY" \
  -T bees.mp4 "https://beacon.example.com/api/v1/media?filename=bees.mp4"
```

Returns `201 Created` with the media item (see [Check a media item](#check-a-media-item)). It is usually `ready` right away; duration and size details fill in a moment later. Single requests are limited by your proxy (100 MB through Cloudflare). For larger files use the import endpoint or the web UI.

## Import from a URL

`POST /api/v1/media/import`: Beacon downloads the file itself, with no size limit.

```sh
curl -sS -X POST -H "Authorization: Bearer $BEACON_API_KEY" -H "Content-Type: application/json" \
  -d '{"url": "https://example.com/video.mp4", "filename": "video.mp4"}' \
  https://beacon.example.com/api/v1/media/import
```

```json
{ "media_id": "9a7b…", "state": "uploading" }
```

`filename` is optional.

## Check a media item

`GET /api/v1/media/{id}`

```json
{
  "media_id": "9a7b…",
  "filename": "video.mp4",
  "kind": "video",
  "state": "ready",
  "size_bytes": 48211045,
  "duration_seconds": 41.2,
  "width": 1080,
  "height": 1920,
  "error": null
}
```

`state` is `uploading`, `ready` or `failed` (see `error`).

## Calling MCP tools with curl

```sh
curl -sS https://beacon.example.com/mcp \
  -H "Authorization: Bearer $BEACON_API_KEY" -H "Content-Type: application/json" \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"list_channels","arguments":{}}}'
```

See [mcp.md](mcp.md#tools) for the tool list.

## Errors

Errors come back as JSON `{"error": "…"}` with an HTTP status: `401` (missing or wrong key), `400` (bad input or not enough free disk, with a message saying what to fix), `404` (unknown id).
