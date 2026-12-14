# Telegram

Beacon posts to Telegram **channels and groups** through a bot that you create. There is no developer app and no review. About 5 minutes.

Every Beacon installation uses **its own bot**: whoever runs Beacon creates one with @BotFather and puts its token in `.env`. One bot can post to as many channels and groups as you like.

Use a bot that only this Beacon uses: Beacon reads the bot's incoming messages to connect a channel, and another program reading them at the same time would get in the way. That includes a second Beacon, so give your test setup and your real server **different bots** (for example `my_beacon_test_bot` and `YourBrandBot`).

## What you can post

| | Limit |
|---|---|
| Text | Up to 4,096 characters |
| Photo | One photo up to 10 MB, with up to 1,024 characters of text |
| Video | One video up to **50 MB**, with up to 1,024 characters of text. MP4 plays in the chat; other formats may arrive as a file |

The 50 MB limit is Telegram's limit for bots. To send videos up to 2,000 MB, run Telegram's [local Bot API server](https://core.telegram.org/bots/api#using-a-local-bot-api-server) and set `TELEGRAM_API_BASE` to its address.

## Writing a post

A Telegram post is **text plus at most one photo or video**. There is no title: leave the Title box empty when you only post to Telegram (YouTube and Facebook use it; Telegram ignores it, and the custom thumbnail too). If you want a heading, make it the first line of the text.

- With a photo or video the text becomes its caption, so it must fit in 1,024 characters. The character counter switches to `/ 1024` as soon as media is attached. For a longer text on other platforms, give the Telegram channel its own shorter text in its tab.
- Text is sent as plain text. Telegram turns links, @mentions and #hashtags into links itself, and shows a preview of the first link in a text-only post. Bold and italics are not applied.
- One file per post: albums of several photos aren't supported.

## 1. Create the bot

1. In Telegram, open a chat with [@BotFather](https://t.me/BotFather) (the one with the blue check mark).
2. Send `/newbot`.
3. Type a display name, for example `My Beacon`.
4. Type a username that ends in `bot`, for example `my_beacon_bot`.
5. BotFather answers with a **token** that looks like `1234567890:AAH…`. Treat it like a password: anyone who has it can post as the bot.

## 2. Add the token to Beacon

Edit `.env`:

```bash
TELEGRAM_BOT_TOKEN=1234567890:AAH...
```

Restart (`docker compose up -d`). **Telegram** now appears under **Add Channel**, and **Settings → Platforms** shows it as configured.

## 3. Add the bot to your channel or group

**Channel:** open the channel → channel name at the top → **Administrators** → **Add Admin** → search for your bot's username → leave **Post Messages** turned on → save. A bot can only be in a channel as an administrator.

**Group:** open the group → **Add members** → add the bot, then make it an administrator (so that it is sure to receive the connect command).

Private channels and groups work the same way; they don't need a public username.

## 4. Connect it

1. In Beacon: **Add Channel → Telegram**. The window shows your bot and a command such as `/connect 4f9a12bc`.
2. Send exactly that command as a message **in the channel or group** (not in a private chat with the bot).
3. Within a few seconds the window closes and the channel appears in the list. You can delete the command message from the channel.

Repeat steps 3 and 4 for each channel or group.

### Connecting a customer's channel

Your customers don't need a bot of their own: they add **your** bot to their channel as an administrator with **Post Messages**. The `/connect` command must then be sent in their channel **while your Add Telegram window is open**, because Beacon only watches for it while that window is open. Either do it together (you read out the command, they send it), or have them make you an administrator of the channel so you can send it yourself.

## Good to know

- **Test with a private channel first.** Create a channel that only you are in, connect it, and post there before connecting a real one.
- **Who the post is from.** In a channel, posts appear as the channel; the bot's name doesn't show. In a group, messages appear from the bot, so give a production bot a proper name and picture (`/setname` and `/setuserpic` in @BotFather).
- **Links to posts.** A published post links to `t.me/<channel>/<number>`. For private channels the link only opens for members.
- **Analytics.** Telegram lets a bot read the member count, but not views or reactions, so posts show no numbers.
- **"Check manually".** Telegram has no way to ask whether a message arrived. If the connection drops while a post is being sent, Beacon does not send it again by itself: look at the channel, then click **Mark published** or **Retry**.
- **Reconnect needed.** If the bot is removed from the channel or loses **Post Messages**, the channel asks to be reconnected and its posts wait. Give the bot its rights back, then **⋮ → Reconnect channel → Check again**.
- **Changing the bot.** If you replace `TELEGRAM_BOT_TOKEN` with a different bot, add the new bot to each channel as an administrator and reconnect it.
- **Revoking the token.** `/revoke` in @BotFather issues a new token; update `.env` and restart.
