# Troubleshooting and FAQ

## The kernel

**A client says the kernel didn't start.** Read `~/.local/share/kojiro/kernel.log`: a client appends the kernel's output there when it starts one. Run `kojiro kernel` in a terminal to see it live.

**Something still behaves like the old version after an upgrade.** The kernel keeps running across upgrades. `kojiro kernel stop`; the next client starts the new one.

**Two copies of my data / a test touched nothing.** The IPC services are named after the data folder, so `KOJIRO_DIR=/tmp/scratch kojiro` talks to its own kernel and never to the real one. That is also the way to try something without risking your history.

**The database grew.** Maintenance runs daily; `kojiro compact` runs it now (orphaned vectors, pages and page text, the write-ahead log, attachments no message uses). Deleting chats with `kojiro rm` reclaims their rows; `kojiro rm <chat> --msg <id>` prunes a branch.

## Agents

**"internal error on sending" only when the app is opened from Finder.** Apps launched from Finder get a minimal `PATH`. Kojiro adopts your login shell's `PATH` at startup; if the agent command still isn't found, give its absolute path in Settings › Providers.

**The agent can't write a file.** With **Sandbox** on, writes are allowed only in the working folder, temp folders and the agent's own config. Set the chat's working folder (`/folder`, chat menu › Working folder…, `kojiro cwd`) or turn the sandbox off for that provider. A chat without a folder uses a scratch folder under `$TMPDIR/kojiro-agent/`.

**A slash command answered with nothing, or `/usage` shows zero tokens.** Harness-local commands run inside the agent and report no usage over ACP. Their output goes to the Output panel (app) or over the thread (TUI), never into the conversation.

**Voice messages arrive as text.** Only agents that advertise audio input get audio; `claude-agent-acp` doesn't, so it gets the transcript.

**The agent forgot the conversation after switching branches.** Each branch tip has its own agent session. Switching to a branch without a live session primes a new one with the branch's transcript; the agent sees the history, but not its own scratch state from before.

## Search and documents

**Search finds only exact words.** Search by meaning needs the embedder (`embed.base`, by default `http://127.0.0.1:1233/v1`). When it's unreachable, search falls back to words, and new messages wait to be embedded until it's back.

**A reply didn't use my documents.** Check **Docs** is on (^D in the TUI, the Docs pill in the app). Passages farther than $0.70$ cosine distance from the question are left out on purpose; reference the document with `@` to include it regardless, or let the model call `read_document`.

**Scanned pages read as garbage or as nothing.** Without a vision engine (`vision.engine`) such pages fall back to their text layer and are marked. Set one, then `kojiro roots reread`.

**A file isn't being read.** Files are read only when asked for: `kojiro roots read <name> [path]`, **Read** in the Files panel, or `r` in the TUI's Files view. Files over `vision.max_mb` (50 MB) are skipped.

## Claude Code

**My Claude Code sessions don't appear.** They're imported from `~/.claude/projects` as they're written. If `review_found` is on, they wait in the Found panel or the TUI's Harnesses view. `kojiro import --scan` imports everything found now.

**A resumed session shows up twice.** It shouldn't: sessions sharing message ids are folded into one chat as branches. If one slipped through, `kojiro rm` the duplicate; a rescan won't bring it back.

**I want Claude Code to stop seeing Kojiro.** `kojiro claude uninstall` removes exactly the MCP server and the hooks `install` added.

## macOS and Linux

**macOS says the app can't be opened.** Release builds aren't signed. Open it once from System Settings › Privacy & Security › Open Anyway, or `xattr -dr com.apple.quarantine /Applications/Kojiro.app`.

**⌘ shortcuts do nothing in the TUI.** ⌘ reaches a terminal program only through the kitty keyboard protocol; in WezTerm set `enable_kitty_keyboard = true` (see [Terminal](./terminal)). Every ⌘ shortcut also has a Ctrl or plain-key alternative.

**Dictation never asks for the microphone.** macOS asks once per app; if it was denied, allow Kojiro in System Settings › Privacy & Security › Microphone and Speech Recognition.

## FAQ

**Where is my data?** `~/.local/share/kojiro` on every desktop platform (see [the kernel](./kernel#files)). `kojiro export --json <file>` is a lossless backup.

**Does anything leave my machine?** What you send to your providers, embeddings if `embed.base` is remote, pages sent to a remote vision engine, memories sent to the memory store, and the database if sync is on. Nothing else.

**Can I use it without Claude Code or Octobrain?** Yes. Any OpenAI-compatible endpoint works on its own; the distiller is off until configured, and its store can be a Markdown folder or nothing.

**Why a native app instead of a web UI?** Speed on long conversations, and access to the machine (agents, files, the terminal). The trade-offs are in [Design](../start/design).
