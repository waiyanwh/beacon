# Facebook Pages

You need a Meta app with the Pages permissions. About 10 minutes. Beacon posts to **Pages** (not personal profiles, which Meta doesn't allow).

## 1. Create the app

1. Open [developers.facebook.com/apps](https://developers.facebook.com/apps) → **Create app**.
2. Enter a name (e.g. "Beacon") and your contact email.
3. Use case: **Manage everything on your Page**.
4. Business portfolio: you can choose **I don't want to connect a business portfolio yet**.
5. Finish creating the app.

## 2. Add the permissions

Open **Use cases → Manage everything on your Page → Customize**. `pages_show_list`, `business_management` and `public_profile` are already included. Click **Add** next to:

- `pages_manage_posts`: publish posts, photos, videos and stories
- `pages_manage_engagement`: add the first comment as the Page
- `pages_read_engagement`: read reactions, comments and shares
- `read_insights`: video views and follower counts for Analytics

## 3. Set the redirect URI

Go to **Facebook Login for Business → Settings**. Under **Valid OAuth Redirect URIs**, add:

```
https://beacon.example.com/oauth/facebook/callback
```

Click **Check URI** to confirm, then **Save**. Keep **Enforce HTTPS** and **Strict mode** on.

## 4. Fill in the app details

**App settings → Basic**:

- **App icon**: 1024×1024 (use `docs/assets/logo.png` from this repo if you like)
- **Privacy policy URL**: `https://beacon.example.com/privacy`
- **User data deletion**: choose "Data deletion instructions URL" and enter `https://beacon.example.com/privacy` (it explains how to disconnect and revoke access)
- **Category**: e.g. Business and pages

Copy the **App ID** and **App secret** from this page.

## 5. Add it to Beacon

```ini
FACEBOOK_APP_ID=1234567890123456
FACEBOOK_APP_SECRET=0123456789abcdef0123456789abcdef
```

`docker compose up -d`, then **Add Channel → Facebook**, sign in, and select your Pages. Every Page you allow is added as a channel.

## 6. Publish the app (important)

While the app is in **Development** mode, everything it posts is visible **only to people with a role on the app**. Your followers won't see it. So once connecting works:

1. Open **Publish** in the left menu, fix anything it lists, and publish the app (switch it to **Live**).
2. Schedule a test post a few minutes out and check that it appears on your Page while you're logged out.

You (the app admin) can use these permissions without App Review as long as only people with a role on the app use it. If, after publishing, connecting or posting fails with a permissions error, submit the permissions above for **App Review** (this also requires Business Verification). Add anyone else who should connect their Pages under **App roles** rather than reviewing the app for the public.

## What you can post

| | |
|---|---|
| **Video** | Any length Facebook accepts, uploaded with the resumable API. Optional video title. If Facebook refuses the uploaded file (error 6000/1363019), Beacon uploads it again in chunks to the Page and publishes that. |
| **Photo** | One image with a caption. |
| **Text** | With a link card (`url`), or a coloured background for short text (≤ 130 characters, no link). |
| **Story** | A photo or video (stories have no text). |
| **Made with AI** | Sets Meta's AI label on the post. |
| **First comment** | A comment the Page adds right after a video, photo or text post goes live (not stories). If it fails, the post stays published and shows a warning. |

## Tokens

Facebook logins last about 60 days. Beacon warns in the channel list a week before; reconnect with **Add Channel → Facebook**. Page tokens obtained from the login don't expire separately.

## Troubleshooting

- **"URL blocked" / "Can't load URL"**: the redirect URI isn't in Valid OAuth Redirect URIs exactly, or the domain isn't in **App domains** (App settings → Basic).
- **Your Page isn't listed after connecting**: during sign-in, choose **Edit access** and tick the Page. Your account needs permission to create content on it.
- **Posts succeed but nobody sees them**: the app is still in Development mode (step 6).
- **"Posted, but the first comment was not added"**: the login is missing `pages_manage_engagement`. Add it to the app (step 2), then reconnect with **Add Channel → Facebook**.
- **The background was dropped**: Facebook retires background presets over time; Beacon then posts the text plainly and shows a warning.
