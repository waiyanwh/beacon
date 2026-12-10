# TikTok

You need a TikTok developer app with **Login Kit** and the **Content Posting API**. About 15 minutes.

## How posting to TikTok works

TikTok has two ways for apps to post, and which one you can use depends on whether TikTok has audited your app:

| | Inbox upload (default) | Direct Post |
|---|---|---|
| What happens | The video lands in your TikTok inbox; you open the app, add sounds or edits if you like, and tap Post | Published straight to your profile |
| Needs an audited app | No | For public posts, yes. Unaudited apps can only post as **private** ("Only me"), and only to private accounts |
| Beacon setting | `TIKTOK_DIRECT_POST=false` | `TIKTOK_DIRECT_POST=true` |

TikTok's review is aimed at public products and generally turns down apps for private use, so **for most self-hosters inbox upload is the way to go**. Beacon makes it painless: the post shows "Finish in TikTok" with the caption ready to copy, and agents remind you too.

## 1. Create the app

1. Sign up at [developers.tiktok.com](https://developers.tiktok.com) and open **Manage apps → Connect an app**.
2. Fill in the app details:
   - **Icon**: 1024×1024 (you can use `docs/assets/logo.png`)
   - **Name** and **description** (shown on the sign-in screen)
   - **Terms of Service URL**: `https://beacon.example.com/terms`
   - **Privacy Policy URL**: `https://beacon.example.com/privacy`
   - **Platform**: Web, with your Beacon address as the website URL
3. Verify ownership of your domain when TikTok asks (**URL properties → Verify**): the DNS TXT record method is easiest.

## 2. Add the products and scopes

1. **Add products**: **Login Kit** and **Content Posting API**.
2. **Scopes**: make sure `user.info.basic`, `video.upload` and `video.publish` are listed. Add `user.info.stats` if you want follower counts in Analytics (then also set `TIKTOK_SCOPES=user.info.basic,user.info.stats,video.upload,video.publish` in `.env`).
3. **Login Kit → Redirect URI**: add `https://beacon.example.com/oauth/tiktok/callback`.
4. For Direct Post only: in the Content Posting API settings, turn on **Direct Post**.

## 3. Sandbox or production

- **Sandbox** (no review): open the **Sandbox** tab, create a sandbox, and add your TikTok account(s) as **target users** (up to 10 accounts you own). Use the sandbox's client key and secret. This is the quickest route for personal use.
- **Production**: submit the app for review. Expect questions about who your users are; personal-use apps are often declined.

## 4. Add it to Beacon

```ini
TIKTOK_CLIENT_KEY=aw1b2c3d4e5f6g7h
TIKTOK_CLIENT_SECRET=…
TIKTOK_DIRECT_POST=false
```

`docker compose up -d`, then **Add Channel → TikTok**.

## Limits

- **Inbox:** at most **5 videos waiting in the inbox per 24 hours** per account. Beacon checks this before scheduling and tells you if a sixth would be refused. Finish (or delete) inbox videos in the app to free up room.
- **Captions:** up to 2,200 characters. **Files:** up to 4 GB; Beacon uploads in chunks within TikTok's 5–64 MB rules.
- **Direct Post, unaudited:** private ("Only me") only, on a private account, for up to 5 users a day.

## Troubleshooting

- **"redirect_uri" error at sign-in**: the URI in Login Kit must match exactly, with `https`.
- **`unaudited_client_can_only_post_to_private_accounts`**: Direct Post with an unaudited app. Switch to inbox upload (`TIKTOK_DIRECT_POST=false`), or make the account private.
- **`scope_not_authorized`**: the scope isn't added to the app (step 2), or the sandbox user wasn't added as a target user.
- **No follower numbers in Analytics**: add `user.info.stats` (step 2) and reconnect the account.
