# Knowledge folders

Kojiro indexes folders **in place**: it keeps references, metadata, one Markdown transcription per page and embeddings, never copies of the files.

## Reading on demand

A new folder's files are listed (size, page count) and nothing is read until you ask: **Read** in the Files panel, `kojiro roots read`, or `r` in the TUI's Files view. Reading triages every PDF page:

- a usable **text layer** is read as text;
- **scans**, pages set in **TeX math fonts** and pages dominated by a **figure** are rendered and transcribed by a vision model (OpenAI-compatible or an ACP agent).

Any page can still be opened before it is read (through `@` or the MCP tools): its text layer is used on the spot, and the document is queued for a proper reading.

## Citations

With **Docs** on, the passages closest to the question go with it and the reply cites them as `[n]`; a citation opens the page beside its transcription. Passages must be within a cosine distance of $0.70$ of the question, so greetings don't pull in documents.

## Whole documents

When passages or a summary aren't enough, a model can read a document whole through the MCP tool `read_document`, every page marked, in parts of about 20k tokens.

## Commands

```sh
kojiro roots add papers ~/papers   # list its files (--all reads everything)
kojiro roots files papers          # what is read (● read, ◐ reading, ○ not asked for)
kojiro roots read papers algebra/  # read a file or a folder
kojiro roots mv papers library     # rename
kojiro roots rm papers             # forget what was read; the files stay
```
