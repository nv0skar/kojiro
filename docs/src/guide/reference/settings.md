# Settings

Settings apply as you change them; there is no Save button. They live in `~/.local/share/kojiro/settings.json`, and every client and the kernel read the same file.

| Section | Covers |
|---|---|
| General | system prompt and presets, skills, folders, auto-sorting, dictation |
| Providers | OpenAI-compatible endpoints and ACP agents, their defaults, the sandbox |
| Distiller | the engine, pacing, document notes, the memory store, the log |
| Kernel | what runs in the background, with its state and actions |
| MCP | servers whose tools go to OpenAI-compatible models |
| Appearance | palette, fonts, sizes, chat width, the prompt bar |
| Data | import, export, sync, compaction |

From the terminal:

```sh
kojiro settings get /providers/0/name
kojiro settings set '{"auto_sort": false}'
kojiro settings edit
```

API keys and tokens print as `"…"` unless `--reveal`; a patch that writes `"…"` back keeps the stored value. `settings edit` saves only a file that still reads as settings. The same JSON is open to agents through the MCP tools `get_settings` and `update_settings`.

## Keys

| Key | Default | |
|---|---|---|
| `providers` | `[]` | see below |
| `active` | `0` | index of the provider in use |
| `system_prompt` | `""` | inline system prompt |
| `system_prompt_file` | none | read the system prompt from this file instead |
| `prompts_dir` / `prompt_preset` | none | a folder of `*.md` presets, and the one in use (by file stem) |
| `skills_dir` | none | `<skill>/SKILL.md` skills for OpenAI-compatible models |
| `mcp_servers` | `{}` | name → command line of a stdio MCP server, for OpenAI-compatible models |
| `folders` | `[]` | chat folders |
| `auto_sort` | `false` | file new chats into a folder and title them after the first reply |
| `review_found` | `false` | ask before importing found Claude Code / octomind sessions |
| `hide_found` | `false` | hide the "found conversations" banner |
| `tui_theme` | none | a Helix theme name, or `claude-code`; none is Kojiro's own |
| `collapsed` | `[]` | folded sidebar sections and folders, shared by the app and the TUI |
| `panes` | `[0, 0]` | left and right panel widths (0: default) |
| `fonts` | | `ui`, `prose` (Georgia / Noto Serif), `mono` (JetBrains Mono), `size` 14, `line_height` 1.45, `weight` 400, `mono_size` 13 |
| `palette` | | five colours every theme colour derives from: `base` `#165418`, `accent` `#8f8fff`, `editor` `#07090d`, `panel` `#1e2227`, `text` `#e1e4ec` |
| `layout` | | `ui_size` 12, `padding` 0.1 (chat margin as a fraction), `composer_padding`, `bubbles` true, `timestamps` true, `send_on_enter` true, `hide_composer` false |
| `sync` | none | `{ "url": "libsql://….turso.io", "token": "…" }` |
| `embed` | | `enabled` true, `base` `http://127.0.0.1:1233/v1`, `model` `default` |
| `distill` | | see [Memory](./memory) |
| `vision` | | `engine`, `scale` 2 (144 dpi), `max_mb` 50 |
| `dictation` | | `engine`, `provider`, `language` |

## Providers

Each entry has a `name`, a `kind` and that kind's fields:

```json
{ "name": "local", "kind": "openai", "base": "http://127.0.0.1:8080/v1", "key": "", "model": "qwen3",
  "image_model": null, "temperature": null, "max_tokens": null, "extra": "{\"reasoning_effort\": \"high\"}" }
{ "name": "Claude Code", "kind": "acp", "command": "claude-agent-acp", "cwd": null, "sandbox": true,
  "defaults": { "model": "opus" } }
{ "name": "remote", "kind": "acp_ws", "url": "wss://host:7777", "token": "…" }
```

`extra` is a JSON object merged into every request (reasoning effort, `top_p`, provider routing). An ACP agent's `defaults` are config options (option id → value id, as the agent lists them) every new session starts with; Settings › Providers sets them from what the agent advertises.

## Engines

Background work (distilling, reading pages by vision, dictation) takes an engine: an OpenAI-compatible endpoint, or one of the configured ACP agents by name.

```json
{ "kind": "openai", "base": "http://127.0.0.1:1234/v1", "key": "", "model": "gemma-3-12b" }
{ "kind": "acp", "provider": "Claude Code" }
```

Without a vision engine, pages that need one are read from their text layer and marked; `kojiro roots reread` reads them properly once one is set.

## Dictation

The composer's mic (⌥⌘D) transcribes on the device (macOS), through an OpenAI-compatible `/audio/transcriptions` endpoint (`dictation.engine`), or through a configured provider's account (`dictation.provider`, with `whisper-1` unless the engine names a model), whichever provider chats. `language` is an ISO 639-1 code; unset, the system's or the model's guess.

## Sync

Set a Turso Cloud database URL and token to keep an embedded replica (`kojiro-sync.db`): it pushes on every save and pulls every minute. It applies on the next kernel start. Turning it off falls back to the untouched local database. The replica travels over TLS, but Turso's encryption is server-side: the server can read what is synced.
