# CLI

`kojiro` with no subcommand opens the [TUI](./tui). Everything else goes through the kernel (started if it isn't running). A chat is named by an id prefix or part of its title (the most recent match); a message by an id prefix, as `kojiro show --ids` prints them.

`kojiro --help` and `kojiro <command> --help` list every flag; this page groups them.

## Chats

| Command | Does |
|---|---|
| `chat [message]` | send a message and stream the reply (reads stdin when the message is omitted) |
| `retry <chat>` | generate the last reply again, as a new branch |
| `stop <chat>` | stop a reply being generated, keeping what streamed |
| `ls` | list chats, newest first |
| `show <chat>` | print the current branch as Markdown |
| `rename <chat> <title>` | rename |
| `pin <chat>` / `unpin <chat>` | pin or unpin |
| `mv <chat> <folder>` | move to a folder (`-` takes it out) |
| `fork <chat>` | copy into a new chat, up to a message |
| `rm <chat>` | delete a chat, or one message and what follows it |
| `cwd <chat> [folder]` | show or set its working folder (`-` for none) |

`chat` flags:

| Flag | |
|---|---|
| `-c, --chat <chat>` | continue a chat instead of starting one |
| `-p, --provider <name>` | use this provider for this message only |
| `-f, --file <path>` | attach a file (repeat for more) |
| `--no-docs` | don't give the model passages from the knowledge folders |
| `--image` | let the model generate an image (OpenAI-compatible providers with an image model) |
| `--effort low\|medium\|high` | reasoning effort |
| `--reply-to <msg>` | quote a message |

The reply goes to stdout; reasoning, tool calls and files touched go to stderr, so `kojiro chat "…" > answer.md` keeps only the answer. A new chat started inside a git repository takes it as its working folder.

Other flags: `retry` takes `-p` and `--no-docs`; `ls` takes `--folder`, `--pinned`, `-q <words>` (titles and messages) and `-n <limit>` (30); `show` takes `--ids`, `--tree` (every branch, with its last message's id) and `--branch <msg>`; `fork` takes `--at <msg>`; `rm` takes `--msg <msg>`.

```sh
kojiro chat "how do I…"
git diff | kojiro chat "review this"
kojiro chat -c picard "and the converse?"
kojiro show picard --ids
kojiro chat -c picard --reply-to 3f2a "why this step?"
kojiro rm picard --msg 3f2a
```

`show` draws display formulas and image attachments in terminals with inline images (see [Terminal](./terminal)).

## Search and data

| Command | Does |
|---|---|
| `search <query> [-l 20]` | titles and messages by words and meaning (`=` words, `≈` meaning, `≡` both) |
| `import <paths>… [--scan]` | Markdown chats, Kojiro JSON, or folders of them; merged, never duplicated. `--scan` also imports Claude Code and octomind sessions |
| `export <dest> [--json] [-c <chat>]` | a Markdown folder, or one lossless JSON file |
| `sync` | push and pull against Turso Cloud now |
| `compact` | reclaim space: orphaned vectors, pages and page text; fold the WAL back |
| `distill [<chat>]` | distill a chat now |
| `distill --stats` | what the distiller has done |
| `distill <chat> --mode auto\|on\|off` | set a chat's distillation |

## Knowledge folders

| Command | Does |
|---|---|
| `roots add <name> <path> [--all]` | add a folder; its files are listed, and read only when asked (`--all` reads everything now) |
| `roots files <name> [path]` | its files as a tree: ○ not asked for, ◐ reading, ● read |
| `roots read <name> [path]` | read a file, a folder inside it, or all of it |
| `roots skip <name> [path]` | stop reading (what was read stays) |
| `roots reread [name]` | read again, with the vision model, pages that needed one when none was set |
| `roots mv <name> <new>` | rename |
| `roots rm <name>` | forget what was read; the files stay |
| `roots adopt` | take over index-knowledge's folders |
| `roots retire [--yes]` | remove what index-knowledge left (`.box/`, its Octobrain rows, manifests); a dry run without `--yes` |

## Providers and agents

| Command | Does |
|---|---|
| `providers [--use <name>]` | list providers, or switch the active one |
| `agent [provider]` | an agent's modes, options and slash commands |
| `agent --mode <m>` | switch the active agent's mode (id or name) |
| `agent --set option=value` | set an option (a choice's id or name, or true/false) |
| `bridge [-l 127.0.0.1:7777] [-t <token>] [--sandbox] [--cwd <dir>] -- <agent command>` | serve a stdio ACP agent over WebSocket, one agent process per connection |

`bridge -l` takes a port (`7777`, `:7777`: loopback), an address (`0.0.0.0` for every interface, or the machine's LAN IP; port 7777), or address:port (`localhost:7777`, `192.168.1.10:9000`, `[::]:7777`). It prints the URL other devices use; on `0.0.0.0` that's the LAN address. Listening beyond loopback requires a token (`-t` or `KOJIRO_BRIDGE_TOKEN`), which clients send as `Authorization: Bearer <token>` or `?token=`.

```sh
kojiro bridge -l 0.0.0.0 -t "$(openssl rand -hex 16)" -- claude-agent-acp
# kojiro bridge: claude-agent-acp on ws://192.168.1.10:7777
```

## Claude Code

| Command | Does |
|---|---|
| `claude install` | add Kojiro's MCP server and the SessionStart / SessionEnd hooks to `~/.claude/settings.json` |
| `claude uninstall` | remove exactly what `install` added |
| `claude resume <chat> [--in <folder>] [--print]` | continue a chat in Claude Code (`--print` prints the command instead of running it) |

## Settings, kernel and shell

| Command | Does |
|---|---|
| `settings get [/pointer] [--reveal]` | the settings, or one value by JSON pointer; keys print as `"…"` unless `--reveal` |
| `settings set '<merge-patch>'` | apply a JSON merge-patch; keys given as `"…"` are kept |
| `settings edit` | edit in `$EDITOR`; saved only if it still reads as settings |
| `kernel` | run the kernel in the foreground |
| `kernel status` | what it is doing (starting it if needed) |
| `kernel stop` | stop it |
| `mcp` | serve Kojiro over MCP on stdio |
| `tui` | the TUI (the default) |
| `completions <shell>` | shell completions |
| `shell-init fish\|zsh\|bash` | a `kq` function: `kq <question>` asks from the prompt, `kq` alone opens Kojiro |

```sh
kojiro completions fish > ~/.config/fish/completions/kojiro.fish
kojiro shell-init fish | source
```

## Environment

| Variable | |
|---|---|
| `KOJIRO_DIR` | the data folder (default `~/.local/share/kojiro`); a scratch one gets its own kernel |
| `KOJIRO_BRIDGE_TOKEN` | `bridge`'s token |
| `KOJIRO_INLINE_IMAGES` | `0` or `1`: override inline-image detection |
| `EDITOR` | for `settings edit` (vi when unset) |
