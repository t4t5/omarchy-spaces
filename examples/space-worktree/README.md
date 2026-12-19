# space-worktree

Git worktrees from a space's right-click menu, each in a space of its own: check out a branch beside the repository, or remove one when you're done. It works the same for a space on this computer and one on a remote [Herdr](../../docs/guide/herdr.md) or [Rex](../../docs/guide/rex.md) host. It's an example of [custom menu entries](../../docs/guide/configuration.md#custom-menu-entries), with [space-git](../space-git) to nest each worktree's space under its repository's.

- **New worktree…** asks for a branch and checks it out under `~/.worktrees/<repo>/<branch>` on the space's machine (set `SPACE_WORKTREE_DIR` for another folder): an existing local or `origin` branch, or a new one from where the space is. It opens a space there with a branch icon. A branch that's already out somewhere, however it got there, takes you to its space, opening one if it has none.
- **Remove worktree** checks that the space is on a worktree, not the main checkout, then closes the space and removes the worktree. If the worktree has changes, it says how many files would be lost and asks first; `space-worktree rm --force` skips the question.

It runs git where the space is: on a remote space, through the command its provider keeps in the space's [`meta.exec`](../../docs/internals/session-providers.md#running-commands-where-a-space-lives-metaexec). It needs `git` and `jq`, and `omarchy-menu-input` to ask.

## Try it

1. Copy the script somewhere on your `PATH`, and set up [space-git](../space-git), which marks the spaces that are in git and nests the worktrees:

```sh
install -m 755 space-worktree ~/.local/bin/space-worktree
```

2. Add the entries to `~/.config/omarchy-spaces/config.toml`. space-git's `git` metadata shows them only where they apply:

```toml
[[menu.space]]
label = "New worktree…"
icon = "󰘬"
when = "meta.git"
command = "space-worktree"

[[menu.space]]
label = "Remove worktree"
icon = "󰆴"
when = "meta.git.linked"
command = "space-worktree rm"
```

Right-click a space whose folder is in a git repository, here or on a remote host, and pick **New worktree…**. From a space's terminal, `space-worktree feat/login` and `space-worktree rm` do the same.

A space opened for a worktree goes under the repository's at once: space-worktree sets its `parent`, and space-git keeps it there, as it's where space-git would put it.
