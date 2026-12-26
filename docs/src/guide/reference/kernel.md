# The kernel

`kojiro kernel` is the only process that opens `kojiro.db`. The app, the TUI, the CLI and the MCP server are clients.

```viz
digraph Kernel {
    rankdir=LR;
    node [fontname="Helvetica", shape=box, style="rounded"];
    edge [fontname="Helvetica", fontsize=10];

    app [label="App"]; tui [label="TUI"]; cli [label="CLI"]; mcp [label="kojiro mcp"];
    kernel [label="Kernel", shape=box, style="rounded,bold"];
    db [label="kojiro.db (Turso)", shape=cylinder];
    agents [label="ACP agents\nOpenAI-compatible"];
    harness [label="Claude Code /\noctomind sessions"];
    docs [label="Knowledge folders"];

    {app tui cli mcp} -> kernel [label=" iceoryx2 "];
    kernel -> db;
    kernel -> agents [label=" turns "];
    harness -> kernel [label=" watched "];
    docs -> kernel [label=" read on demand "];
}
```

## What it does

- **Stores chats** through one ordered write queue: a read always sees every earlier write, and each save or delete is one transaction.
- **Runs turns**, so a reply finishes even after the window closes. Clients follow it live.
- **Imports harness sessions** (Claude Code, octomind) as they are written, watching their folders.
- **Embeds messages** in small batches for search by meaning.
- **Reads documents** that were asked for: text layers, or a vision model for scans and formulas.
- **Distills** quiet chats into memories.
- **Maintains itself** daily: orphaned rows, attachments no message uses, the write-ahead log.
- **Syncs** to Turso Cloud when configured.

## Background work

| Task | When |
|---|---|
| Harness sessions (Claude Code, octomind) | on file events (FSEvents, inotify), a second after a burst of writes settles; a full rescan every 5 minutes as a fallback |
| Writing a session that is still growing | visible to clients at once; written to the database after 10 quiet seconds, at most every 30 |
| Embedding messages | small batches, newest first, with pauses; slower when the embedder fails |
| Reading queued document pages | one at a time, pausing when there is nothing queued |
| Knowledge folders | on file events; a full pass every 10 minutes |
| Distiller | checks every minute for chats quiet for `quiet_minutes`, at most `per_hour` an hour |
| Sync (when configured) | pushes on every save, pulls every minute |
| Maintenance (`compact`) | an hour after start, then daily |

## Lifecycle

- **Start.** A client that finds no kernel starts one from its own binary (`kojiro kernel`, or `kojiro_gui kernel` from the app), detached, with its output appended to `kernel.log`. To have it from login instead, see [Installation](../start/installation#starting-the-kernel-at-login).
- **One per data folder.** The kernel holds `kernel.lock`; a second one (launchd and a client racing) exits cleanly.
- **Upgrades.** Clients don't check the kernel's version: after installing a new build, run `kojiro kernel stop` and the next client starts the new kernel.
- **Stop.** `kojiro kernel stop`, `S` in the TUI's Kernel view, or Settings › Kernel. Replies being generated stop with it.

## Requests

Clients send typed requests (`kojiro_commons::proto::Req` in the [API reference](/auto_api/kojiro_commons/proto/enum.Req.html)) and receive events:

| Group | Requests |
|---|---|
| Chats | `List`, `Get`, `Save`, `Delete`, `Prune`, `Search` |
| Turns | `Turn` (streams `Live` events), `Command` (an agent slash command, streams `Output`, never saved), `Cancel`, `Live` |
| Agent | `Agent`, `SetMode`, `SetConfig` |
| Harnesses | `Found`, `Import`, `Scan` |
| Knowledge | `Roots`, `AddRoot`, `Files`, `Queue`, `RemoveRoot`, `RenameRoot`, `Reread`, `Page`, `Document`, `DocPath` |
| Distiller | `Distill`, `DistillStats` |
| Kernel | `Status`, `Sync`, `Compact`, `Shutdown` |

Events: `Changed` / `Deleted` (a chat), `Live` (a turn's stream), `Output` (a command's), `Agent` (its state), `Found` (sessions waiting), `Distilled`, `Synced`.

## IPC

Clients talk to it over [iceoryx2](https://github.com/eclipse-iceoryx/iceoryx2): request–response for calls, publish–subscribe for events (a chat changed, a reply streamed, the agent's state), and event services so nothing polls while idle. Service names derive from the data folder, so a scratch `KOJIRO_DIR` never reaches the real kernel. On mobile the kernel runs in-process.

## Files

| Path | Holds |
|---|---|
| `~/.local/share/kojiro/kojiro.db` | chats, messages, vectors, the document index |
| `~/.local/share/kojiro/settings.json` | every setting |
| `~/.local/share/kojiro/files/` | attachments |
| `~/.local/share/kojiro/docs/` | page transcriptions |
| `~/.local/share/kojiro/live.json` | the replies being written (for status bars) |
| `~/.local/share/kojiro/kojiro-sync.db` | the Turso Cloud replica, when sync is on |
| `~/.local/share/kojiro/kernel.lock` | held by the running kernel |
| `~/.local/share/kojiro/kernel.log` | the output of a kernel started by a client |

`KOJIRO_DIR` points everything elsewhere.

## Commands

```sh
kojiro kernel            # run it in the foreground
kojiro kernel status     # what it is doing
kojiro kernel stop
kojiro compact           # maintenance now
```
