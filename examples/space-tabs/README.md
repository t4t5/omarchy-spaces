# space-tabs

Shows how many tabs each space has (like `3 tabs`) under its name in the sidebar when it has more than one, leaving spaces with one tab or none alone. With tabs on several monitors, it shows the most on any one of them.

It's an example of a [space widget](../../docs/guide/sidebar.md#customizing-the-sidebar) that reads `space.tabs` directly, with no background script needed.

## Try it

1. Copy the widget to your bar's modules:

```sh
cp space-tabs.qml ~/.config/omarchy/bar/modules/space-tabs.qml
```

2. Add the widget to the `com.t4t5.spaces` entry in `~/.config/omarchy/shell.json`:

```json
"sidebar": {
  "space": {
    "widgets": [{ "id": "space-tabs", "type": "qml" }]
  }
}
```

A new QML module may need `omarchy restart shell` before it loads.
