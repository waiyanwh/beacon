# Customers

Run several brands (or clients) from one Beacon? Put each brand's channels under a **customer**. You can then focus the calendar on one customer at a time, and new posts start with that customer's channels. Customers work the same way as in Postiz.

Customers are optional. Until you create one, Beacon looks exactly as before.

<img src="assets/customers.webp" alt="Channels grouped by customer, and the calendar focused on one customer" width="100%">

## Create a customer

Click **New customer** next to the **Channels** heading, give it a name, then drag that brand's channels onto it. You can also create one straight from a channel's menu (below).

## Put a channel under a customer

1. In the **Channels** list, open the channel's **⋮** menu and choose **Move / add to customer**.
2. Type a new name to create a customer, or click one of the existing customers below the box.
3. Click **Save**.

<img src="assets/customer-move.webp" alt="The Move / add to customer window" width="100%">

Once a customer exists you can also **drag a channel** in the sidebar onto another customer's group. Drop it on the channels without a customer to take it out of its customer. If every channel already has one, a *Drop here to remove from its customer* box appears while you drag.

Each channel belongs to at most one customer. A customer with no channels stays in the list as an empty group, ready for you to drag channels into, until you delete it.

## The sidebar

Channels without a customer come first, then one group per customer, in alphabetical order.

- Click a customer's name to collapse or expand its group. Your browser remembers which groups are collapsed.
- Hover the name and click the pencil to rename the customer. Renaming it to the name of another customer merges the two.
- Hover the name and click the bin to delete the customer. Its channels stay connected, just without a customer, and no posts are deleted.

## Focus on one customer

When at least one customer has channels, a **👤 Select Customer** button appears in the calendar toolbar, next to Day / Week / Month. Customers without channels are not listed there.

- Pick a customer to see only posts that go to at least one of its channels. The button then shows the customer's name.
- Pick **All customers** to see everything again.
- Beacon remembers your choice in this browser, across reloads.

## Posting

- **Create Post** with a customer in focus starts with that customer's channels already selected (disabled channels and channels that need reconnecting are skipped).
- In the editor, the **👤** button next to the channel avatars selects exactly one customer's channels.

## AI agents

- `list_channels` includes each channel's `customer`.
- `create_post` takes `"customer": "Green Fork"` instead of `channel_ids`, and posts to every ready channel of that customer. The name is matched without regard to case.

So you can tell your agent *"schedule this for Green Fork tomorrow at 7 pm"*. See [AI agents (MCP)](mcp.md).
