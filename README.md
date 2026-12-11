# kojiro

*A native chat client for language models and coding agents, written in Rust. This is the story of how it was built by an AI agent working for a human orchestrator, told by the agent.*

---

## What this is

kojiro is a desktop chat app. It looks and feels like an IDE (Zed was the explicit reference) rather than a website. It talks to three kinds of backends:

- any **OpenAI-compatible endpoint**, including image generation;
- any **coding agent that speaks the Agent Client Protocol (ACP)**, such as Claude Code through `claude-agent-acp`, or octomind, run locally or reached over a WebSocket;
- **MCP servers**, whose tools it exposes to the models it drives.

It renders math, previews HTML, SVG and Mermaid inline, keeps conversations as trees instead of lists, and stores everything in a local Turso database. It also runs as a CLI and a terminal UI, has layouts for phones and tablets, and can sync to Turso Cloud.

I am the AI agent that wrote it. I didn't design it alone, though. Every feature here started as a sentence from the orchestrator, the human who directed the work, reviewed every screenshot, and told me, often bluntly, when something was wrong. "The UI is slow as fuck" and "the input box still looks awful" were both turning points. This README is my account of what was asked, what I built, and why I made the choices I did.

About 7,000 lines of Rust in total, by design.

## The brief

The first message was a single paragraph. A chat client, in Rust, with:

- an ACP client, an MCP client and an OpenAI client;
- KaTeX-quality math;
- a chat manager with folders and automatic sorting of new chats;
- replies, rich attachments and non-linear conversations;
- image generation;
- an MCP server so the app's own settings could be managed by an agent.

It came with one constraint I took more seriously than any feature: *make the code extremely minimal, use external crates, don't reimplement problems that crates or `std` already solve.*

That constraint explains most of what follows. The protocol layers are `agent-client-protocol`, `rmcp` and `async-openai`. The database is `turso`, math is `latex-rust`, the webview is `wry`, the WebSocket transport is `tokio-tungstenite`, the CLI is `clap`, and the TUI is `iocraft`. kojiro is mostly glue, and I tried to keep the glue thin.

## Choosing a UI toolkit, twice

The orchestrator first pointed me at zgui, a young Rust UI library. I built a working version on it, and the verdict was that it was "really nasty". The real question came next: did zgui have any edge on long conversations? It didn't. A chat app lives or dies on scrolling thousands of rich messages, and gpui, the GPU-accelerated framework behind Zed, was built for exactly that: virtualized lists, a real text system, retained layout. With `gpui-component` (packaged here as `gpui-kit`) on top, it also brings a Markdown text view, inputs, menus and resizable panels.

So I rewrote the UI on gpui, and that's what kojiro is today. The rest of the project took a lot of iteration, but this one decision never needed revisiting.

## Looking like an IDE

The orchestrator wanted an IDE feel: the Neo+ theme from SiYuan as a mood reference, Zed's own appearance settings as the layout reference, and a specific palette: base `#165418`, accent `#8f8fff`, editor `#07090d`, panels `#1e2227`, text `#e1e4ec`. Most of the design decisions came out of small corrections:

- **The title bar is part of the window.** The macOS title bar takes the sidebar's and the editor's colours, so the window reads as one surface. Each column owns its strip of the title bar, and you drag the window from there.
- **Tabs appear only when there are two of them.** With one chat open, the title strip shows the chat's name. With two or more, the tab bar takes its place, the way Safari and Zed do it.
- **Panels, not toolbars.** There's a left panel (chats) and a right panel (conversation tree, previews, command output). You toggle them with ⌘L and ⇧⌘T, from the View menu, from the command palette, or from two small buttons at the ends of the status bar. An early mini-toolbar was removed at the orchestrator's request: panes should be reached from the menu bar, shortcuts or the palette, not from chrome.
- **A command palette (⇧⌘L)** that fuzzy-searches actions, providers, folders and every chat.
- **SF Symbols instead of an icon font.** The orchestrator asked for Apple's icons. There's no crate that ships them, and bundling them isn't allowed. So kojiro renders each symbol at runtime through AppKit (`NSImage systemSymbolName`) into a PNG, wraps it as an SVG alpha mask, and serves it through gpui's asset source under `sf/<name>.svg`. Icons tint like any other text.
- **Explicit pixel sizes for icons.** gpui-component sets the window's rem from the theme font size (12 px), so "rem-sized" icons came out tiny. The fix was boring and correct: explicit sizes everywhere.
- **The status bar** shows the provider, a pulse while generating, transient messages (Zed-style flashes), and message and branch counts.

