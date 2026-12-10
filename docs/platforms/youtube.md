# YouTube

You need a Google Cloud project with the YouTube Data API enabled and an OAuth client. About 10 minutes.

## 1. Create the project and enable the API

1. Open [console.cloud.google.com](https://console.cloud.google.com) and create a project (e.g. "Beacon").
2. Go to **APIs & Services → Library**, search for **YouTube Data API v3**, and click **Enable**.

## 2. Create the OAuth client

Pick **one** of these. If only you will connect channels, choose Personal.

### Option A: Personal app (recommended for one owner)

Google's Personal mode is made for exactly this: an app used only by the Google account that created it. No verification, no "unverified app" warning, and no 7-day token expiry.

1. Open [Google Auth Platform → Personal](https://console.cloud.google.com/auth/overview/personal).
2. Choose **Web application**.
3. Under **Authorized redirect URIs**, add `https://beacon.example.com/oauth/youtube/callback`.
4. Accept the terms and create. Copy the **client ID** and **client secret** (the secret is shown only once).

Good to know:

- Only the Google account that created the app can sign in with it. Connect your channels with that same account. Channels it manages (including Brand Account channels you can pick at sign-in) are available.
- The choice is permanent for that project. If you later want other people to connect, create a new project with option B.

### Option B: External app

1. Go to **Google Auth Platform → Branding**: set an app name and support email.
2. **Audience**: choose **External**, and add every Google account that will connect a channel as a **test user**.
3. **Clients → Create client → Web application**, add the redirect URI `https://beacon.example.com/oauth/youtube/callback`, and create. Copy the client ID and secret.

While the app is in **Testing**, logins expire after 7 days, so you'd reconnect weekly. Click **Publish app** on the Audience page to move it to **In production**: logins then last until revoked. Without Google's verification you'll see an "unverified app" screen at sign-in (click **Advanced → Go to Beacon**), and at most 100 accounts can ever connect, which is fine for personal use.

## 3. Add it to Beacon

```ini
YOUTUBE_CLIENT_ID=1234567890-abc.apps.googleusercontent.com
YOUTUBE_CLIENT_SECRET=GOCSPX-…
```

`docker compose up -d`, then **Add Channel → YouTube**.

## Limits

- **Uploads:** by default a project can upload about **100 videos a day**. Other calls (thumbnails, status checks, analytics) share a separate daily budget of 10,000 units, which is plenty. Both reset at midnight Pacific time. Need more? Apply through the [YouTube API audit and quota form](https://support.google.com/youtube/contact/yt_api_form).
- **Long videos and custom thumbnails** need a [verified channel](https://www.youtube.com/verify) (phone verification). Without it, uploads are limited to 15 minutes and thumbnails are rejected.
- Beacon uploads with YouTube's resumable protocol, so a 5 GB file survives network drops and restarts.

## Videos stuck on private

Google used to lock uploads from unaudited API projects to private; that rule was lifted in November 2026. If a video still ends up private when you asked for public, it's usually a channel setting or a policy check. Beacon reads the video's status after uploading and shows a warning on the post when YouTube kept it private, so you'll know.

## Troubleshooting

- **`redirect_uri_mismatch`**: the URI in the client must equal `BEACON_BASE_URL` + `/oauth/youtube/callback` exactly.
- **`client_user_mismatch`**: a Personal app was used with a different Google account than the one that created it.
- **`access_denied` / "app is being tested"**: External app in Testing, and the account isn't on the test-user list.
- **Quota exceeded**: Beacon retries automatically after a delay; the daily quota resets at midnight Pacific.
