# Introduction

## What is Kojiro?

_Kojiro_ is a chat client for language models and coding agents, written in Rust. It looks and feels like an IDE rather than a website, and it talks to three kinds of backends:

- any **OpenAI-compatible endpoint**, image generation included;
- any **coding agent that speaks the [Agent Client Protocol](https://agentclientprotocol.com)** (ACP), such as Claude Code through `claude-agent-acp`, or octomind, run locally or reached over a WebSocket;
- **MCP servers**, whose tools it gives the models it drives.

It renders math, previews HTML, SVG and Mermaid inline, keeps conversations as trees, indexes your documents and cites them, and distills what is worth remembering. Everything is stored locally in a [Turso](https://turso.tech) database, optionally synced.

## One kernel, many faces

A single process, the **kernel**, owns the database. It runs turns (a reply finishes even if you close the window), watches your Claude Code and octomind sessions, embeds messages for search, reads documents and runs the distiller. Everything else is a client:

- the **desktop app** (macOS, Linux), with phone and tablet layouts;
- the **terminal UI**, in the spirit of Claude Code;
- the **CLI** (`kojiro`), for scripts and quick questions;
- the **MCP server** (`kojiro mcp`), for Claude Code, Zed or any other host.

> The kernel starts on its own the first time a client needs it, and keeps running.

## Where to go next

- [Design](./design): what this architecture buys and what it costs, against web clients, Claude Code alone and self-hosted servers.
- [Installation](./installation): the app, the CLI, and starting the kernel at login.
- [First steps](./first-steps): a provider, a first chat, your documents.
- The [reference](../reference/kernel) covers every part in depth; [Troubleshooting](../reference/troubleshooting) answers the common problems.