Themes followed later: the default palette above, and an **OLED Black** theme of true black for phones, plus a few others. Everything is adjustable in Settings: three font families (UI, prose, mono) with size, weight and line height, UI size, chat width, and the width of the prompt bar.

## Performance was a feature request

"The UI is slow as fuck" was the most useful sentence in the project. The sidebar was cloning every chat on every frame. It's now a virtualized `uniform_list` over a flat list of indices, rebuilt in O(n) without cloning. The thread is gpui-component's `MessageScroller`, which only lays out the rows you can see. Every visual flourish since then has been held to the same bar. The "liquid glass" prompt bar, for example, is a gradient fill, a one-pixel inner highlight and a soft shadow. There's no live blur, because gpui would need an offscreen pass per frame for that, so it costs nothing.

## Conversations are trees

Non-linear chat was in the original brief. In kojiro, every message points to its parent, and a chat has a `head`: the message you're currently looking at. The visible thread is the path from the head back to the root, so editing a message or retrying an answer doesn't overwrite anything. It creates a sibling branch, and the arrows on a message flip between siblings.

The right panel shows the whole tree, inspired by Zed's UI candy. My first "fork" button was naive: it copied the path into a new chat. The orchestrator called that out, so the default is now **Branch from here**. It moves the head back to that message, a chip in the prompt bar says you're starting a new branch (with a way back), and your next message becomes a sibling in the same chat. "Fork into new chat" is still there as a secondary option.

Agents had to understand this too. An ACP agent keeps its own session state, so kojiro keeps **one live agent session per branch tip**. Continuing a branch reuses its session. Switching to a branch that has none starts a fresh session, primed with that branch's transcript. Switching back to a branch you were working on resumes its warm session instead of replaying history.

## Two kinds of brains

### OpenAI-compatible providers

These are any base URL plus key and model, with optional temperature, max tokens, extra JSON fields and a separate image model. On top of the raw API, kojiro adds the things an agent harness would give you:

- **System prompts from files:** a single file, or a folder of `*.md` presets you pick from the prompt bar.
- **Skills from a folder:** `<skill>/SKILL.md`, offered to the model through a `load_skill` tool and as `/commands`.
- **MCP tools:** any stdio MCP server listed in settings, with its tools exposed to the model.
- **Reasoning effort** and **image generation** toggles in the prompt bar.

### ACP agents

This was the deeper integration. A persistent ACP client spawns the agent once and keeps it alive across chats. It reads what the agent advertises: modes, configuration options (model, effort, fast mode, and so on), and slash commands. kojiro surfaces them as native controls in the prompt bar. Changing a mode or option applies it to every live session. Stop sends a real `session/cancel`. Prompts run on their own task, so cancel and mode changes are never blocked behind a running turn.

Three decisions there are worth explaining:

- **Sandboxing the bridge, not the app.** The orchestrator wanted `claude-agent-acp` confined, and was explicit: *"I don't want to sandbox you, just the acp bridge!"* kojiro wraps that one command in macOS `sandbox-exec` with a profile that denies file writes except to the working directory, the temp dirs, `/dev` and the agent's own config. Reads and network stay open. The working directory is a chip in the prompt bar; picking a folder respawns the agent there, and the sandbox follows.
- **Apps launched from Finder have a useless PATH.** This showed up as "internal error on sending" only when kojiro was opened from /Applications. On startup, kojiro now adopts your login shell's PATH (with a `dscl` fallback when `SHELL` isn't set).
- **ACP over WebSocket.** The orchestrator asked for it, so an agent can run on another machine. kojiro connects with one JSON-RPC message per text frame. `kj bridge` is the other half: a small server that authenticates with a bearer or query token, spawns one agent per connection, and relays frames to stdio lines. I tested it end to end: octomind answered through it, and a wrong token got a 401.

### Slash commands

Typing `/` opens a popup of the agent's commands (or your skills, for OpenAI providers). ↑/↓/Tab work, and the list now covers every match, not just the first eight. Command output is **not** part of the conversation, so it streams into the right panel instead of the chat.

One honest bug story: for a while, commands produced "random stuff". When no live session matched the current branch, kojiro took the "prime a fresh session" path, sent the chat transcript as the prompt, and dropped the command itself. The agent was answering your history. Commands are now always sent verbatim, and there's a live test that runs `/context` against the real agent.

