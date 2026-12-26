# Memory and the distiller

## The distiller

When a chat goes quiet, the distiller reads what is new since its last pass and keeps what is worth keeping, in the literature's terms memory _extraction_ and _update_ ([Mem0](https://arxiv.org/abs/2504.19413)):

1. A cheap model extracts candidate items: decisions, preferences, facts, confirmed lessons (memories), and reusable knowledge (notes). It keeps what the user stated or decided, never unconfirmed suggestions, secrets or inferences.
2. Each item is compared with the closest ones kept before; the model adds it, merges it into one, forgets one it contradicts, or skips it.

It is off until an engine is set (**Settings › Distiller**): an OpenAI-compatible model or an ACP agent. Each chat can follow the distiller, always be distilled, or never (chat menu › Distillation, `/distill`, `kojiro distill --mode`). The log and stats are in the same settings section, the TUI's Kernel view and `kojiro distill --stats`.

## Memory stores

Kojiro keeps every memory itself; a store only receives adds, updates and forgets, so it is pluggable (**Settings › Distiller › Memory store**):

| Store | Does |
|---|---|
| Octobrain | `octobrain memory memorize / update / forget` |
| Markdown folder | one `.md` per memory, with front matter |
| Command | any program: one JSON request on stdin, one JSON reply on stdout |
| kojiro only | memories stay in Kojiro |

The command protocol:

```json
{"op": "add", "title": "…", "content": "…", "kind": "decision", "importance": 0.7, "tags": ["kojiro"]}
{"op": "update", "id": "…", "title": "…", "content": "…"}
{"op": "forget", "id": "…"}
```

An `add` answers `{"id": "…"}`; a failure is a non-zero exit with the reason on stderr.

Deleting a chat forgets the memories only it held (merged ones stay).
