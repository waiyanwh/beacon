# Reverse proxy & HTTPS

Beacon speaks plain HTTP on `127.0.0.1:4010`. Put something in front of it that terminates HTTPS: platforms only accept HTTPS redirect URIs, and session cookies are `Secure` when `BEACON_BASE_URL` starts with `https://`.

Whatever you use, make sure that:

- the proxy **passes the original `Host` header** (Beacon compares it with the browser's `Origin` to block cross-site requests),
- request bodies of up to ~100 MB are allowed (uploads are sent in chunks of `BEACON_MAX_PATCH_MB`, 95 MB by default),
- requests aren't buffered or timed out too early (a chunk on a slow uplink can take minutes),
- `BEACON_BASE_URL` is exactly the address in the browser bar.

## Caddy

The simplest option: Caddy gets and renews certificates by itself.

```caddy
beacon.example.com {
	reverse_proxy 127.0.0.1:4010
}
```

Caddy passes `Host` through and doesn't limit body size by default.

Running Caddy in Docker too? Put both on the same network and use `reverse_proxy beacon:4010`, or keep Caddy on the host.

## nginx

```nginx
server {
    listen 443 ssl http2;
    server_name beacon.example.com;

    ssl_certificate     /etc/letsencrypt/live/beacon.example.com/fullchain.pem;
    ssl_certificate_key /etc/letsencrypt/live/beacon.example.com/privkey.pem;

    client_max_body_size 0;          # uploads are chunked; don't cap them
    proxy_request_buffering off;     # stream chunks straight through
    proxy_read_timeout 600s;
    proxy_send_timeout 600s;

    location / {
        proxy_pass http://127.0.0.1:4010;
        proxy_set_header Host $host;
        proxy_set_header X-Forwarded-For $remote_addr;
        proxy_set_header X-Forwarded-Proto $scheme;
    }
}
```

## Cloudflare Tunnel

No open ports and no certificates to manage: good for a home server.

```sh
cloudflared tunnel login
cloudflared tunnel create beacon
cloudflared tunnel route dns beacon beacon.example.com
```

`~/.cloudflared/config.yml`:

```yaml
tunnel: beacon
credentials-file: /home/you/.cloudflared/<tunnel-id>.json
ingress:
  - hostname: beacon.example.com
    service: http://localhost:4010
  - service: http_status:404
```

Then `cloudflared tunnel run beacon` (or install it as a service with `cloudflared service install`).

> [!NOTE]
> Cloudflare rejects request bodies over 100 MB. Browser uploads are already chunked below that (`BEACON_MAX_PATCH_MB=95`), so videos of any size work. The only thing affected is a single-request upload through the [HTTP API](api.md) or by an agent: for files over 100 MB, use `import_media_from_url`, or upload over your local network.

## Running behind a sub-path

Not supported: give Beacon its own (sub)domain.
