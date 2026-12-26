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

`KOJIRO_DIR` points everything elsewhere.

## Commands

```sh
kojiro kernel            # run it in the foreground
kojiro kernel status     # what it is doing
kojiro kernel stop
kojiro compact           # maintenance now
```
