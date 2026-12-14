# Operations

## Backups

Beacon writes a consistent copy of its database every day to `data/backups/app-YYYY-MM-DD.db` and keeps the last 14. For a complete off-site backup, copy:

- `data/backups/` (or a fresh copy, see below),
- `data/secret.key` (or your `BEACON_MASTER_KEY`): **without it, saved tokens can't be decrypted**,
- `.env`,
- `data/media/` if you want to keep the uploaded files (media is deleted `BEACON_RETENTION_DAYS` after use anyway).

A fresh copy at any moment, safe while Beacon runs:

```sh
sqlite3 data/app.db ".backup 'beacon-$(date +%F).db'"
```

## Restore

```sh
docker compose down
cp data/backups/app-2026-12-09.db data/app.db
rm -f data/app.db-wal data/app.db-shm
docker compose up -d
```

Restore `data/secret.key` too if you're moving to a new machine.

## Moving to another server

Stop Beacon, copy the whole folder (`docker-compose.yaml`, `.env`, `data/`), start it on the new server, and point your DNS or tunnel there. If the address changes, update `BEACON_BASE_URL` and add the new redirect URIs in each platform's developer console.

## Updating

```sh
docker compose pull && docker compose up -d
```

Migrations run on start. Uploads in progress resume after a restart. Check that nothing is mid-upload if you want to avoid re-sending the chunk in flight: the calendar shows "Uploading…".

## Logs

```sh
docker compose logs -f beacon
```

More detail: `RUST_LOG=beacon=debug` in `.env`. Open a post (eye icon) to see each channel's state, last error and public link.

## Health check

`GET /healthz` returns `ok` without signing in. The Docker image uses it as its `HEALTHCHECK`.

## Token expiry and reconnecting

Platform logins don't last forever (Facebook user tokens about 60 days; TikTok refresh tokens about a year; Google tokens until revoked, or 7 days while your Google app is in *Testing*). Beacon refreshes what it can, warns in the channel list a week before a login expires, and shows a banner when a channel needs reconnecting. Posts for that channel wait instead of failing. To reconnect, click **Add Channel** and pick the same account.

## Troubleshooting

**"No password yet" on the sign-in page.** Set `BEACON_INITIAL_PASSWORD` in `.env` and `docker compose up -d`, or run `docker compose exec -it beacon beacon set-password`.

**Sign-in works but you're immediately signed out, or forms fail with "Forbidden".** `BEACON_BASE_URL` doesn't match the address in your browser, or the proxy doesn't pass the `Host` header. With an `https://` base URL, cookies are `Secure` and are dropped over plain `http://`.

**"redirect_uri mismatch" / "URL blocked" when connecting a channel.** The redirect URI in the platform console must be exactly `BEACON_BASE_URL` + `/oauth/<platform>/callback`, with the same scheme and host, and no trailing slash.

**A platform is missing under Add Channel.** Its client id/secret variables are empty, or the container wasn't restarted after editing `.env`.

**Uploads fail at about 100 MB.** A proxy is limiting request size. Lower `BEACON_MAX_PATCH_MB`, or raise the proxy's limit ([reverse-proxy.md](reverse-proxy.md)).

**YouTube videos stay private.** Beacon checks each video's status after uploading and warns on the post when YouTube kept it private. See [platforms/youtube.md](platforms/youtube.md#videos-stuck-on-private).

**TikTok says "Finish in TikTok".** That's inbox mode working as intended: open TikTok on your phone, tap the notification, and post. Then click **Mark published** in Beacon (or leave it, it's informational).

**A Telegram channel asks to be reconnected.** The bot was removed from the channel or lost **Post Messages**. Give it back its rights, then **⋮ → Reconnect channel → Check again**. See [platforms/telegram.md](platforms/telegram.md).

**A channel shows "Check manually".** Beacon sent the request but never got an answer, and couldn't find the post on the platform afterwards. Look at the channel: if the post is there, click **Mark published**; if not, click **Retry**. Beacon never retries these on its own, so nothing is posted twice.

**Permission denied on `./data`.** The container fixes ownership on start; if you run the binary yourself, make sure its user can write to `BEACON_DATA`.
