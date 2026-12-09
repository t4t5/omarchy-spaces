# space-worktree

Creates a git worktree from a space's repository and opens it in a new space, whether the space is on this computer or on a remote [Herdr](../../docs/guide/herdr.md) or [Rex](../../docs/guide/rex.md) host. It's an example of a custom entry in the space right-click menu (`[[menu.space]]` in `~/.config/omarchy-spaces/config.toml`).

- Prompts for a branch name with `omarchy-menu-input`, checks out an existing local or `origin` branch or creates a new one from `HEAD`, and places the worktree under `~/.worktrees/<repo>/<branch>` (override with `SPACE_WORKTREE_DIR`).
- Tags the new space with `parent` (`space meta set -s <new> parent <repo-space>`), `worktree` (`true`), and a branch icon (`󰘬`) so it nests directly under its repository space in the sidebar and enables the conditional **Remove worktree** menu entry.
- Detects remote spaces from `space meta get` (`herdr.machine` or `rex.host`), creates the worktree on that host over SSH, and opens the new space there with `space herdr new <host> --dir <path>` or `space rex new <host> --dir <path>`.
- `space-worktree rm` removes a linked worktree (refusing to touch a main checkout or a dirty worktree unless `--force` is passed) and closes its space.

It needs `git` and `jq` (plus `omarchy-menu-input` for prompting and `ssh` for remote hosts).

## Try it

1. Copy the script somewhere on your `PATH`:

```sh
install -m 755 space-worktree ~/.local/bin/space-worktree
```

2. Add menu entries to `~/.config/omarchy-spaces/config.toml`:

```toml
[[menu.space]]
label = "New worktree…"
icon = "󰘬"
command = "space-worktree"

[[menu.space]]
label = "Remove worktree"
icon = "󰆴"
when = "meta.worktree"
command = "space-worktree rm"
```

Right-click any space whose folder is a git repository—local or remote—and pick **New worktree…**. You can also run `space-worktree feat/login` or `space-worktree rm` directly from a space's terminal.
