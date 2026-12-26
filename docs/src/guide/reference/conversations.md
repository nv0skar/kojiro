# Conversations

## Trees, not lists

Every message points to its parent, and a chat has a _head_: the message on screen. The thread you see is the path from the head to the root. Editing a message or retrying a reply creates a sibling branch instead of overwriting; the arrows under a message move between siblings, and the side pane's **Tree** shows them all as a graph.

**Branch from here** moves the head back to a message: your next message continues from it, in the same chat. **Fork** copies the conversation up to a message into a new chat.

## References

`@` in the prompt opens a list of chats and indexed documents. The pick becomes a chip; the kernel attaches its text to the message (a chat's transcript, a document's pages), and the reply lists everything that went into its context, passages found by meaning included.

## Rendering

- **Math**: `$…$` and `$$…$$`, typeset with `latex-rust`.
- **Code**: tree-sitter highlighting for about twenty languages.
- **Previews**: HTML, SVG and Mermaid blocks open in a webview beside the chat; inline HTML applets can be used in place.
- **Command output** (`/context`, `/usage`…) is shown structured: fields, bars, tables.

## Search

The kernel embeds every message locally and stores the vectors in Turso. A search runs a word match and a vector scan and fuses the rankings; each hit says whether the words (`=`), the meaning (`≈`) or both (`≡`) matched.

## Import and export

Markdown (front matter, then `## User` / `## Assistant`) and lossless JSON. Imported chats get deterministic ids, so importing twice merges instead of duplicating.

```sh
kojiro import ~/notes/chats
kojiro export --json ~/backup
```
