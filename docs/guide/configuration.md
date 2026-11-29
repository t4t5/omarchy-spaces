# Configuration

Spaces works without a config. To change something, make `~/.config/omarchy-spaces/config.toml`, with only the settings you want. These are all of them, as they are by default:

```toml
[restore]
auto = true       # open your spaces again after you log out or restart; `space restore` always does
agents = true     # with the agents' conversations that were in their terminals
browsers = true   # with your browser's windows; false also stops saving the pages you have open

[tabs]
style = "browser"  # "omarchy": tabs keep their numbers, 1-5 always shown, as Omarchy's workspaces do

[sounds]
enabled = false   # play a sound when an agent starts waiting for you, or finishes while you aren't looking
# done = "~/ding.oga"      # your own sounds, in place of the ones it comes with;
# waiting = "~/dong.oga"   # a relative path is from the config's folder
```

Changes count at once. A setting Spaces doesn't know gets a warning, and the others still count.

See [Restoring your spaces](restore.md) and [Agent status](agent-status.md) for what these do.

## Tabs

`[tabs] style` is `browser` (the default) or `omarchy`. A browser's tabs are numbered 1, 2, 3, … again as one ends, and a number past the last goes to a new tab after it. Omarchy's keep their numbers, always show 1–5 on the bar (an empty one faded) and go to exactly the number you ask for. [Spaces and tabs](spaces-and-tabs.md#tabs) has the details. A value that is neither gets a warning, and is read as `browser`. Edit the file and it counts within a moment while `space watch` runs (the plugin runs it), and otherwise from the next `space` command: it notes the style where Hyprland's keys read it. Going back to `browser` closes the gaps the other style left.

## Terminal

Spaces opens the terminal you chose in Omarchy (`omarchy default terminal`).

Each Ghostty window gets a process of its own: from one process, Hyprland couldn't open it on the tab it's for. Other terminals have to open a process per window too, so use `foot` rather than `footclient`.
