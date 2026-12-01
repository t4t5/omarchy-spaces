# AGENTS.md

## Small tools over new features

Don't add a command, flag or feature for something people can already do by combining existing commands, like a short script over `space ls` and `space go`. Before adding one, ask whether it could be a script instead.

- When something can't be composed yet, add the smallest missing primitive rather than the feature: an extra field in `space ls`, say, rather than a `space close --idle`.
- Treat what the primitives print as the API. Keep their output stable and parseable, and document it, since scripts depend on it.
- Add a higher-level command only when composing would be incorrect or clearly worse: a sequence that has to hold `hold_tabs()` throughout (see below), one that would leave things half-done if a step failed, or a keybinding path that would be noticeably slower as a script.
- Configuration lives in `config.toml`: don't add a settings UI, a config-writing command or a parallel settings registry. Keep the option surface small, and prefer letting users plug in a command or script over building fixed lists of apps or modes into Spaces.

## Spaces groups windows, not sessions

A space is a visual group of windows, not a mirror of a session server, a multiplexer or a single folder. One space can freely hold browsers, local terminals and sessions from one or more remote servers side by side.

- Keep session daemons, multiplexers and remote workflows outside Spaces. Don't add a built-in server, an RPC protocol, a global provider switch or a two-way reconciler for tmux, Rex, Herdr, SSH or similar tools—those belong in independent companions built on Spaces' public primitives (`space events`, `space ls --json`, `space meta`, `--exec`, `--beside` and `windows/<pid>.json`; see `docs/internals/session-providers.md`).
- Each system owns its own lifecycle. Spaces manages desktop windows, tabs and layouts; companions and remote servers own remote sessions, paths, reconnection and close behavior. A window can report what it is and how to reopen it (`restore`) without Spaces knowing what runs behind it.
- When a companion workflow is missing something, add the smallest general primitive on windows, spaces or events rather than teaching Spaces to supervise external processes or mirror remote state.

## Reusable crates and workspace boundaries

When building a protocol parser, wire client, terminal utility or state machine that isn't specific to Hyprland or Omarchy Spaces, prefer reusing or publishing a small standalone crate over burying it in `src/`.

- **Check existing crates first.** Before writing a new library or protocol implementation, check crates.io and GitHub. Prefer an existing crate when it fits our scope and dependency budget; build our own only when nothing exists, the spec coverage is incomplete, or existing options pull in a heavy runtime we don't need.
- **Respect the three workspace layers:**
  - `crates/` holds standalone, Spaces-agnostic libraries and CLIs (`osc7577`, `rawtty`, `rex-client`, `rex-attach`) that could live in their own repo or on crates.io.
  - `sessions/` holds the Spaces companion SDK (`space-session`) and Spaces-specific companions (`space-rex`) that bridge external systems to Spaces' public primitives.
  - `src/`, `omarchy/` and `hypr/` hold Omarchy Spaces itself.
- **Keep `crates/` cleanly extractable.** Nothing in `crates/` may depend on `omarchy-spaces`, `space-session`, Hyprland or Omarchy, or assume Linux when the logic is portable. Push OS- or desktop-specific glue (like `/proc` inspection or window reporting) to the caller via a small trait or hook (`ProcessInspector`, `AttachHooks`). Prefer small, well-maintained crates (like `sha2`, `data-encoding`, `subtle`, `tungstenite`) over hand-rolling crypto, encodings, or wire protocols, while avoiding heavy runtimes, and give every crate its own `README.md` and `LICENSE`.
- **Don't extract prematurely.** Only promote something to `crates/` when it has a clear, self-contained boundary another project on another OS or window manager could actually use. Internal helpers stay in `src/` or `sessions/`.

## Checking visual changes

After changing anything you can see (the QML in `omarchy/`), check it on screen before calling it done:

1. Run `just reload`. It restarts the Omarchy shell, which takes a few seconds. Reloading the shell's plugins isn't enough, because the sidebar lives in the plugin's service, which `keepLoaded` keeps through a plugin reload.
2. Take a screenshot with `grim` into your scratchpad, and look at it. `grim -g "0,0 700x450" <file>` captures the top left, where the sidebar and the tabs are.
3. To see the expanded sidebar, open it before the screenshot and close it after, so the screen is left as it was: `omarchy-shell shell call com.t4t5.spaces toggleSidebar ''`, then wait about a second for it to slide open.

## Commands that end or move tabs

A space's tabs are always numbered 1, 2, 3, … on each monitor: Hyprland runs `space renumber` as a space's workspace comes or goes, and it closes the gaps (`src/commands/tab.rs`). Two rules keep that right for a new command:

- A command that can end a tab (closing windows, moving them away, sending the tab elsewhere) holds `hold_tabs()` while it runs, so `renumber` waits for it rather than renumbering the tabs under it. The lock can't be taken twice in one process: a command that already holds it calls the `_held` version of another.
- A command that renames a tab out of a space calls `renumber_tabs` before it finishes, as `send_tab` does. A rename isn't a workspace going, so Hyprland doesn't run `renumber` for it.

## Working in a fork

Spaces is young and changes quickly, so forks should grow with it rather than drift away:

1. Merge `upstream/main` into your fork often, before starting new work, not only when something conflicts.
2. Send anything generally useful upstream as a small, focused PR, branched from `upstream/main`. Keep a change only in your fork while its PR is open, or when it only fits your own setup.
3. Keep fork-only changes in their own files and commits, so merging upstream stays easy. Don't put them in AGENTS.md or CLAUDE.md.
4. Check the open issues and PRs here before building something, so work isn't duplicated. For anything beyond a small fix—a new UI surface, a new mode or a large change—discuss it in an issue first (and wait for a reply if a design question is already open) before writing a PR.
