# Omarchy Spaces

<img src="assets/screenshot.png" width="627" alt="A sidebar listing your spaces, beside the tabs of the open one">

<!-- TODO: replace the screenshot above with the GitHub user-attachments URL for hero-cropped.mp4 -->

Inspired by multiplexer apps like Rex and Herdr, but for your whole desktop:

- Every project gets its own **space**
- Every space has its own **tabs** (Hyprland workspaces)
- Keeps track of **agent status** across projects
- Spaces are **restored** after a reboot

Read about the thinking behind this in *[Apps are the wrong abstraction](https://t4t5.com/apps-are-the-wrong-abstraction/)*.

## Install

You need Omarchy 4.5 or newer.

**1. Install the plugin.** Choose "Left" (the default) when it asks where to put it. This replaces the built-in `omarchy.menu` and `omarchy.workspaces` components with `com.t4t5.spaces`.

```sh
omarchy plugin add https://github.com/t4t5/omarchy-spaces.git --enable
```

When it first starts, the plugin also downloads the `space` command into `~/.local/bin`.

**2. Add the mimimal key bindings** to `~/.config/hypr/bindings.lua`:

```lua
if package.searchpath("hypr.omarchy-spaces", package.path) then
  local spaces = require("hypr.omarchy-spaces")

  spaces.bind_tab_keys()
  o.rebind("SUPER + B", "Show or hide spaces", spaces.toggle_sidebar())
  o.rebind("SUPER + RETURN", "Terminal", spaces.terminal())
end
```

Using `spaces.terminal()` opens new terminals through `space shell`, so that [agent status](docs/guide/agent-status.md) works across workspaces in every terminal.

To see what other key bindings are available, see the [Keys docs](docs/guide/keys.md).

## The basics

- Press <kbd>Super</kbd> <kbd>B</kbd> to toggle the sidebar.
- Click **New space** to create a new space for your project.
- Use <kbd>Super</kbd> <kbd>1</kbd>–<kbd>0</kbd> to jump between its tabs.

## Customisations

Omarchy Spaces stays pretty minimal out of the box, but almost everything can be extended with a few lines of config, a small script, or a QML widget.

It also adds an [agent skill](skills/omarchy-spaces/SKILL.md) to your machine, so if there's a feature you want, you can probably ask your agent to build it for you.

### Tab bar appearance

Customise the tab bar in `~/.config/omarchy/shell.json`.

In the example below, we swap the default numbers for Japanese kanji numerals, hide the tab labels, and show each tab's open apps as icons (see [`examples/tab-icons`](examples/tab-icons)):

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

<img src="assets/example-tabs.png" width="700" alt="Omarchy Spaces bar customised with kanji numerals and stacked app icons inside each tab">

You can also replace the entire tab bar with your own QML widget. See [Customising the tabs](docs/guide/sidebar.md#customizing-the-tabs).

### Customise the sidebar

You can add new components and fully customise the layout of the sidebar.

In the example below we show the current git status for each space (using [`examples/space-git`](examples/space-git)):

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

See [Customising the sidebar](docs/guide/sidebar.md#customizing-the-sidebar).

### Agent status

Omarchy Spaces shows a glowing indicator next to your spaces and tabs so that you can see which coding agents are working, done, or need attention.

Claude Code, Codex, Antigravity and Grok work out of the box. Any other agent or tool that speaks [OSC 7501](https://www.superlogical.com/rex/docs/build/program-status) (like Pi or OpenCode) works too, as long as it runs in a terminal opened with the `spaces.terminal()` binding above.

See [Agent status](docs/guide/agent-status.md).

### Custom startup layouts

By default:
- a new space opens a terminal in `$HOME`
- a new tab opens a terminal in its project's folder

Add a custom command to `[new_space]` or `[new_tab]` if you want to change the default behaviour (for example automatically opening an agent, an editor, or multiple apps with a custom layout for each project).

```toml
# ~/.config/omarchy-spaces/config.toml
[new_space]
command = "space terminal -- claude"
```

See [What a new space or tab opens with](docs/guide/configuration.md#what-a-new-space-or-tab-opens-with).

### Sync with Rex

You can connect Omarchy Spaces to [Rex](https://superlogical.com) so that every terminal you open lives in a persistent Rex session.

Use the [Rex iOS app](https://apps.apple.com/us/app/rex-by-superlogical/id6813649254) to pick up a running agent from your phone, and keep going where you left off.

<!-- TODO: paste GitHub user-attachments URL for omarchy-spaces-rex.mp4 here -->

```toml
# ~/.config/omarchy-spaces/config.toml
[terminal]
wrapper = ["space", "rex", "shell"]
```

```sh
systemctl --user enable --now space-rex
```

See the full [Rex guide](docs/guide/rex.md) for Tailscale setup and pairing.

### Sync with Herdr

[Herdr](https://herdr.dev) works similarly to Rex: wrap your terminals in it, then pick up your sessions on your phone using the [Herdr mobile app](https://herdr.dev/mobile/).

```toml
# ~/.config/omarchy-spaces/config.toml
[terminal]
wrapper = ["space", "herdr", "shell"]
```

```sh
systemctl --user enable --now space-herdr
```

See the full [Herdr guide](docs/guide/herdr.md).

### Remote machines

Connect to your homelab or VPS over SSH by clicking the "Add machine" button in the
bottom-right corner of the sidebar. You can also run:

```sh
# Using Rex as a session backend:
space rex host add hal-1

# or using Herdr:
space herdr machine add --install vps
```

Each remote machine shows up in the sidebar:

<img src="assets/example-remote-hosts.png" width="700" alt="Expanded Spaces sidebar showing local spaces under This computer and remote spaces under a collapsible hal-1 host group">

### Custom menus

Add your own entries to your space's menus.

The example below uses [`examples/space-worktree`](examples/space-worktree) and [`examples/space-git`](examples/space-git) to make it easy to spin up a new worktree for any project:

```toml
# ~/.config/omarchy-spaces/config.toml
[[menu.space]]
label = "New worktree…"
icon = "󰘬"
when = "meta.git"
command = "space-worktree"
```

<img src="assets/example-worktrees.png" width="700" alt="Spaces sidebar showing a worktree space nested under owly with a custom New worktree right-click menu entry">

See [Custom menu entries](docs/guide/configuration.md#custom-menu-entries) and [`examples/space-worktree`](examples/space-worktree).

### Script it yourself

Everything in Omarchy Spaces is exposed through the [space CLI]((docs/guide/cli.md)). You can write scripts and agent skills to automate the handling of spaces, tabs, and windows.

For example, [`examples/space-find-window`](examples/space-find-window) builds a simple fuzzy window finder for all your spaces:

```sh
space ls --json
space events --type status.changed,space.focused
```

## Docs

For more customisations, configurations, and examples, see the [docs](docs/README.md) and [examples](examples).

## Uninstall

```sh
omarchy plugin remove com.t4t5.spaces
```
