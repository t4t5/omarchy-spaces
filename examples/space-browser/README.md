# space-browser

Opens links in a browser window of the space you're in, so clicking a link or running a script that opens one never takes you to another space.

Without it, a link goes to the browser window you used last, wherever that is: a running browser gives new tabs to its last active window, and Omarchy then focuses that window, which takes you to its space. That happens even when the space you're in has a browser of its own, on another tab.

`space-browser` picks the window first, from two commands:

- `space ls --json` lists the windows of the active space. Of its browser windows, it takes the one on the tab you're on, else the one you used last.
- `space window go <address>` focuses it, on its tab, so it's the window the browser was last active in and gets the link.

When the space has no browser window, it opens the link in a new one, on the tab you're on. Web apps have window classes of their own, so links never go to them. Anything but a link (no arguments, or a flag such as `--private`) goes to Omarchy's `omarchy-launch-browser` as before. It needs `jq`.

## Try it

Links reach your browser through Omarchy's `omarchy-browser.desktop`, which runs `omarchy-launch-browser`. Point it at `space-browser` instead, so every link takes this path while Omarchy's own launchers, the browser key and web apps go on as before.

1. Copy the script somewhere on your `PATH`:

```sh
install -m 755 space-browser ~/.local/bin/space-browser
```

2. Have Omarchy's link entry run it:

```sh
sed -i 's/^Exec=omarchy-launch-browser /Exec=space-browser /' ~/.local/share/applications/omarchy-browser.desktop
```

To test it, go to a browser window in one space, then to a terminal in another space with a browser on one of its tabs, and run `xdg-open https://example.com`. The link opens in that space's browser.

To undo it:

```sh
sed -i 's/^Exec=space-browser /Exec=omarchy-launch-browser /' ~/.local/share/applications/omarchy-browser.desktop
```

An Omarchy update that copies `omarchy-browser.desktop` again brings links back to the old behavior; run step 2 again if that happens.
