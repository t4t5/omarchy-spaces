# Keys

Spaces binds no keys by itself. Bind the ones you want in `~/.config/hypr/bindings.lua`. The [README](../../README.md#install) has the recommended ones to start from:

```lua
if package.searchpath("hypr.omarchy-spaces", package.path) then
  local spaces = require("hypr.omarchy-spaces")

  spaces.bind_tab_keys()
  o.rebind("SUPER + B", "Show or hide spaces", spaces.toggle_sidebar())
  o.rebind("SUPER + RETURN", "Terminal", spaces.terminal())
end
```

The `if` skips them when Spaces isn't there, so that removing it gives you Omarchy's keys back. Put any others you want inside it too. These keys are free in Omarchy:

```lua
  o.rebind("SUPER + N", "New space", spaces.new_space())
  o.rebind("SUPER + SHIFT + J", "Next space", spaces.next_space())
  o.rebind("SUPER + SHIFT + K", "Previous space", spaces.prev_space())
```

`o.rebind` replaces whatever is on that key. To see what's taken:

```sh
omarchy menu keybindings --print
```

Bind these actions rather than `space` commands: they stay the same if the commands change.

## Spaces

| Action | Does |
|---|---|
| `spaces.toggle_sidebar()` | Expand or collapse the spaces sidebar |
| `spaces.toggle_rail()` | Hide the rail, so your windows reach the screen's edge, or show it again. The logo stays on the bar, and expanding still shows the whole sidebar |
| `spaces.find_space()` | Find a space: type to filter, Enter to switch, Escape to stop. Expands the sidebar for the search if it's collapsed |
| `spaces.next_space()` / `spaces.prev_space()` | Next / previous space, down and up the sidebar. They wrap around, with `home` at the top |
| `spaces.go_to_space(n)` | The space `n` places down the sidebar, `home` being 0. A key for a place with no space yet does nothing |
| `spaces.new_space()` | New space, with a terminal in the folder you are in (or what `[new_space]` says) |
| `spaces.close_space()` | Close the space you are in and its windows, going back to the space you were in before. Does nothing in `home` |
| `spaces.rename_space()` | Rename the space you are in: type over its name in the sidebar, Enter to keep it, Escape to stop. An empty name has it called after its folder again |

For a key per space, as `super+F1` for `home` and `super+F2` onwards for the spaces below it:

```lua
for n = 0, 9 do
  o.bind("SUPER + F" .. (n + 1), "Go to space " .. n, spaces.go_to_space(n))
end
```

## Tabs

| Action | Does |
|---|---|
| `spaces.new_tab()` | New tab, with a terminal in the space's folder (or what `[new_tab]` says) |
| `spaces.bind_tab_keys()` | Binds Omarchy's workspace keys to tabs, by itself: `super+1`–`0` to go to one, with `shift` to move the window there, with `shift+alt` to move it and stay where you are, and `super+tab` and `super+shift+tab` for the next and previous tab. For other keys, bind the actions below |
| `spaces.go_to_tab(n)` | Go to tab N, or past the last tab, to a new one after it |
| `spaces.next_tab()` / `spaces.prev_tab()` | Next / previous tab |
| `spaces.rename_tab()` | Name the tab you are on: type over its name on the bar, Enter to keep it, Escape to stop. An empty name has it called after its window again |
| `spaces.send_tab()` | Move the tab you are on to another space on the same host (any local space across local groups, or the same remote host), and go with it: type to filter the spaces, Enter to pick, Escape to stop. It starts on the space you left last |
| `spaces.send_tab("next")` / `spaces.send_tab("prev")` | Move the tab you are on to the next / previous space, or to one by name, and go with it |

## Windows

| Action | Does |
|---|---|
| `spaces.terminal()` | Terminal in the folder you are in; on an empty tab, the space's folder. If that fails, Omarchy's own |
| `spaces.move_window_to_tab(n)` | Move the window to tab N, or past the last tab, to a new one after it; with `false` after it, staying where you are |
| `spaces.send_window()` | Move the focused window to another space on the same host (any local space across local groups, or the same remote host; the one that had focus when the picker opened, even if focus moves to another meanwhile): type to filter, press `1`–`0` for instant pick, Enter to send (Shift+Enter silently), Escape to stop. Pass `(nil, false)` to send silently by default |
| `spaces.send_window("next")` / `spaces.send_window("prev")` | Send the window to the next / previous space, or to one by name, and go with it; with `false` after it, staying where you are |
| `spaces.bind_window_drop()` | Binds the release of Omarchy's window drag, `super`+left button, so that letting go of a window over a space on the same host in the sidebar (the rail too) sends it there, and you stay where you are; other spaces in the sidebar aren't drop targets. Elsewhere it's an ordinary drag. Pass other keys if you drag with others, as `spaces.bind_window_drop("SUPER + mouse:273")` |

In `home`, `go_to_tab` and `move_window_to_tab` behave exactly as Omarchy's workspace keys, so a new tab there opens empty.
