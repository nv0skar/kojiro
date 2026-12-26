# Terminal UI

`kojiro` with no arguments opens the TUI. The conversation fills the screen: your messages behind `>`, replies behind `⏺`, reasoning behind `✻`, tool calls as `⏺ Bash(cargo test) ✓` with `⎿` and their output, at the point in the reply where they were issued. Under the prompt is a single status line (provider, agent mode, docs, image, effort, context); there is no tab bar and no key-hint bar.

Keys, the command palette, `/` commands and the mouse all run the same actions.

## The prompt

| Key | |
|---|---|
| Enter | send (or run the picked `/` command) |
| ⌥Enter | new line |
| Tab | complete a `/` command, an `@` reference, or a path after `/attach` |
| ↑ ↓ | pick in the `/` or `@` list; with nothing typed in a new chat, walk the recent chats |
| ^D | documents from the knowledge folders in answers, on or off |
| ^G | image generation on or off |
| ^E | cycle reasoning effort (default, low, medium, high) |
| ^U | clear the prompt, the reply quote and attachments |
| Esc | interrupt a reply being written (with nothing typed); close command output; else leave the prompt |
| ⌘O / ^O | reasoning and tool calls in full, or compact again |
| ^P / ⇧⌘L | command palette |
| ^C | quit |

⌘ shortcuts need the kitty keyboard protocol (see [Terminal](./terminal)).

## `/` commands

The list under the prompt mixes the agent's own commands (with their descriptions) and Kojiro's. An agent's command with the same name wins.

| Command | |
|---|---|
| `/new`, `/clear` | a new chat |
| `/chats` | show or hide the chat list |
| `/search <words>` | search chats and documents |
| `/filter <words>` | filter the chat list (nothing clears it) |
| `/rename <title>` | rename this chat |
| `/move <folder>` | move it to a folder (`-` for none) |
| `/pin` | pin or unpin it |
| `/delete` | delete it |
| `/fork` | copy it into a new chat |
| `/retry` | generate the last reply again, as a new branch |
| `/branches` | switch to another branch |
| `/copy` | copy the last reply |
| `/attach <path>` | attach a file to the next message |
| `/image` | image generation on or off |
| `/effort low\|medium\|high\|default` | reasoning effort |
| `/docs` | documents in answers, on or off |
| `/thoughts` | show or hide reasoning |
| `/provider <name>` | switch provider |
| `/mode <name>` | switch the agent's mode |
| `/compact` | summarize the chat so far; later turns start from the summary |
| `/distill [on\|off\|auto]` | distill this chat now, or set its distillation |
| `/folder <path> \| -` | this chat's working folder |
| `/diff [path]` | `git diff` of the working folder, highlighted |
| `/claude [folder]` | continue this chat in Claude Code (the TUI steps out and comes back) |
| `/files` | the knowledge folders' files |
| `/rename-folder <old> → <new>` | rename a knowledge folder |
| `/harnesses` | Claude Code and octomind sessions not imported yet |
| `/kernel` | the kernel: status, sync, stop |
| `/theme [name]` | pick a theme |
| `/settings` | edit the settings in `$EDITOR` |
| `/export <folder>` | export this chat |
| `/import <path>` | import chats |
| `/sync` | sync with Turso Cloud now |
| `/help` | the command palette |
| `/quit` | leave |

An agent command's output (`/usage`, `/context`…) opens over the thread, drawn as fields, bars and tables; Esc closes it. It never becomes part of the conversation.

## Outside the prompt

| Key | |
|---|---|
| `i`, Enter | back to the prompt |
| `/` | start a command in the prompt |
| `:` | command palette |
| `j` `k`, ↑ ↓ | move in the list, or scroll the thread |
| PgUp PgDn, `G` | scroll by a page; to the bottom |
| Enter, `o`, `l`, → | open the chat under the cursor |
| `h`, ←, Esc | back to the list |
| `n` | new chat |
| `f` | the thread full width (hide the list) |
| `t` | show or hide reasoning |
| `r` `m` `p` `d` | rename, move, pin, delete (the marked chats, else the one under the cursor) |
| `K` | distill now |
| `x` | stop the reply being written |
| Space, `*` | mark a chat; mark all or none |
| `z` | fold the section under the cursor |
| 1–5, Tab, ⇧Tab | Chats, Search, Harnesses, Kernel, Files |
| `q` | quit |

A destructive action (deleting chats) asks first: `y` or Enter confirms, `n` or Esc cancels.

## Messages

`[` and `]` walk the messages of the thread. On the one picked:

| Key | |
|---|---|
| `R` | reply to it (quote) |
| `e` | edit it, as a new branch |
| `g` | retry it, as a new branch |
| `<` `>` | previous or next sibling branch |
| `F` | fork the chat up to it |
| `y` | copy it (OSC 52, so over ssh too) |
| `o` / `O` | the pages it cites / open their files |

## Views

- **Chats.** In sections as in the app: Pinned, folders, Today … Older, then each harness's sessions (Claude Code, octomind), running ones marked. Click a header or press `z` to fold a section; folds are shared with the app.
- **Search.** Hits on the left, the chat at the hit on the right, the query at the bottom. Enter searches, ↑↓ pick, → or ^O opens, ^F cycles the scope through folders with hits, F2 shows scores.
- **Harnesses.** Sessions found but not imported (when `review_found` is on): Enter or `i` imports one, `a` all, `s` rescans.
- **Kernel.** Status, the agent, sync, documents, the distiller: `y` syncs, `r` reconnects (starting the kernel again), `S` stops it.
- **Files.** The knowledge folders as a tree: Enter/→ and ← open and close, Space toggles, `r` reads, `s` stops reading, `@` references the file in the prompt, `O` opens it, `n` renames the folder under the cursor.

## The mouse

Rows, section headers, panes and palette entries are clickable; the wheel scrolls the pane under the pointer, whichever has the focus.

## Themes

`/theme` picks a theme, previewed live as you move: Kojiro's own, `claude-code`, or any installed Helix theme, read as it is (`inherits` and palettes resolved). The choice is saved as `tui_theme`.
