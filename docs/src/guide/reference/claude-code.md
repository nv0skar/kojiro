# Claude Code

## Sessions come in by themselves

Kojiro watches `~/.claude/projects` (and octomind's sessions) and imports each session as it is written, patching it as it grows. Imported sessions sit in a section of their own in the sidebar and the TUI's list; running ones pulse. A resumed or forked session is folded into the same chat as a branch. Kojiro's own agent sessions are never imported back.

## Kojiro as Claude Code's memory

```sh
kojiro claude install      # kojiro claude uninstall takes it back out
```

This adds Kojiro's MCP server to every project and two hooks:

- **SessionStart** tells a new session which earlier conversations were about its folder (Kojiro chats and Claude Code sessions), with their ids, and how to read them.
- **SessionEnd** imports the session at once.

## Continue in Claude Code

Any chat continues in Claude Code, in its working folder or another one: `kojiro claude resume <chat> [--in <folder>]`, the chat menu › Continue in Claude Code, or `/claude` in the TUI. A Kojiro chat is written as a Claude Code transcript in that folder, and what Claude Code adds comes back into the same chat.
