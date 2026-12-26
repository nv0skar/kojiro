# MCP server

`kojiro mcp` serves Kojiro over MCP on stdio, through the kernel:

| Tool | Does |
|---|---|
| `list_chats` | chats, newest first; `query` matches titles and messages by words and meaning |
| `read_chat` | a chat as Markdown, its current branch or every branch |
| `search` | chats and document pages, by words and by meaning |
| `read_page` | one page of a document |
| `read_document` | a whole document, every page marked, in parts |
| `list_roots` | the knowledge folders and how far reading them got |
| `ask` | send a message (new chat or existing) and wait for the reply; the exchange is saved |
| `get_settings` / `update_settings` | the settings, and a JSON merge-patch to change them |

API keys and tokens read as `"…"`; writing `"…"` back keeps the stored key.

```json
{ "mcpServers": { "kojiro": { "command": "kojiro", "args": ["mcp"] } } }
```

`kojiro claude install` adds it to Claude Code for you.
