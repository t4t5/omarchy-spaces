# space-git

Shows each space's git branch under its name in the sidebar, with a dot when it has changes, and nests a space on a git worktree under the space on its repository. It's an example of a [space widget](../../docs/guide/sidebar.md#customizing-the-sidebar) fed by a script, and of nesting spaces from a script.

- `space-git` keeps each space's git state in its metadata, as `git`: `{ branch, dirty, repo, linked }`. `repo` is the repository's git folder, which all its worktrees share, and `linked` says the space is on a linked worktree rather than the main checkout. A space on a linked worktree goes under the first space on its repository's main checkout in the same group, as its [`parent`](../../docs/guide/cli.md#order), unless you gave it another parent yourself. It needs `jq`.
- On a remote Herdr or Rex host, it reads git there, through the space's [`meta.exec`](../../docs/internals/session-providers.md#running-commands-where-a-space-lives-metaexec): when the space is new, then every 30 seconds.
- `space-git.qml` shows the branch, leaving it out when the space is already named after it, as a worktree's space is.

Menu entries can use what it keeps: `when = "meta.git"` shows one only on spaces in git, and `when = "meta.git.linked"` only on worktrees. [space-worktree](../space-worktree) does.

## Try it

1. Copy the script somewhere on your `PATH` and the widget to your bar's modules:

```sh
install -m 755 space-git ~/.local/bin/space-git
cp space-git.qml ~/.config/omarchy/bar/modules/space-git.qml
```

2. Start the script with your session, in `~/.config/hypr/autostart.lua`:

```lua
o.launch_on_start("space-git")
```

Run `space-git &` to try it now. `space meta get git` in a space's terminal shows what it keeps.

3. Add the widget to the `com.t4t5.spaces` entry in `~/.config/omarchy/shell.json`:

```json
"sidebar": {
  "space": {
    "widgets": [{ "id": "space-git", "type": "qml" }]
  }
}
```

A new QML module may need `omarchy restart shell` before it loads.
