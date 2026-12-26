# Providers and agents

## OpenAI-compatible

A base URL, a key and a model, with optional temperature, max tokens, extra request JSON and an image model. On top of the raw API Kojiro adds:

- **System prompts** from a file, or a folder of `*.md` presets picked from the prompt bar.
- **Skills** from a folder (`<skill>/SKILL.md`), offered through a `load_skill` tool and as `/` commands.
- **MCP tools** from the servers listed in settings.
- **Reasoning effort** and **image generation** toggles.

## ACP agents

Kojiro spawns an agent once and keeps it alive across chats. It shows what the agent advertises (modes, config options such as model and effort, slash commands) as native controls; **Settings › Providers** sets the defaults new sessions start with.

- **One session per branch.** Continuing a branch reuses its session; switching to a branch without one primes a fresh session with that branch's transcript.
- **Steps.** Tool calls and plans are recorded with each reply: kind, title, status, input, output and the file touched, shown where they were issued.
- **Slash commands** run in a fork of the branch's session, so a harness command's output (`/usage`, `/context`) never reaches the conversation. A command that makes the model work, such as a skill, becomes a message of the chat.
- **Sandbox.** With **Sandbox** on, the agent runs under macOS `sandbox-exec` (bubblewrap on Linux): writes only in its working folder, temp and its own config; reads and network allowed.
- **Working folders.** Each chat can have its own (chat menu › Working folder…, `/folder`, `kojiro cwd`); a blank one is the provider's scratch folder.
- **Voice.** Agents that advertise audio input get voice messages as audio, with a transcript as the text; others get dictation.

## ACP over WebSocket

`kojiro bridge` serves a stdio agent over WebSocket (a bearer or query token, one agent process per connection). Add it in Kojiro as an **ACP · WebSocket** provider with its URL and token.
