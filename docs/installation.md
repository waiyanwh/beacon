# Installation

Beacon is one container with one data folder. Anything that runs Docker works: a VPS, a home server, a Raspberry Pi 4/5 (arm64 images are published too).

**Requirements:** Docker with the Compose plugin, a domain (or subdomain) you control, and disk space for your videos. RAM and CPU needs are tiny; video files are streamed, never loaded into memory.

## With Docker Compose (recommended)

```sh
mkdir beacon && cd beacon
curl -fsSLO https://raw.githubusercontent.com/waiyanwh/beacon/main/docker-compose.yaml
curl -fsSL https://raw.githubusercontent.com/waiyanwh/beacon/main/.env.example -o .env
chmod 600 .env
```

Edit `.env`:

```ini
BEACON_BASE_URL=https://beacon.example.com     # the address you will open it at
BEACON_INITIAL_PASSWORD=a-long-password-here   # min 10 characters, first start only
```

Start it:

```sh
docker compose up -d
docker compose logs -f beacon     # "Beacon listening on 0.0.0.0:4010" means it's up
```

Beacon listens on `127.0.0.1:4010`, reachable only from the server itself. Next, [put HTTPS in front of it](reverse-proxy.md), open your domain and sign in. You can then delete `BEACON_INITIAL_PASSWORD` from `.env`.

Everything Beacon stores lives in `./data`:

```
data/
├── app.db          # SQLite database: posts, channels, encrypted tokens
├── secret.key      # encryption key for platform tokens (unless BEACON_MASTER_KEY is set)
├── media/          # uploaded videos and images
├── thumbs/         # thumbnails
├── tmp/            # uploads in progress
└── backups/        # daily database backups, last 14 kept
```

> [!IMPORTANT]
> Back up `data/secret.key` (or your `BEACON_MASTER_KEY`) together with `data/app.db`. Without the key, stored tokens can't be decrypted and every channel has to be reconnected.

## Try it locally

```sh
docker run --rm -p 4010:4010 -e BEACON_INITIAL_PASSWORD=change-me-please ghcr.io/waiyanwh/beacon
```

Open http://localhost:4010. Platform logins need an HTTPS address that the platforms accept as a redirect URI, so for connecting real channels use a real domain (a [Cloudflare Tunnel](reverse-proxy.md#cloudflare-tunnel) works even without opening ports).

## Updating

```sh
docker compose pull
docker compose up -d
```

Database migrations run automatically on start. Uploads in progress resume after the restart.

Pin a version instead of `latest` if you prefer: `image: ghcr.io/waiyanwh/beacon:0.2.0`.

## Building from source

With Docker, uncomment `build: .` in `docker-compose.yaml` (and comment out `image:`), then `docker compose up -d --build`.

Without Docker you need Rust (stable) and `ffmpeg`/`ffprobe` on the `PATH` (used for video checks and thumbnails):

```sh
git clone https://github.com/waiyanwh/beacon && cd beacon
cargo build --release
BEACON_DATA=./data BEACON_BASE_URL=https://beacon.example.com ./target/release/beacon
```

Templates and assets are embedded in the binary, so `target/release/beacon` is all you need to copy to a server. A systemd unit:

```ini
# /etc/systemd/system/beacon.service
[Unit]
Description=Beacon
After=network-online.target

[Service]
User=beacon
EnvironmentFile=/etc/beacon.env
Environment=BEACON_DATA=/var/lib/beacon
ExecStart=/usr/local/bin/beacon serve
Restart=on-failure

[Install]
WantedBy=multi-user.target
```

## Commands

| Command | What it does |
|---|---|
| `beacon` or `beacon serve` | Run the server |
| `beacon set-password` | Set or change the login password (signs out every session) |

In Docker: `docker compose exec -it beacon beacon set-password`.
