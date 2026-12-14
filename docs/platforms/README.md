# Connecting channels

Beacon talks to each platform through **your own developer app**. You create it once (free), paste two values into `.env`, and then connect as many channels as you like with **Add Channel**. Nothing goes through a third party.

| Platform | Guide | What you need |
|---|---|---|
| <img src="../../assets/img/youtube.svg" height="14"> YouTube | [youtube.md](youtube.md) | A Google account |
| <img src="../../assets/img/facebook.png" height="14"> Facebook Pages | [facebook.md](facebook.md) | A Facebook account that manages the Page |
| <img src="../../assets/img/tiktok.png" height="14"> TikTok | [tiktok.md](tiktok.md) | A TikTok developer account |
| <img src="../../assets/img/telegram.png" height="14"> Telegram | [telegram.md](telegram.md) | A bot from @BotFather (no developer app, no redirect URI) |

The YouTube, Facebook and TikTok guides need your **redirect URI**, which is your `BEACON_BASE_URL` plus a fixed path:

```
https://beacon.example.com/oauth/youtube/callback
https://beacon.example.com/oauth/facebook/callback
https://beacon.example.com/oauth/tiktok/callback
```

It must match exactly: same scheme (`https`), same host, no trailing slash. Platforms also ask for a privacy policy and terms of service URL; Beacon serves both:

```
https://beacon.example.com/privacy
https://beacon.example.com/terms
```

After editing `.env`, restart (`docker compose up -d`). The platform then appears under **Add Channel**.

## Connecting and reconnecting

**Add Channel** → pick the platform → sign in and allow access → you're back in Beacon with the channel listed (for Facebook, every Page you manage is added; disable the ones you don't want with the ⋮ menu).

When a login is about to expire, the channel shows a "Login expires" warning a week ahead; when it has expired, a banner asks you to reconnect, and that channel's posts wait instead of failing. Reconnect by doing **Add Channel** again with the same account.

Telegram has no login: you add your bot to the channel and send a command there. See [telegram.md](telegram.md).
