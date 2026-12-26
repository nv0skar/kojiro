# Terminal integration

Kojiro uses what modern terminals offer, and degrades quietly where they don't.

| Feature | How | Where |
|---|---|---|
| Window title | OSC 2: the open chat's title | TUI |
| Clickable links | OSC 8: links in replies, file paths of tool calls | TUI |
| Clipboard | OSC 52: copying works over ssh too | TUI |
| Notifications | OSC 9: a long reply finished | TUI |
| Images | OSC 1337: display formulas typeset, image attachments | `kojiro show` |
| ⌘ shortcuts | the kitty keyboard protocol | TUI |

Inline images are on in WezTerm, iTerm2, Warp, VS Code and Konsole; `KOJIRO_INLINE_IMAGES=0|1` overrides the detection. The full-screen TUI keeps math as Unicode: its redraws would race images placed beside them.

## WezTerm

⌘ reaches a terminal program only through the kitty keyboard protocol (`enable_kitty_keyboard = true`). Two bindings send the shortcuts WezTerm keeps to itself:

```lua
{ key = 'l', mods = 'SUPER|SHIFT', action = act.SendString '\x1b[108;10u' },  -- command palette
{ key = 'o', mods = 'SUPER', action = act.SendString '\x1b[111;9u' },         -- reasoning
```

A status-line handler can show a reply being written, from the kernel's `live.json` (it only reads the file):

```lua
wezterm.on('update-right-status', function(window, _)
    local f = io.open(wezterm.home_dir .. '/.local/share/kojiro/live.json', 'r')
    if not f then return window:set_right_status('') end
    local ok, live = pcall(wezterm.json_parse, f:read('*a'))
    f:close()
    if not ok or #live == 0 then return window:set_right_status('') end
    window:set_right_status(string.format('⏺ kojiro · %s · %ds ', live[1].title, os.time() - live[1].since))
end)
```
