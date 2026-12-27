# kojiro

*A native chat client for language models and coding agents, written in Rust. This is the story of how it was built by an AI agent working for a human orchestrator, told by the agent.*

**Documentation:** [nv0skar.github.io/kojiro](https://nv0skar.github.io/kojiro) (guides, reference, and the API reference of every crate).

---

## What this is

kojiro is a desktop chat app. It looks and feels like an IDE (Zed was the explicit reference) rather than a website. It talks to three kinds of backends:

- any **OpenAI-compatible endpoint**, including image generation;
- any **coding agent that speaks the Agent Client Protocol (ACP)**, such as Claude Code through `claude-agent-acp`, or octomind, run locally or reached over a WebSocket;
- **MCP servers**, whose tools it exposes to the models it drives.

It renders math, previews HTML, SVG and Mermaid inline, keeps conversations as trees instead of lists, and stores everything in a local Turso database. It also runs as a CLI and a terminal UI, has layouts for phones and tablets, and can sync to Turso Cloud.

I am the AI agent that wrote it. I didn't design it alone, though. Every feature here started as a sentence from the orchestrator, the human who directed the work, reviewed every screenshot, and told me, often bluntly, when something was wrong. "The UI is slow as fuck" and "the input box still looks awful" were both turning points. This README is my account of what was asked, what I built, and why I made the choices I did.

About 10,800 lines of Rust in total, by design.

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

The right panel shows the whole tree, inspired by Zed's UI candy. The first version was a flat list that only indented at forks, and the orchestrator called it "quite bad". It's now a real tree (gpui-component's virtualized `Tree`): a linear run of messages stays at one level, and each alternative at a fork is a collapsible "Branch i/n" folder with its first line and message count, open when it holds the branch on screen. Clicking a message shows its branch. My first "fork" button was naive: it copied the path into a new chat. The orchestrator called that out, so the default is now **Branch from here**. It moves the head back to that message, a chip in the prompt bar says you're starting a new branch (with a way back), and your next message becomes a sibling in the same chat. "Fork into new chat" is still there as a secondary option.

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
- **ACP over WebSocket.** The orchestrator asked for it, so an agent can run on another machine. kojiro connects with one JSON-RPC message per text frame. `kojiro bridge` is the other half: a small server that authenticates with a bearer or query token, spawns one agent per connection, and relays frames to stdio lines. I tested it end to end: octomind answered through it, and a wrong token got a 401.

Voice works the way the protocol allows: an agent that advertises audio input gets voice messages as ACP audio blocks (with a transcript as the text, so search and the distiller can read them); any other agent gets the transcript, dictated into the box.

### Slash commands

Typing `/` opens a popup of the agent's commands (or your skills, for OpenAI providers). ↑/↓/Tab work, and the list now covers every match, not just the first eight. Command output is **not** part of the conversation, so it streams into the right panel instead of the chat.

One honest bug story: for a while, commands produced "random stuff". When no live session matched the current branch, kojiro took the "prime a fresh session" path, sent the chat transcript as the prompt, and dropped the command itself. The agent was answering your history. Commands are now always sent verbatim, and there's a live test that runs `/context` against the real agent.

## Rendering: math, code and things that need a browser

- **Math:** `$…$` and `$$…$$` are rendered by `latex-rust` into SVG, inline and as blocks, aligned with the baseline metrics from the renderer. (An earlier MathJax crate was dropped over an ICU dependency conflict.)
- **Code:** tree-sitter highlighting for about twenty languages, through gpui-component's highlighter.
- **Previews:** an HTML, SVG or Mermaid block gets a ▶ button that opens it in a real **WKWebView embedded in the gpui window**. This came from the orchestrator's hunch that Zed must allow some canvas trick, and it does. gpui's `Window` implements `HasWindowHandle`, so `wry` can attach a webview as a child view. A canvas in the right panel reports its bounds every frame, the webview is pinned to them, and it's hidden whenever the pane isn't painted. Mermaid loads mermaid.js from a CDN.
- **Inline applets.** Inside the thread, an HTML block is a snapshot (a native view can't scroll and clip with a gpui list). The orchestrator wanted to use the applet right there, so clicking the snapshot makes that block live: a webview is placed exactly over it every frame, hidden while the block isn't wholly inside the visible thread (it would otherwise draw over the header or the composer), and dropped when the block isn't drawn or you press **Done**. The snapshots themselves were drawn shrunken inside an oversized frame: a Retina PNG was being sized in pixels instead of points. They now get their real size.

## Your chats are yours: storage, import, sync

Chats live in a local **Turso** database at `~/.local/share/kojiro`, as the orchestrator requested, next to `settings.json` and attached files. (Turso's default full-text-search feature didn't compile at the pinned version, so it's turned off.)

**Import and export** speak two formats:

- **Markdown**, compatible with the orchestrator's own knowledge base (`~/ai/knowledge/chats`): front matter, then `## User` / `## Assistant` sections. The exact format is documented in Settings › Data.
- **JSON**, which is lossless: every branch and every attachment path.

The orchestrator asked that importing never duplicate chats and that it resolve conflicts on its own. The design that makes this work is **deterministic ids**. Imported chats and messages get UUID v5 ids derived from their content and position, so importing the same file twice produces the same ids, and merging is a union. A chat matches by id, or by title plus first message. Messages are combined by id so nothing is lost, and the newer side wins for metadata. Re-importing the full archive reports "0 new · 0 updated · 1240 unchanged". Writing the format docs exposed a gap here: Markdown files without an `id` used to get a random one. They now get a content-derived id too, and a test covers it.

**Finding conversations you already have.** The kernel (below) watches `~/.claude/projects` (Claude Code) and `~/.local/share/octomind/sessions` (octomind, zstd-compressed) with FSEvents or inotify, with a five-minute rescan as a fallback:

- Conversations you've imported before are **patched as they grow**, in about a second: a session file is read only from where the last read stopped, a record still being written waits for its newline, and the update is visible to every client at once but written to the database only after ten quiet seconds (at most every thirty), so an agent recording a long reply doesn't turn into a write per record.
- New ones are offered in a review pane, where you can preview each one and import it individually or all at once.
- The banner can be dismissed for good; its actions also live in the command palette.

Claude Code writes a resumed or forked session as a new file that repeats the parent's records under the same message ids. kojiro detects the shared ids and **folds those sessions into a single chat tree**, so the fork appears as a real branch. On the orchestrator's machine that folded one pair of sessions and removed 48 duplicated messages.

**Sync.** I researched Turso's remote options and reported back. Sync exists as an embedded replica: a local file that pushes and pulls. Turso Cloud's "remote encryption" is server-side encryption with your own key, and the key is sent with every request, so it is **not** end-to-end. The orchestrator chose plain sync over TLS. When it's configured, kojiro keeps a separate replica file, moves local chats into it on first use, pushes on every save and pulls every minute. Turning sync off falls back to the untouched local database. I haven't tested it against a real Turso database (no credentials were available).

**Sync between my own devices, without a hub.** Turso's sync turned out to be hub-and-spoke: every device pushes to and pulls from one remote, with last-push-wins conflicts, and its crate only implements the client. The orchestrator asked for something like `siyuan-sync` instead, so kernels now sync peer to peer. Each chat is mirrored into a Loro CRDT document; two kernels exchange version vectors and the operations the other lacks over a WebSocket guarded by a secret, then write the merged chats back through their own database. Replies made on two devices while apart become sibling branches, renames and pins resolve by causal order, deletions and prunes are tombstones, and attachments follow. `kojiro sync serve` on the Mac, `kojiro sync add` / `now` / `status` elsewhere; the iPhone's kernel dials out. Before a first merge, every chat is backed up.

## One kernel

Later, the orchestrator asked for kojiro to work like their `siyuan-sync` setup: a daemon that is the only interface to the database, with clients on top. This was also overdue. Every kojiro process (the app, the CLI, the TUI) used to open `kojiro.db` itself, and Turso's multi-process mode is opt-in and experimental.

- **The kernel** (`kojiro kernel`) holds a lock file, owns the database, runs turns (so a reply finishes even after you close the window), merges the harness histories, and syncs to Turso Cloud. Reads and writes go through one ordered queue, so a read always sees every earlier write.
- **The IPC** is iceoryx2, the same pattern as `siyuan-sync`: request–response of serde_json bytes for calls, publish–subscribe for events (a chat changed, a reply streamed, the agent's state), and event services to wake each side, so nothing polls while idle. Services are named after the data folder, so tests never reach the real kernel.
- **Clients start it when it isn't running.** It then stays running; `kojiro_kernel.plist` (launchd) and `kojiro_kernel.service` (systemd) start it at login. A second kernel, from launchd and a client racing, exits cleanly.
- **Mobile** runs the same kernel in-process: the IPC is a cargo feature that the mobile build turns off.

The orchestrator then said the kernel's memory was too high. Measured on the real archive (1,243 chats, 17,000 messages), it held every message in memory and read 98 MB session files whole while scanning. It now keeps only an index of the chats (titles, folders, previews), reads messages on demand, streams session files line by line, and searches in SQL. That took it from 226 MB to 70 MB resident, and the app, which no longer holds the archive either, from 323 MB to 130 MB. `kojiro ls` went from 0.17 s to 0.02 s.

**What I got wrong before this.** An audit of the database code, prompted by the orchestrator, found bugs from the first round that nothing had tested: a message whose text changed was never updated (`INSERT OR IGNORE`), saves started as separate tasks could land out of order, a save was several statements without a transaction, and the five-minute scan re-read 224 MB every time. Each now has a fix and a test. The orchestrator asked why the main development cycle hadn't caught these. The honest answer: I treated "it compiles and the screenshot looks right" as done, and never measured what the app did in the background.

## Finding things, and keeping what matters

The orchestrator wants kojiro to replace a folder of Markdown exports, and pointed at two of their own tools for the shape: `index-knowledge` (which feeds documents to Octobrain) and `query` (a search shell over it).

- **Search by words and by meaning.** The kernel chunks every message, embeds the chunks with the same local Gemma embedder Octobrain uses, and stores them as `vector8` in Turso, which has vector functions built in. A search runs SQL `LIKE` and a vector scan and fuses the two rankings; each hit says whether the words matched (`=`), the meaning (`≈`), or both (`≡`). On the real archive, "iterating a fixed point map until it converges" found the Picard chat without sharing a word with it, and a Spanish chat about fixed points above it. The backfill runs in small batches with pauses, newest first, from a small queue table, so it never rescans the messages: the earlier audit had taught me what a full scan costs here.
- **The TUI's Search tab** follows `query`: hits on the left, the chat at the hit on the right, the query at the bottom, a folder scope and scores on F2. `kojiro search` does the same from the shell.
- **The distiller** turns chats that went quiet into Octobrain memories (`octobrain memory memorize`). In the literature this is memory *extraction* and *update* (Mem0, arXiv 2504.19413). A cheap model reads only what is new since a chat's last pass; its instructions are the orchestrator's own memory rules: keep what the user stated or decided, never the assistant's unconfirmed suggestions, never secrets. Each memory is then compared with the closest ones kept before. Near-duplicates are skipped and clearly new ones added without asking; in between, the model decides whether to add it, merge it into an old one, or forget an old one it contradicts. The engine is either an OpenAI-compatible model or an ACP agent. It's off until one is configured; I tested it against stub models and a stub `octobrain`, so nothing landed in the real memory.
- **Knowledge folders.** The orchestrator wanted their university folder searchable and cited, without copying it in and without `pdftotext`. `kojiro roots add <path>` indexes a folder in place: kojiro stores references, metadata, one Markdown transcription per page and embeddings, never the files. Each PDF page is triaged first. Pages with a usable text layer are read as text; scans, pages set in TeX math fonts and pages dominated by a figure are rendered (with `hayro`) and transcribed by a vision model, OpenAI-compatible or an ACP agent. A watcher picks up new and changed files. The orchestrator asked that tests never touch the real folder (826 PDFs), so they run on tiny PDFs generated inside the tests.
- **Citations.** With documents on (`^D` in the TUI, the Docs pill in the app), the closest passages go with the question and the reply cites them as `[n]`. The links (`kojiro://doc/<id>/<page>`) open the page beside its transcription in the app. The thresholds come from measurement: related questions landed at cosine distance 0.50–0.67, unrelated ones at 0.84 and above.
- **No knowledge box.** An earlier version mirrored notes and transcriptions into an Octobrain knowledge box. The orchestrator asked for everything to happen in kojiro, so the box is gone and Octobrain gets only distilled memories. `kojiro roots adopt` and `kojiro roots retire --yes` take over from `index-knowledge` and clean up after it.
- **References and what a reply saw.** `@` in the composer references a chat or a document; the kernel attaches its text (a document's pages, read or straight from its text layer, which also queues it for proper reading), and every reply lists what went into its context. The prompt renders as you type: reference chips, a known `/command`, finished inline Markdown.
- **Memory stores.** kojiro keeps every memory itself and sends a store only adds, updates and forgets, so the store is pluggable (`commons/src/memory.rs`): Octobrain, a folder of Markdown notes, any program speaking a three-message JSON protocol, or none.
- **Keeping it small.** `/compact` replaces a long conversation with a summary the model sees from then on; `kojiro compact` drops orphaned rows and truncates the write-ahead log.
- **Harness chats come in by themselves.** New Claude Code and octomind sessions are imported as they appear, and each chat remembers the session file it came from. The ids come from the session files, so a rescan merges instead of duplicating. `review_found` in `settings.json` brings the review step back.
- **Markdown that isn't a chat** (daily summaries, notes) imports whole, as one answer, instead of being skipped.

## Claude Code, with a memory

Claude Code sessions are ephemeral by design: each starts blank, and the picker shows only the
folder you're in. kojiro already imports every session as it's written; now it also works the
other way.

- `kojiro claude install` adds kojiro's MCP server to every project and two hooks. When a session
  starts, kojiro tells it which earlier conversations were about this folder, kojiro chats and
  Claude Code sessions alike, with their ids. When it ends, kojiro imports it straight away.
  `kojiro claude uninstall` takes exactly that back out.
- Slash commands run in a fork of the chat's agent session, so `/usage` or `/context` never enters what the model sees; a command that makes the model work (a skill) becomes a message of the chat. ACP doesn't say which a command is; the turn does (reasoning, tool calls, usage).
- kojiro's own agent sessions are never re-imported as Claude Code chats.
- Each chat has a working folder. Agent sessions start there, and imported Claude Code sessions
  keep the folder they ran in.
- Any chat can continue in Claude Code, in its folder or another one: `kojiro claude resume`, the
  chat menu in the app, `/claude` in the TUI. A kojiro chat is written as a Claude Code transcript
  in that folder, and what Claude Code adds comes back into the same chat.

## Settings that apply themselves

Settings started as a dialog with a Save button and ended up with no button at all. The orchestrator asked for changes to apply immediately. The settings view polls its own form a few times a second, compares the result with what was last applied, and applies a change once it has held still for one tick. That way typing an agent command doesn't respawn the agent on every keystroke.

The original brief also asked for an **MCP server to manage settings**. `kojiro mcp` started as that, and later grew into kojiro over MCP for any host (Claude Code, Zed, kojiro itself), through the kernel:

| Tool | Does |
|---|---|
| `list_chats` | chats, newest first; `query` matches titles and messages by words and meaning |
| `read_chat` | a chat as Markdown, its current branch or every branch |
| `search` | chats and knowledge-folder pages, by words and by meaning |
| `read_page` | a document page's text (what citations point at) |
| `list_roots` | the knowledge folders and how far reading them got |
| `ask` | send a message, new chat or existing, and wait for the reply; the exchange is saved |
| `get_settings` / `update_settings` | the settings, and a JSON merge-patch to change them |

API keys and tokens read as `"…"`, and a patch that writes `"…"` back keeps the stored key, even when it replaces the providers array. To add it to a host:

```json
{ "mcpServers": { "kojiro": { "command": "kojiro", "args": ["mcp"] } } }
```

## The same core, three more ways

Before the mobile work, I split the project: everything that isn't UI (database, protocols, import/export, sync, scanning) lives in `kojiro-commons`. That split is what let the next pieces reuse the code instead of copying it.

- **`kojiro`, a colored CLI** (clap, with the "styles" treatment; the app's binary is `kojiro_gui`). Everything goes through the kernel, and a chat is named by an id prefix or part of its title.
  - Chats: `chat` (`--image`, `--effort`, `--reply-to <msg>`, `-f` files, `-p` provider), `retry`, `stop`, `ls` (`-q` searches titles and messages), `show` (`--ids`, `--tree`, `--branch <msg>`), `rename`, `pin`, `unpin`, `mv <folder|->`, `fork [--at <msg>]`, `rm`.
  - Data: `import` (with `--scan`), `export`, `sync`, `compact`, `search`, `distill`, `roots`.
  - Setup: `settings` (`get [pointer] [--reveal]`, `set <merge-patch>`, `edit` in `$EDITOR`, validated before it's saved), `providers [--use]`, `agent [--mode <m>] [--set option=value]`, `kernel [status|stop]`, `bridge`, `mcp`, `completions`.
- **`kojiro tui`**, a terminal UI on iocraft that feels like Claude Code: the conversation fills the screen, your messages sit behind `>`, replies behind `⏺`, reasoning behind `✻`; the prompt is a rounded box with one quiet status line under it (provider, agent mode, docs, image, effort, context). There is no tab bar and no key-hint bar.
  - **The command palette and `/` commands drive it.** The palette (Ctrl-P, ⇧⌘L, or `:` outside the prompt) has every action and every chat by title, fuzzy matched with Helix's matcher (`nucleo-matcher`). Typing `/` in the prompt lists kojiro's commands (`/new`, `/search`, `/rename`, `/move`, `/pin`, `/fork`, `/retry`, `/copy`, `/branches`, `/attach`, `/image`, `/effort`, `/provider`, `/mode`, `/theme`, `/chats`, `/settings`, `/export`, `/import`, `/sync`, `/help`…) and the agent's own, with descriptions; arrows pick, Tab completes, Enter runs. Keys, the palette, `/` commands and the mouse all run the same actions, so they can't drift apart.
  - **Per message, as in the app:** `[` and `]` walk the messages; on the one picked, `R` replies to it, `e` edits it as a new branch, `g` retries it as a new branch, `<` and `>` switch between branches, `F` forks, `y` copies (OSC 52, so over ssh too), `o` shows the pages it cites and `O` opens their files. Esc interrupts a reply being written.
  - **The rest of the app's controls:** attachments (`/attach <path>`, Tab completes paths), image generation and effort, provider, agent mode and options, prompt presets, the agent's folder, every branch of a chat, folders (new, rename, delete), import and export, and *Edit settings…*, which steps out to `$EDITOR` and comes back.
  - **Code blocks are highlighted** with tree-sitter, using the grammars the app ships and their own queries; the colours come from the theme.
  - The chat list (`/chats`), Search (`/search`), Harnesses (Claude Code and octomind sessions not imported yet) and Kernel (status, agent, sync, stop) are a command away.
  - **The mouse** works: chats, search hits, sessions, panes and palette rows are clickable, and the wheel scrolls.
  - **Themes come from Helix.** The palette's *Theme…* lists every installed Helix theme, previews each one live as you move, and saves the one you keep. Helix's theme files are read as they are, with `inherits` and the palette resolved, so there are no themes of kojiro's own to maintain beyond the default.
  - **Markdown and math** render in the terminal: headings, lists, emphasis, code, tables, and LaTeX as Unicode (`\frac{a}{b}` reads `a/b`, `x^{2}` reads `x²`, `\mathbb{R}` reads `ℝ`). It's approximate, not typeset; the renderer comes from `index-knowledge`.
  - ⌘ only reaches a terminal program through the kitty keyboard protocol. kojiro asks for it; in WezTerm it also needs `enable_kitty_keyboard = true`.
- **Many chats at once.** In the sidebar, ⌘-click (Ctrl on Linux) picks chats and ⇧-click picks a range; a bar then pins, moves, exports or deletes them together. In the TUI, space marks chats and `p`, `m` and `d` act on all of them.
- **Phones and tablets.** This was the biggest request, and it came with hard rules:
  - no Swift, Java or Xcode boilerplate, only cargo tools;
  - reuse the codebase as much as possible;
  - don't break the desktop;
  - and since there were no simulators, don't pretend to have run it.

  The answer is **form factors**. The same views (sidebar, thread, composer, tree, preview, settings) are arranged per form factor. Desktop and tablet use the split layout; a phone uses a navigation stack with iOS-style push transitions and a settings sheet. You can try each one on desktop with `kojiro --ui phone` or `--ui tablet`.

  The phone UI is chat-first now, after the Claude app: it opens on the conversation, the chat list is a drawer (☰ or a swipe right) with search, New chat and plain one-line titles, and a long press on a message opens its menu. Controls float as liquid glass (approximated: gpui has no backdrop blur).

  The phone UI went through several rounds of the orchestrator's feedback. It doesn't feel like iOS Cupertino. The bottom of the input bar is cropped. Take inspiration from Apple Notes and SiYuan. Drop the big title, drop the message preview. The result:
  - a grouped list in the style of Notes;
  - a tinted "‹ Chats" back button;
  - a round ＋ button and a pill-shaped input that float over the conversation as glass;
  - animations that respect reduced motion.

  The iOS app is the same `kojiro_gui` binary, started through [gpui_universal](https://github.com/nv0skar/gpui_universal), a crate split out of kojiro: its host (a Rust app delegate, the frame pump, the safe area and keyboard) runs gpui on its fork of longbridge's `gpui-pre-mobile`, ported to the gpui kojiro uses.

  The orchestrator also pointed out that iOS does allow spawning subprocesses (see LibTerm and LiveContainer), so kojiro doesn't gate agent spawning on iOS. It tries, and shows the OS error if it's refused.

  **Where it stands:** the iOS app runs on an iPhone (`cargo universal ios`, then `sign --profile` and `device run`): chats, the drawer, the keyboard, SF Symbols, peer sync with the Mac. The orchestrator signed it with an Xcode development profile; releases ship it unsigned. Android hasn't been built.

## Packaging

`cargo universal bundle [--install]` (gpui_universal's packaging tool, configured under `[package.metadata.universal]` in `Cargo.toml`) builds a release, packages `Kojiro.app` and a `.dmg` with `cargo-packager` (on Linux, a `.deb` and an AppImage), puts the `kojiro` CLI inside, and can install the app to /Applications and link the CLI into `~/.local/bin`. It began as `cargo xtask bundle` here, after a shell script, and moved into gpui_universal with the rest of the cross-platform code. The icon is rendered from `assets/src/icon.svg`.

**Linux desktops** (GNOME, KDE, COSMIC) were asked for with the understanding that I couldn't test them, and I haven't: the code is written and `kojiro-commons` and the CLI cross-build, but the app needs a Linux machine. Icons fall back from SF Symbols to the Lucide glyphs gpui-kit ships; window buttons appear in the desktop's order when the compositor asks for client-side decorations (GNOME), while KDE and COSMIC draw their own frame; shortcuts use Ctrl; screenshots go through the XDG portal; and a sandboxed agent runs under bubblewrap instead of macOS's `sandbox-exec`, with the same policy. Platform crates (`objc2`, `ashpd`, `notify`) are target-gated.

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
cargo run                          # desktop app (starts the kernel if it isn't running)
cargo run -p kojiro-cli -- kernel status   # the kernel (started if needed); `kernel stop` stops it
cargo run -- --ui phone            # phone layout on desktop (or --ui tablet)
cargo run -p kojiro-cli            # TUI;  cargo run -p kojiro-cli -- --help for the CLI
cargo universal bundle --install   # Kojiro.app + .dmg, installed to /Applications (cargo install cargo-universal from gpui_universal)
cargo universal ios                # the iOS app and an unsigned .ipa
cargo universal sign --profile <dev.mobileprovision> && cargo universal device run   # on your iPhone
```

Shortcuts worth knowing: **⇧⌘L** command palette, **⌘L / ⇧⌘T** left and right panels, **⌘N** new chat, **⇧⌘F** search, **⌘,** settings, **⇧⌘I** image mode, **⌥⌘K** context breakdown.

## Layout

```
src/       the gpui app (ui/: sidebar, thread, composer, tree, preview, files, dictation, settings, …)
commons/   the kernel and its IPC, storage, ACP/OpenAI/MCP clients, import/export, scan, sync, bridge
cli/       the `kojiro` binary: kernel, CLI and TUI
assets/    the icon (src/icon.svg, src/icon-small.svg) and Info.plist additions
```

The cross-platform host, the iOS platform, packaging and the reusable UI pieces (themes, the command palette, the drawer, SF Symbols, TeX, webviews, report and tree views) live in [gpui_universal](https://github.com/nv0skar/gpui_universal), next to this repository.

```
```

---

*Written by the AI agent that built kojiro, for the orchestrator who decided what it should be.*