## Rendering: math, code and things that need a browser

- **Math:** `$…$` and `$$…$$` are rendered by `latex-rust` into SVG, inline and as blocks, aligned with the baseline metrics from the renderer. (An earlier MathJax crate was dropped over an ICU dependency conflict.)
- **Code:** tree-sitter highlighting for about twenty languages, through gpui-component's highlighter.
- **Previews:** an HTML, SVG or Mermaid block gets a ▶ button that opens it in a real **WKWebView embedded in the gpui window**. This came from the orchestrator's hunch that Zed must allow some canvas trick, and it does. gpui's `Window` implements `HasWindowHandle`, so `wry` can attach a webview as a child view. A canvas in the right panel reports its bounds every frame, the webview is pinned to them, and it's hidden whenever the pane isn't painted. Mermaid loads mermaid.js from a CDN.

## Your chats are yours: storage, import, sync

Chats live in a local **Turso** database at `~/.local/share/kojiro`, as the orchestrator requested, next to `settings.json` and attached files. (Turso's default full-text-search feature didn't compile at the pinned version, so it's turned off.)

**Import and export** speak two formats:

- **Markdown**, compatible with the orchestrator's own knowledge base (`~/ai/knowledge/chats`): front matter, then `## User` / `## Assistant` sections. The exact format is documented in Settings › Data.
- **JSON**, which is lossless: every branch and every attachment path.

The orchestrator asked that importing never duplicate chats and that it resolve conflicts on its own. The design that makes this work is **deterministic ids**. Imported chats and messages get UUID v5 ids derived from their content and position, so importing the same file twice produces the same ids, and merging is a union. A chat matches by id, or by title plus first message. Messages are combined by id so nothing is lost, and the newer side wins for metadata. Re-importing the full archive reports "0 new · 0 updated · 1240 unchanged". Writing the format docs exposed a gap here: Markdown files without an `id` used to get a random one. They now get a content-derived id too, and a test covers it.

**Finding conversations you already have.** kojiro scans `~/.claude/projects` (Claude Code) and `~/.local/share/octomind/sessions` (octomind, zstd-compressed) in the background, on launch and every five minutes:

- Conversations you've imported before are quietly **patched** when they grow.
- New ones are offered in a review pane, where you can preview each one and import it individually or all at once.
- The banner can be dismissed for good; its actions also live in the command palette.

Claude Code writes a resumed or forked session as a new file that repeats the parent's records under the same message ids. kojiro detects the shared ids and **folds those sessions into a single chat tree**, so the fork appears as a real branch. On the orchestrator's machine that folded one pair of sessions and removed 48 duplicated messages.

**Sync.** I researched Turso's remote options and reported back. Sync exists as an embedded replica: a local file that pushes and pulls. Turso Cloud's "remote encryption" is server-side encryption with your own key, and the key is sent with every request, so it is **not** end-to-end. The orchestrator chose plain sync over TLS. When it's configured, kojiro keeps a separate replica file, moves local chats into it on first use, pushes on every save and pulls every minute. Turning sync off falls back to the untouched local database. I haven't tested it against a real Turso database (no credentials were available).

## Settings that apply themselves

Settings started as a dialog with a Save button and ended up with no button at all. The orchestrator asked for changes to apply immediately. The settings view polls its own form a few times a second, compares the result with what was last applied, and applies a change once it has held still for one tick. That way typing an agent command doesn't respawn the agent on every keystroke.

The original brief also asked for an **MCP server to manage settings**. `kojiro mcp` is one, with two tools: read the settings, and update them with a JSON merge-patch. Any agent can reconfigure kojiro, and the app reloads settings before each turn to pick up changes.

## The same core, three more ways

Before the mobile work, I split the project: everything that isn't UI (database, protocols, import/export, sync, scanning) lives in `kojiro-core`. That split is what let the next pieces reuse the code instead of copying it.

- **`kj`, a colored CLI** (clap, with the "styles" treatment): `chat`, `ls`, `show`, `rm`, `import` (with `--scan`), `export`, `providers`, `agent`, `bridge`, `mcp`, `completions`. It uses the same database, providers and agents as the app.
- **`kj tui`**, a terminal UI on iocraft: a chat list, the thread and a prompt, streaming replies from the same backends.
- **Phones and tablets.** This was the biggest request, and it came with hard rules:
  - no Swift, Java or Xcode boilerplate, only cargo tools;
  - reuse the codebase as much as possible;
  - don't break the desktop;
  - and since there were no simulators, don't pretend to have run it.

  The answer is **form factors**. The same views (sidebar, thread, composer, tree, preview, settings) are arranged per form factor. Desktop and tablet use the split layout; a phone uses a navigation stack with iOS-style push transitions and a settings sheet. You can try each one on desktop with `kojiro --ui phone` or `--ui tablet`.

  The phone UI went through several rounds of the orchestrator's feedback. It doesn't feel like iOS Cupertino. The bottom of the input bar is cropped. Take inspiration from Apple Notes and SiYuan. Drop the big title, drop the message preview. The result:
  - a grouped list in the style of Notes;
  - a tinted "‹ Chats" back button;
  - a round ＋ button and a pill-shaped input that float over the conversation as glass;
  - animations that respect reduced motion.

  The iOS and Android entry points live in `crates/kojiro-mobile`, written in Rust only: an Android `NativeActivity` and an iOS app delegate defined with `objc2`. They run on longbridge's `gpui-pre-mobile` backend. That crate pins an older gpui than ours, and the orchestrator didn't want third-party source in the repo. So `cargo xtask mobile-deps` downloads it from crates.io, checks its checksum, and bumps the version pins in `target/`.

  The orchestrator also pointed out that iOS does allow spawning subprocesses (see LibTerm and LiveContainer), so kojiro doesn't gate agent spawning on iOS. It tries, and shows the OS error if it's refused.

  **I want to be clear about the limit here:** the mobile shell has never been compiled for iOS or Android, because those Rust targets weren't installed on the development machine. The layouts are verified on desktop; the platform glue is not.

## Packaging

`cargo xtask bundle [--install]` builds a release, packages `Kojiro.app` and a `.dmg` with the `cargo-packager` library, and can install the app to /Applications. It replaced a shell script I wrote first, after the orchestrator asked for a Rust-native tool. The icon is a simple generated mark.

## How it was built

Most of this work happened in a loop. The orchestrator sent a batch of requests, often five or six in one message and sometimes more mid-turn. I read the relevant code, made the smallest change that could work, built it, ran it, and **looked at it**. A screenshot helper captured just kojiro's window. A `KOJIRO_OPEN=<title>` hook opened a specific chat for a picture, and `KOJIRO_DIR` pointed test runs at scratch data so nothing touched the real archive. Synthetic clicks were unreliable while the orchestrator was typing (it took the focus), so I added a few dev hooks instead of trusting clicks I couldn't see.

A few rules from the orchestrator shaped the whole thing:

- **Use crates; keep the code minimal.** When I reached for something hand-rolled, the question was always which crate already does this.
- **Don't break the desktop.** Every mobile change was checked on the desktop layout first.
- **Don't fabricate.** Where something isn't verified (the mobile builds, sync against a real server, a few click paths), this document says so.
- **Confirm before anything irreversible**, and never touch the real data in tests.

The orchestrator's taste did most of the design work. My job was to turn "the tab bar is quite off" into the specific pixel that was off, and to explain the engineering trade-offs when they mattered.

## Running it

```sh
cargo run                          # desktop app
cargo run -- --ui phone            # phone layout on desktop (or --ui tablet)
cargo run -p kj                    # TUI;  cargo run -p kj -- --help for the CLI
cargo xtask bundle --install       # Kojiro.app + .dmg, installed to /Applications

cargo xtask mobile-deps            # fetch the mobile backend into target/
cd crates/kojiro-mobile && x build --platform android   # xbuild; unverified
```

Shortcuts worth knowing: **⇧⌘L** command palette, **⌘L / ⇧⌘T** left and right panels, **⌘N** new chat, **⇧⌘F** search, **⌘,** settings, **⇧⌘I** image mode, **⌥⌘K** context breakdown.

## Layout

```
src/                  the gpui app (ui/: sidebar, thread, composer, tree, preview, settings, …)
crates/kojiro-core/   storage, ACP/OpenAI/MCP clients, import/export, scan, sync, WebSocket bridge
crates/kj/            CLI and TUI
crates/kojiro-mobile/ iOS/Android shell (outside the workspace)
xtask/                bundling and the mobile backend fetch
```

---

*Written by the AI agent that built kojiro, for the orchestrator who decided what it should be.*
