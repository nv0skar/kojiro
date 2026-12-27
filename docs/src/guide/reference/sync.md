# Sync between devices

kojiro kernels sync with each other directly: your Mac and the iPhone app, or two Macs. There is no server in the middle and no cloud account. Each chat is mirrored into a [Loro](https://loro.dev) CRDT document, and kernels exchange only the operations the other hasn't seen, so edits made offline on both sides merge instead of overwriting each other.

The [Turso Cloud replica](./settings.md#sync) still works, and is separate. Turso's sync is hub-and-spoke with last-push-wins conflicts; peer sync is for when you want your own devices to agree without a hub.

## Set it up

On the machine others will dial (usually the Mac that's on most):

```sh
kojiro sync serve                    # listens on 0.0.0.0:7790, prints the secret
kojiro sync serve --listen 100.64.0.2:7790   # or only on a Tailscale address
```

The address is saved in settings, so the kernel serves from then on (`kojiro sync serve --stop` stops it). A secret is generated the first time and printed; peers present it when they connect. Serving beyond loopback without a secret is refused.

On another Mac:

```sh
kojiro sync add mac ws://mac.tail1234.ts.net:7790 --token <secret>
kojiro sync now          # every peer, or `kojiro sync now mac`
kojiro sync status       # serving, peers, and how the last exchanges went
```

On the iPhone, add the same peer to the app's settings under `peers.list` (there is no settings screen for it yet): `{ "name": "mac", "url": "ws://…:7790", "token": "…" }`. The phone's kernel only dials out; it never listens.

Once peers are configured, the kernel syncs on start, about ten seconds after a change, and every `peers.every_minutes` (5 by default). `kojiro sync` without a verb syncs with every peer and then with Turso, if that's configured.

## What syncs

| Synced | Not synced |
|---|---|
| Chats: title, folder, pin, source, distill choice, deletion | The chat's working folder (a path on one machine) |
| Messages, with their branches, thoughts and tool traces | Search vectors, document pages, distilled knowledge (each kernel recomputes its own) |
| Pruned messages (as tombstones) | |
| Attachments (fetched after a merge from whichever side has them) | |

## How conflicts resolve

- **Two devices reply in the same chat while apart:** both replies are kept, as sibling branches. Messages are keyed by their id, so adding never conflicts.
- **Both rename, move or pin the same chat:** the causally later change wins (Loro's map semantics; ties are broken by peer id).
- **One device edits a message, the other prunes it:** the prune wins (a tombstone). The edit stays in the document's history.
- **One device deletes a chat while the other adds to it:** the chat is deleted (a tombstone), and the addition stays in the history.

## Safety

- The database stays each kernel's source of truth; the documents only mirror it. Local changes go into the documents before every exchange, and merged documents go back through the kernel's own writes, so search, events and the distiller see them like any other change.
- Before a kernel applies a peer's changes for the first time, it writes every chat it has to `peers/backups/<time>.json.zst`.
- A chat with a reply being written isn't touched until the reply is saved; it merges on the next sync.
- The secret is compared in constant time and never logged. Attachment names are sanitised, and files over 64 MB aren't transferred.

## Files

| Path | What |
|---|---|
| `peers/chats/<id>.loro` | Each chat's document |
| `peers/backups/` | Snapshots taken before a first merge |

## Settings

| Key | Default | Meaning |
|---|---|---|
| `peers.listen` | none | Serve other kernels on this address |
| `peers.token` / `peers.token_env` | none | The secret peers present here (or the environment variable holding it) |
| `peers.list` | `[]` | Kernels to sync with: `{ "name", "url", "token" or "token_env" }` |
| `peers.every_minutes` | `5` | How often to sync when nothing changed |

## Limits

- `ws://` is plain WebSocket: use it over Tailscale or a LAN you trust, or put a TLS proxy in front for `wss://`. Self-signed certificates aren't accepted.
- Editing a message that isn't the last one, without anything else in the chat changing, isn't noticed until the chat changes again.
- The documents keep their whole history; there's no compaction yet.
