# Omarchy Spaces

<img src="assets/screenshot.png" width="627" alt="A sidebar listing your spaces, beside the tabs of the open one">

<!-- TODO: replace the screenshot above with the GitHub user-attachments URL for hero-cropped.mp4 -->

Project-based spaces and tabs for your whole Omarchy desktop.

Inspired by multiplexers like [Herdr](https://herdr.dev) and [Rex](https://superlogical.com), Spaces gives every project its own set of Hyprland workspaces — terminals, browsers, editors, and remote machines side by side. It tracks coding agents across projects, restores your setup after a reboot, and bends to whatever workflow you want.

For the thinking behind it, see [Apps are the wrong abstraction](https://t4t5.com/apps-are-the-wrong-abstraction/).

## Install

You need Omarchy 4.5 or newer.

**1. Add the plugin.** Choose "Left" (the default) when it asks where to put it. This replaces the built-in `omarchy.menu` and `omarchy.workspaces` components with `com.t4t5.spaces`.

```sh
omarchy plugin add https://github.com/t4t5/omarchy-spaces.git --enable
```

When it first starts, the plugin downloads the `space` command into `~/.local/bin`, along with the `space-rex` and `space-herdr` session providers.

**2. Add the basic key bindings** to the end of `~/.config/hypr/bindings.lua`:

```lua
if package.searchpath("hypr.omarchy-spaces", package.path) then
  local spaces = require("hypr.omarchy-spaces")

  spaces.bind_tab_keys()
  o.rebind("SUPER + B", "Show or hide spaces", spaces.toggle_sidebar())
  o.rebind("SUPER + RETURN", "Terminal", spaces.terminal())
end
```

Using `spaces.terminal()` opens new terminals through `space shell`, so [agent status](docs/guide/agent-status.md) works across workspaces in every terminal. For more bindings — switching spaces, fuzzy search, or dragging windows onto spaces — see [Keys](docs/guide/keys.md).

## The basics

Press <kbd>Super</kbd> <kbd>B</kbd> to expand the sidebar, or leave it collapsed as a slim rail down the left edge of your screen (you can hide the rail completely, too). Click **New space** to open a project space in the folder you're in, and use <kbd>Super</kbd> <kbd>1</kbd>–<kbd>0</kbd> to jump between its tabs.

- **Organize visually.** Drag tabs along the bar to reorder them, drag windows straight onto a space in the sidebar, or right-click any space to give it a Nerd Font glyph, emoji, or image logo.
- **Track agents across projects.** Claude Code, Codex CLI, Antigravity CLI, Grok Build, and anything speaking OSC 7501 show a status dot right on their tab and space badge — yellow while working, red when waiting for you, green when finished while you were elsewhere.
- **Pick up after a reboot.** Log out or restart and your spaces, splits, terminals, browsers, desktop apps, and agent conversations come right back.

## Examples

Spaces stays minimal out of the box, and almost everything can be extended with a few lines of config, a small script, or a QML widget. Installing Spaces also links an [agent skill](skills/omarchy-spaces/SKILL.md) for Claude Code, Gemini/Antigravity, and other coding agents — so if you don't want to hand-edit JSON or QML, you can just ask your agent to set any of these up for you.

### App icons and custom tab numerals

Customize the tab bar in `~/.config/omarchy/shell.json` — swap tab numbers for kanji, hide tab labels, or show each tab's open apps as icons using [`examples/tab-icons`](examples/tab-icons). You can also replace the entire tab bar with your own QML widget.

```json
{
  "id": "com.t4t5.spaces",
  "tabs": {
    "numerals": ["一", "二", "三", "四", "五", "六", "七", "八", "九", "十"],
    "labels": false,
    "widgets": [{ "id": "tab-icons", "type": "qml" }]
  }
}
```

<img src="assets/example-tabs.png" width="700" alt="Omarchy Spaces bar customized with kanji numerals and stacked app icons inside each tab">

See [Customizing the tabs](docs/guide/sidebar.md#customizing-the-tabs) and [`examples/tab-icons`](examples/tab-icons).

### Customize the sidebar

Change the sidebar's width, reorder or hide its built-in parts, add your own QML panels, or show live info underneath each space — like its current git branch and dirty indicator with [`examples/space-git`](examples/space-git).

```json
{
  "id": "com.t4t5.spaces",
  "sidebar": {
    "width": 240,
    "space": {
      "widgets": [{ "id": "space-git", "type": "qml" }]
    }
  }
}
```

<img src="assets/example-sidebar-git.png" width="700" alt="Expanded Spaces sidebar showing git branches and dirty indicators under each space">

See [Customizing the sidebar](docs/guide/sidebar.md#customizing-the-sidebar) and [`examples/space-git`](examples/space-git).

### Agent sounds and custom status

Turn on subtle sounds when an agent finishes in another space or stops to ask for permission:

```toml
# ~/.config/omarchy-spaces/config.toml
[sounds]
enabled = true
```

Your own scripts and long-running jobs can report into the exact same dots and sounds, too:

```sh
space status set working
# ...do work...
space status set done
```

See [Agent status](docs/guide/agent-status.md).

### Custom startup layouts

By default, a new space or tab opens a terminal in your folder. Point `[new_space]` or `[new_tab]` at a command or script to open your agent, editor, or a per-project layout automatically.

```toml
# ~/.config/omarchy-spaces/config.toml
[new_space]
command = "space terminal -- claude"
```

See [What a new space or tab opens with](docs/guide/configuration.md#what-a-new-space-or-tab-opens-with).

### Follow your terminals on your phone with Rex

Hook Spaces up to [Rex](https://superlogical.com) and every terminal you open in a space also lives in a persistent Rex session. Pick up a running agent from your phone over Tailscale and keep going where you left off.

```toml
# ~/.config/omarchy-spaces/config.toml
[terminal]
wrapper = ["space", "rex", "shell"]
```

```sh
systemctl --user enable --now space-rex
```

<!-- TODO: paste GitHub user-attachments URL for omarchy-spaces-rex.mp4 here -->

See the full [Rex guide](docs/guide/rex.md) for Tailscale setup and pairing.

### Sync spaces and tabs with Herdr

Prefer [Herdr](https://herdr.dev)? Every terminal, tab, and split stays synced both ways with `herdr-core` and shows up in the Herdr app under the same spaces.

```toml
# ~/.config/omarchy-spaces/config.toml
[terminal]
wrapper = ["space", "herdr", "shell"]
```

```sh
systemctl --user enable --now space-herdr
```

See the full [Herdr guide](docs/guide/herdr.md).

### Remote machines in your sidebar

Connect to a VPS, home server, or Mac over SSH:

```sh
space rex host add hal-1
# or with Herdr:
space herdr machine add --install vps
```

Each remote machine shows up as a collapsible group in the sidebar with an online indicator and a **+** button. Opening new tabs or splits inside a remote space runs on that machine automatically, right beside your local browser and editors.

<img src="assets/example-remote-hosts.png" width="700" alt="Expanded Spaces sidebar showing local spaces under This computer and remote spaces under a collapsible hal-1 host group">

### Custom right-click menus and nested worktrees

Add your own entries to space and tab right-click menus, shown only when a space's metadata matches. With [`examples/space-worktree`](examples/space-worktree) and [`examples/space-git`](examples/space-git), you can spin up and clean up git worktrees straight from a space's menu — each worktree opens in its own space nested under the repository, both locally and on remote Rex or Herdr hosts.

```toml
# ~/.config/omarchy-spaces/config.toml
[[menu.space]]
label = "New worktree…"
icon = "󰘬"
when = "meta.git"
command = "space-worktree"
```

<img src="assets/example-worktrees.png" width="700" alt="Spaces sidebar showing a worktree space nested under omarchy-spaces with a custom New worktree right-click menu entry">

See [Custom menu entries](docs/guide/configuration.md#custom-menu-entries) and [`examples/space-worktree`](examples/space-worktree).

### Script it yourself

Everything in Spaces is exposed through `space ls --json`, `space events`, `space meta`, and `space window`. For example, [`examples/space-find-window`](examples/space-find-window) builds a fuzzy window finder across all spaces in under 30 lines of shell.

```sh
space ls --json
space events --type status.changed,space.focused
```

See the [Command line](docs/guide/cli.md) reference and [`examples/space-find-window`](examples/space-find-window).

## Docs

For every setting, keybinding, CLI command, and widget API, see the [docs](docs/README.md) and the [examples](examples).

## Uninstall

```sh
omarchy plugin remove com.t4t5.spaces
```

Your windows, bar and keys go back to how they were.
