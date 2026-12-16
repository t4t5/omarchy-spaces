# Configuration

Spaces works without a config. To change something, make `~/.config/omarchy-spaces/config.toml`, with only the settings you want. These are all of them, as they are by default:

```toml
[terminal]
# wrapper = ["space", "rex", "shell"] # a command your shell runs through in new terminals

[restore]
enabled = true    # open your spaces again after you log out or restart
# the programs opened again in the terminals that were running them, without
# what they were given; a list of your own takes the place of this one
programs = ["nvim", "vim", "hx", "lazygit", "lazydocker", "btop", "htop", "top", "yazi"]

[sounds]
enabled = false   # play a sound when an agent starts waiting for you, or finishes while you aren't looking
# done = "~/ding.oga"      # your own sounds, in place of the ones it comes with;
# waiting = "~/dong.oga"   # a relative path is from the config's folder

# [new_space]
# command = "..."   # what a new space opens with, in place of its terminal; see below

# [new_tab]
# command = "..."   # the same for a new tab

# [[menu.space]]
# label = "Open folder"
# icon = "󰉋"        # optional, a glyph or emoji
# when = "!meta.group" # optional, show only when a space metadata condition holds
# command = "xdg-open \"$SPACE_DIR\""

# [[menu.tab]]
# label = "Open terminal here"
# command = "space terminal -s \"$SPACE_ID\""

[monitors]
independent = false   # give each monitor a space of its own instead of switching them together
ignore = []           # monitors left out of Spaces, by connector name (e.g. ["eDP-1"])
```

Changes count at once. A setting Spaces doesn't know gets a warning, and the others still count.

See [Restoring your spaces](restore.md) and [Agent status](agent-status.md) for what these do.

## What a new space or tab opens with

A new space opens with a terminal in its folder, and so does a new tab. To open something else, give the command to run in `[new_space]` and `[new_tab]`:

```toml
[new_space]
command = "space terminal -- claude"
# command = ""                                              # an empty space
# command = "uwsm-app -- folio \"$SPACE_DIR\" & space terminal -- claude"
# command = "~/.config/omarchy-spaces/new-space.sh"         # a layout for each project

[new_tab]
command = "~/.config/omarchy-spaces/new-tab.sh"
```

Spaces goes to the new space or tab first, then runs the command with `sh -c`, on its own, so that the key you pressed isn't held up by it. It runs in the space's folder with these set:

- `SPACE_ID`: the space, as `space ls` shows it
- `SPACE_DIR`: the folder it opens in: the one given to `space new [dir]` or `space tab new --dir`, else the space's folder (`SPACES_DIR`, which Spaces sets for every terminal it opens, is the same folder here)
- `SPACE_TAB`: the new tab's id, such as `s1:2`

Hyprland runs the command, and places the windows that it starts itself on the new space or tab, even if you have gone elsewhere by the time they open. One that is started by another program, as `uwsm-app` and systemd do, opens wherever you are then. The command can be made of the other `space` commands, such as `space terminal`, `space tab new` and `space meta set`. `""` runs nothing and leaves the space or tab empty. An empty space stays until you close it; an empty tab stays for as long as you are on it, and goes when you leave without opening a window in it.

A setting you leave out keeps the terminal. A command of your own, as in `space new -- htop`, wins over the setting, and so does `--silent`: a space or tab with no window in it can't be opened in the background. Home's tabs stay as they are, empty.

## Custom menu entries

To add your own entries to a space's right-click menu in the sidebar or a tab's on the bar, list them under `[[menu.space]]` and `[[menu.tab]]`:

```toml
[[menu.space]]
label = "Open folder"
icon = "󰉋" # optional, a glyph or emoji
when = "!meta.group" # optional, show only on local spaces
command = "xdg-open \"$SPACE_DIR\""

[[menu.tab]]
label = "Open terminal here"
command = "space terminal -s \"$SPACE_ID\""
```

Entries show after the built-in ones, above the separator before **Close**, in the order given. `home` keeps having no menu. Changes count at once, and an entry missing `label` or `command` (or with an invalid `when`) gets a warning and is skipped.

Set `when` to show an entry only on some spaces, by their [metadata](cli.md#data-of-your-own). It takes one of four forms, and nothing more:

- `meta.<key>`: the key is set, and isn't `false`, `0`, `""` or `null`
- `!meta.<key>`: it isn't
- `meta.<key>=<value>`: its value, as text, is `<value>`
- `!meta.<key>=<value>`: its value isn't `<value>`

A dotted key is looked up as it's written first (`meta.herdr.machine`), then through nested objects (`meta.git.dirty`). In a tab's menu, it's the metadata of the tab's space. For a condition these can't say, have a script on `space events` set a key of its own, and test that.

Picking an entry closes the menu and runs its command with `sh -c`, on its own, with these set:

- `SPACE_ID`: the space, as `space ls` shows it
- `SPACE_DIR`: the space's folder, or `$HOME` when it has none. A remote space's is its path on that machine
- `SPACE_TAB`: the tab's id, such as `s1:2` (tab menu only)

The command runs in `SPACE_DIR`, or in `$HOME` for a remote space or a folder that's gone.

[`examples/space-worktree`](../../examples/space-worktree) uses them for git worktrees, on spaces here and on remote hosts.

## Terminal

Spaces opens the terminal you chose in Omarchy (`omarchy default terminal`).

Each Ghostty window gets a process of its own: from one process, Hyprland couldn't open it on the tab it's for. Other terminals have to open a process per window too, so use `foot` rather than `footclient`.

`wrapper` is a command your shell runs through in the terminals Spaces opens, not ones from Walker or Omarchy's launchers, such as a session provider or `["ssh", "-t", "hal-1"]`. For a plain terminal it gets no arguments and starts your shell its own way; to run a command in that shell, such as an agent coming back after a restart, Spaces adds `-- <command...>`. Your shell itself is still `$SHELL`. If the program isn't there, new terminals warn and open your shell. For [Rex](https://superlogical.com), the session provider comes with `space`: see [Rex](rex.md).
