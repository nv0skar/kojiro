# The app

The desktop app (`kojiro_gui`, `Kojiro.app`) is written with [gpui](https://www.gpui.rs), the GPU-accelerated framework behind Zed, and `gpui-component`. Long conversations scroll in virtualized lists: only the rows on screen are laid out.

## Layout

- **Left panel: chats.** Pinned, folders, then Today, Yesterday, Previous 7 days, Previous 30 days, Older, then a section per harness (Claude Code, octomind) with running sessions pulsing. Sections fold, and the folds are shared with the TUI. ⌘F filters it.
- **The thread**, with the prompt bar floating at the bottom. Tabs appear only once two chats are open; with one, the title strip shows the chat's name.
- **Right panel**, in tabs: **Tree** (every branch as a graph), **Outline**, **Preview** (HTML, SVG, Mermaid in a webview), **Output** (agent command output, structured), **Found** (harness sessions waiting, when reviewing), **Document** (a cited page beside its transcription), **Files** (knowledge folders).
- **Status bar**: the provider, a pulse while generating, short messages, message and branch counts.

Panels are reached from the menu bar, shortcuts or the command palette rather than toolbar buttons.

## Shortcuts

On Linux, ⌘ is Ctrl.

| Shortcut | |
|---|---|
| ⇧⌘L | command palette: every action, provider, folder and chat |
| ⌘N | new chat |
| ⌘L / ⇧⌘T | left / right panel |
| ⌘, | settings |
| ⌘F, ⇧⌘F | search (⌘F filters the chat list while it has the focus) |
| ⌘O | attach files |
| ⇧⌘V | paste long clipboard text as a `.txt` attachment |
| ⇧⌘4 | screenshot, attached when done (`screencapture -i`; the XDG portal on Linux) |
| ⌥⌘D | dictate |
| ⇧⌘I | image generation on or off |
| ⌘R | retry the last reply |
| ⌘. | stop the reply |
| ⇧⌘C | copy the last reply |
| ⇧⌘P | pin or unpin |
| ⌘⌫ | delete the chat |
| ⌥⌘K | context: what went into the last turn, token usage and cache hits |
| ⌥⌘C | full-width chat |
| ⌥⌘P | hide or show the prompt bar |
| ⌘W, ⌘1–⌘8, ⌘9 | close tab, go to tab, last tab |
| ⇧⌘[ / ⇧⌘] | previous / next tab |
| ⌘[ / ⌘] | back / forward through the chats you opened |

## The prompt bar

It renders as you type: `@` references become chips, a known `/command` is highlighted, finished inline Markdown is styled. Below the text it carries the controls the provider offers: the agent's mode and options (model, effort…), reasoning effort and image generation for OpenAI-compatible models, **Docs**, the working folder, the system-prompt preset, attachments and the mic. Dragging its edges sets its width.

## Messages

Hover a message for its actions: copy, reply (quote), edit or retry as a new branch, branch from here, fork into a new chat. Right-click quotes the selection in a reply. Under a message with siblings, arrows move between branches. Agent replies show each tool call where it was issued, with its input and output (code and diffs highlighted), and reasoning folded.

Many chats at once: ⌘-click (Ctrl on Linux) picks chats, ⇧-click a range; a bar then pins, moves, exports or deletes them together.

## Previews and applets

An HTML, SVG or Mermaid block gets a ▶ button that opens it in the right panel, in a real webview (WKWebView on macOS, WebKitGTK on Linux) placed over the gpui window. Inside the thread, an HTML block is a snapshot; clicking it makes it live in place until **Done**. Mermaid loads mermaid.js from a CDN.

## Phones and tablets

The same views are arranged per form factor. Desktop and tablet use the split layout. On a phone the app opens on the conversation; the chat list is a drawer (☰ or a swipe right) with search and New chat, a long press on a message opens its menu, and the tree, previews and settings are pushed screens.

Try them on the desktop with `kojiro_gui --ui phone` or `--ui tablet` (or `KOJIRO_UI=phone`). The iOS build (`cargo universal ios`, then `cargo universal sign --profile …` and `device run`) runs on an iPhone; releases ship it unsigned; Android hasn't been built.

## Linux

The app builds for Linux (X11 and Wayland) and is less exercised than on macOS. Icons fall back from SF Symbols to Lucide; window buttons follow the desktop's order when the compositor asks for client-side decorations (GNOME), while KDE and COSMIC draw their own frame. A sandboxed agent runs under bubblewrap.
