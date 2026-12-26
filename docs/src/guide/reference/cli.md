# CLI

Everything goes through the kernel; a chat is named by an id prefix or part of its title.

## Chats

```sh
kojiro chat "how do I…"              # a new chat (in the repository you're in)
kojiro chat -c "picard" "and now?"   # continue one
kojiro ls -q fixed point             # search titles and messages
kojiro show <chat> [--tree|--ids]    # Markdown; formulas and images drawn in capable terminals
kojiro retry | stop | pin | rename | mv | fork | rm
kojiro rm <chat> --msg <id>          # a message and what followed it
```

## Data

```sh
kojiro search "…"
kojiro import <paths> [--scan] | export [--json] <dir>
kojiro roots …                       # knowledge folders
kojiro distill [<chat>] [--stats]
kojiro sync | compact
```

## Setup

```sh
kojiro settings get [/pointer] | set '<merge-patch>' | edit
kojiro providers [--use <name>]
kojiro agent [--mode <m>] [--set option=value]
kojiro claude install | uninstall | resume
kojiro kernel [status|stop] | bridge | mcp
kojiro shell-init fish|zsh|bash | completions <shell>
```
