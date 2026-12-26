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

API keys and tokens print as `"…"` unless `--reveal`.

## Dictation

The composer's mic (⌥⌘D) transcribes on the device (macOS), through an OpenAI-compatible `/audio/transcriptions` endpoint, or through any configured provider's account, whichever provider chats.

## Sync

Set a Turso Cloud database URL and token to keep an embedded replica: it pushes on every save and pulls every minute.
