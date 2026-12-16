# Push notifications (design)

Status: proposal, 2026-12-16. Nothing is built.

## Problem

An agent asks a question, or a turn ends, while the user is away from
the window: in another app, at another machine, or on the phone with
the app closed. Nothing tells them. The session waits.

## What pings

The host already folds each session to one status
(`SessionStatus` in `backend/agent-host/src/server.rs`: `InProgress`,
`InputNeeded`, `Idle`, `Error`, and the `IsRead` bit). A ping is a
transition of that status:

| Transition | Ping | Text |
|---|---|---|
| to `InputNeeded` | always | the question, or "Allow Bash: `cargo test`?" |
| `InProgress` to `Idle` | when the turn ran 30 s or longer | "Done" and the last line of the answer |
| to `Error` | always | the error |

No ping for a session that the user is looking at. The ping is
withdrawn when the status leaves the state that caused it (the user
answered from another device).

## Who sends

The host. It is the only process that is alive when every client is
closed, and it already knows the status. Clients never decide that
something is worth a ping; they only deliver.

## Where the user is

The host keeps, per connection, what the client last said about its
attention to each session: `focused` (the session is on screen and
the window is key), `open`, or nothing. A client sends it as an
action on the session channel when it changes; a closed connection
is nothing.

Delivery goes down this list and stops at the first that applies:

1. A client is `focused` on the session: no ping. The chat shows it.
2. A client is connected: the host sends it `notify/post`, and the
   client posts a notification of its OS (`UNUserNotificationCenter`
   on macOS and iOS, the notification portal on Linux, the
   Notification API on the web).
3. Nobody acknowledged within 20 s, or no client is connected: the
   host pushes to every registered device.

An acknowledgement is the session becoming `focused` anywhere, or the
status moving on. Step 3 after step 2 is what reaches a phone while
the desktop app sits behind another window.

## Devices

A device registers with each host it has paired with, over the
existing connection:

```
notify/register   { device, name, sink, address, key }
notify/unregister { device }
notify/test       { device }
```

The host keeps them in `~/.himark/agent-host/notify.json`. `sink` is
one of:

- **`apns`**: the iOS app. `address` is the device token.
- **`webpush`**: a browser. `address` is the subscription endpoint,
  `key` its `p256dh` and `auth`.
- **`webhook`**: a URL the user gives (ntfy, Slack, Telegram). The
  host POSTs the text. No app of ours is involved.

## The three sinks

**Webhook** needs nothing from us and works today's hosts into any
phone that has ntfy. It is the first thing to build.

**Web Push** goes from the host straight to the browser's push
service, signed with a VAPID key that the host mints (RFC 8292), and
encrypted for the browser (RFC 8291). No server of ours. It needs a
service worker, and a service worker needs a secure origin. The page
that a host serves over the tailnet is plain `http`, so this sink
works only for a page served from `https`: a static copy of the web
build on a domain of ours, which then dials hosts through the in-page
node as it does now. An installed web app on iOS 16.4 or later
receives these too.

**APNs** is the only way into the native iOS app when it is closed,
and Apple accepts pushes only from a holder of the team's signing
key. That key cannot ship in the host. So one small relay of ours
holds it:

```
host ── POST /push { token, ciphertext, collapse } ──▶ relay ──▶ APNs ──▶ phone
```

- The relay is stateless. The device token is the capability: who
  knows it may push to it. Rate limit per token.
- The relay never sees text. At registration the phone gives the
  host a key; the host encrypts the payload with it; a Notification
  Service Extension on the phone decrypts it. The visible fallback
  is "A session needs you".
- `collapse` is the session id, so a newer ping replaces the older
  one, and a withdrawal removes it.

This is the only piece of infrastructure in the design, and the
zero-config law of `docs/ahp/tailnet.md` holds: the user does
nothing.

## Opening and answering

A notification carries `himark://<hostId>/<session>/<chat>`. The
client that opens it dials the host (`hostId` is stable, kept in
`~/.himark/agent-host/host-id`) and fronts the chat.

Answering from the notification (Allow, Deny) is a later step. On iOS
the action launches the app in the background for about 30 s, which
is enough to bring the tailnet node up and send one answer, but not
by much. Until then a tap opens the chat.

## Order of work

1. Status transitions as pings in the host, attention from clients,
   `notify/post` and OS notifications in the desktop app. No device
   list yet. This alone fixes "I was in another window".
2. The device list and the webhook sink. This reaches the phone.
3. The relay and the APNs sink with the service extension.
4. Web Push, when the web build has an `https` home.
5. Answers from the notification.

## Open questions

- Who runs the relay, and under which domain.
- Whether 30 s and 20 s are right. Both should be theme-like
  settings of the host, not constants.
- Whether a ping for a finished turn should carry the answer's text
  on the lock screen by default.
- Quiet hours: left to the OS (Focus modes) unless that proves too
  coarse.
