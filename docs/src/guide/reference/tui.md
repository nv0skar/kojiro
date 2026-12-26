# Terminal UI

`kojiro` with no arguments opens the TUI. The conversation fills the screen: your messages behind `>`, replies behind `⏺`, reasoning behind `✻`, tool calls as `⏺ Bash(cargo test) ✓` with `⎿` and their output.

## Driving it

- **`/` commands** in the prompt: Kojiro's own (`/new`, `/chats`, `/search`, `/diff`, `/filter`, `/theme`, `/folder`, `/claude`…) and the agent's, with descriptions; arrows pick, Tab completes, Enter runs.
- **The command palette** (^P, or ⇧⌘L with the kitty keyboard protocol) has every action and every chat.
- **⌘O / ⌃O** shows reasoning and tool calls in full, or compact again.
- **`@`** references a chat or a document.
- **The mouse**: rows, panes and palette entries are clickable; the wheel scrolls the pane under the pointer.

## Messages

`[` and `]` walk the messages. On the one picked: `R` replies to it, `e` edits it as a new branch, `g` retries it, `<` `>` switch branches, `F` forks, `y` copies, `o` shows the pages it cites. Esc interrupts a reply.

## The chat list

`/chats` shows the list, in sections as in the app: Pinned, folders, Today … Older, then each harness's sessions. Click a header or press `z` to fold a section; folds are shared with the app.

## Themes

`/theme` picks a theme, previewed live: Kojiro's own, `claude-code`, or any installed Helix theme (read as it is).
