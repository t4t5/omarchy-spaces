# Agent status

An agent in a terminal says what it's doing, and its tab and its space's badge show it as a dot:

| Dot | Means |
|---|---|
| Yellow, breathing | It's working |
| Red | It's waiting for you: a permission prompt, a question |
| Green | It finished while you were elsewhere. It clears once you focus the agent's window |

When a tab or a space has several agents, it shows yellow if any is working, otherwise red if any is waiting, and green only when neither is.

## Which agents show

These work out of the box, with nothing to set up:

- **Any OSC 7501 agent or tool** (such as **Pi**, **OpenCode**, Terraform, or agents over SSH) in terminals opened by Spaces — `space shell` runs a transparent pass-through PTY that reads OSC 7501 in-band across Foot, Ghostty, Alacritty, and Kitty. Bind `SUPER + RETURN` to `spaces.terminal()` (see [Keys](keys.md)) so split terminals you open with `Super+Return` go through `space shell` too. Terminals opened outside `space` don't report OSC 7501; a script in one can still use `space status`.
- **Claude Code**
- **Antigravity CLI**
- **Codex CLI**: it shows as waiting through its terminal title, so keep `activity` in its `tui.terminal_title` (it's there by default). If you run several in one folder, add `thread-id` too: it's how Spaces tells which conversation each window is in, so that `space restore` reopens the right one in each
- **Grok Build**

### Reporting status from scripts

Any program or script can also report its own status through `space status`:

```sh
space status set working      # working, waiting (or blocked/error), done, idle, clear
space status clear
```

It accepts both Spaces' words and [OSC 7501](cli.md#status) states (`working`, `blocked`, `done`, `error`, `idle`, `clear`), and feeds into the same dots, sounds, focus-to-clear behaviour, and `space events`. Reports live under `$XDG_RUNTIME_DIR/omarchy-spaces/status/` and are cleaned up automatically when their process, window, or space ends.

Other agents without OSC 7501 or a built-in adapter show as any program does, by name, without a status.

## Sounds

Spaces can play a sound when an agent starts waiting for you, or finishes while you aren't looking. They're off until you turn them on in the [config](configuration.md):

```toml
[sounds]
enabled = true
```
