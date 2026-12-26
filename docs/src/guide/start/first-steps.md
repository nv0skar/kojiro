# First steps

## Add a provider

Open **Settings › Providers** (⌘,) and add one:

- **OpenAI-compatible**: a base URL, a key and a model. Local servers (llama.cpp, mlx, vLLM, LM Studio) work the same way.
- **ACP agent**: a command, such as `claude-agent-acp` or `octomind acp`. Kojiro spawns it once and keeps it alive across chats; turn on **Sandbox** to confine its file writes to its working folder.
- **ACP over WebSocket**: an agent running elsewhere, behind `kojiro bridge`.

From the terminal, `kojiro settings edit` opens the same settings in `$EDITOR`.

## Chat

Type in the prompt bar and press Enter. While a reply streams you see the model's reasoning, and for agents every tool call where it happens, with its input and output. Hover a message for its actions (copy, reply, edit or retry as a new branch, fork); right-click quotes the selection in a reply.

- `/` lists the agent's commands (or your skills) and Kojiro's own, such as `/diff`.
- `@` references another chat or one of your documents: its text goes with the message.

## Add your documents

Open the side pane's **Files** and press **+** to add a folder (or `kojiro roots add <name> <path>`). Files are listed, not read: right-click a file or folder › **Read** to have it transcribed and embedded. With **Docs** on in the prompt bar, the closest passages go with each question and the reply cites them as `[n]`.

## Bring your Claude Code sessions

Your Claude Code and octomind sessions are imported as they are written, in a section of their own in the sidebar. To give Claude Code access to Kojiro (your history, your documents) and have it remember earlier sessions about a folder:

```sh
kojiro claude install
```
