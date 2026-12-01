# The sidebar and the bar

The spaces have their own column down the left of the screen. The active space's tabs sit beside it on Omarchy's bar, in place of its workspaces. Both take the bar's look, which double-clicking the bar cycles between opaque, glassy and clear.

## The rail

Collapsed, the column is a rail of badges, one per space: two letters for its name, in a colour from the theme that stays with the name. The space you're in is outlined. A dot on a badge is an [agent's status](agent-status.md). Point at a badge, and the space's name shows beside it.

A key bound to `spaces.toggle_rail()` hides the rail, so your windows reach the screen's edge, and shows it again. The logo stays on the bar, and expanding the sidebar still shows all of it. It stays hidden across restarts.

## The sidebar

Click the logo above the rail, or press a key bound to `spaces.toggle_sidebar()`, to expand it and see each space's name. Your windows and the bar's tabs slide aside to reveal it, and the keyboard stays with your windows. A key bound to `spaces.find_space()` searches it, expanding it first if it's collapsed. See [Keys](keys.md).

## Icons

Right-click a space to give its badge an icon in place of its letters: a Nerd Font glyph, an emoji, or a custom image file (`png`, `svg`, `jpg`, `webp`, `ico`). Tab switches between glyphs and emoji, type to search both at once, or click **Choose image from Files…** (or press `Ctrl+O`) to pick a logo from Files. The badge shows the icon under the cursor until you pick one.

## The logo

With the tabs first in the left section of a bar along the top or bottom of the screen, the sidebar's header is on the bar, over the rail:

- The Omarchy logo expands or collapses the sidebar.
- When the sidebar is expanded, its title shows beside the logo, with a toggle at its right edge.
- A right-click on the logo opens the Omarchy menu.

Anywhere else, the sidebar has its header, with the toggle, at its own top.

## Keeping Omarchy's menu on the bar

Put it before the tabs, and the sidebar draws its own header:

```sh
omarchy plugin enable omarchy.menu --section left --index 0
```

## Customizing the tabs

The tabs sit past the sidebar's edge, and two keys on the `com.t4t5.spaces` entry in `~/.config/omarchy/shell.json` set them: `tabs` for Spaces' own tabs, and `tabsWidget` to show another widget in their place.

### Spaces' own tabs

`tabs` holds their settings. Leave it out for the defaults, or set it to `false` to hide Spaces' own tabs:

```json
{
  "id": "com.t4t5.spaces",
  "tabs": {
    "numerals": ["一", "二", "三", "四", "五", "六", "七", "八", "九", "十"],
    "labels": false,
    "newTab": false
  }
}
```

- `numerals`: a list of strings to number tabs 1–10 with, or `false` for no numbers.
- `labels`: `false` shows only the numbers, without the tabs' names.
- `newTab`: `false` hides the `+`.

### Another widget in place of the tabs

`tabsWidget` takes a bar widget entry, written as in the bar's own layout: any bar widget by its id, or one of your own as a custom QML module. `{ "id": "my-tabs", "type": "qml" }` loads `~/.config/omarchy/bar/modules/my-tabs.qml`, and `{ "source": "~/path/to/MyTabs.qml" }` loads that file. The rest of the entry is the widget's settings.

```json
{
  "id": "com.t4t5.spaces",
  "tabsWidget": { "id": "io.github.someone.kanji-tabs", "compact": true }
}
```

- A plugin's widget is only loaded while its id appears in `shell.json`'s layout or `plugins` list, and Spaces' entry doesn't count. Add it to `plugins` as well: `"plugins": [{ "id": "io.github.someone.kanji-tabs" }]`.
- Until the widget loads, or if it never does, the slot shows Spaces' own (unless `tabs` is `false`).
- Widgets get the bar's API that Spaces has. Omarchy's own widgets that rely on the bar's services may not work in the slot.

### Writing a tabs widget

A widget for `tabsWidget` is an ordinary bar widget: Spaces sets `bar`, `moduleName` and `settings` once the widget loads if it has those properties, as the bar does (so bind to them rather than marking them `required` or reading them in `Component.onCompleted`). It also sets:

- `maxWidth`: the room left before the bar's clock (`Infinity` when there's no limit). The widget should fit itself in it.
- `spaces`: the space and its tabs, and what you can do with them.

`spaces` has:

- `version`: the version of this API, now `1`.
- `space`: the space shown on this screen, `{ id, label, named, icon, folder, meta, status, terminals }`. `icon` is a glyph, emoji, image path, or `""`; `folder` is the space's folder path or `""`; `meta` is its metadata object (`space meta`); `status` is `""`, `"working"`, `"done"` or `"waiting"`; `terminals` is its terminal windows, each `{ address, tab, folder, program, label, title, status, focused, statusChangedAt }`.
- `spaces`: every space in sidebar order, each `{ id, label, named, icon, folder, meta, status, active, windows, leftAt, terminals }`.
- `tabs`: its tabs, each `{ id, slot, label, named, status, active }`. `slot` is the tab's number; `status` is `""`, `"working"`, `"done"` or `"waiting"`.
- `sidebarOpen`: whether the sidebar is expanded on this screen.
- `renaming`, `renameText` and `renameSelected`: the id of the tab being renamed, the name typed so far, and whether all of it is selected (so the next keypress replaces it). Spaces takes the keys: Enter keeps the name, Escape drops it.
- `goToTab(target)`: by a tab's id or its number.
- `newTab()`.
- `renameTab(id)`: starts renaming a tab, or with `""` the one you're on.
- `reorderTab(id, position)`: moves a tab to a position, counting from 1.
- `openTabMenu(id, x, y)`: opens a tab's menu at a point in the bar's window, from `mapToItem(null, x, y)`.
- `toggleSidebar()`.

Treat the `id`s as opaque: pass them back to `spaces`, but don't read anything into their form. New fields can be added to `spaces` at any time. Spaces is young, so a field may still change or go, but when one does `version` goes up and the change is in the release notes, so a widget can check `spaces.version` before relying on it.

```qml
import QtQuick
import qs.Commons

Item {
  property var bar: null
  property var spaces: null
  property real maxWidth: Infinity

  implicitWidth: row.implicitWidth
  implicitHeight: Style.bar.sizeHorizontal

  Row {
    id: row
    anchors.verticalCenter: parent.verticalCenter
    spacing: Style.spacing.md

    Repeater {
      model: spaces ? spaces.tabs : []

      Text {
        required property var modelData
        textFormat: Text.PlainText
        text: modelData.slot
        color: modelData.active ? Color.accent : Color.bar.text
        font.family: Style.font.family
        font.pixelSize: Style.font.body

        MouseArea {
          anchors.fill: parent
          onClicked: spaces.goToTab(modelData.id)
        }
      }
    }
  }
}
```

## Customizing the sidebar

The `sidebar` key on the `com.t4t5.spaces` entry in `~/.config/omarchy/shell.json` sets the sidebar:

```json
{
  "id": "com.t4t5.spaces",
  "sidebar": {
    "width": 240,
    "widgets": ["spaces", "agents", "search"],
    "space": {
      "widgets": [{ "id": "space-git", "type": "qml" }]
    }
  }
}
```

- `width`: how wide the sidebar is when expanded, `200` by default.
- `tooltips`: `false` to stop the rail naming the space under the pointer.
- `header`: `false` to hide the automatic header when the sidebar header isn't on the bar.
- `widgets`: an ordered vertical stack of sidebar blocks, defaulting to `["spaces", "search"]`. Each entry is either a built-in block (`"header"`, `"spaces"`, `"agents"`, `"search"`, as a string or object with settings) or a custom widget written in the same form as `tabsWidget` (a plugin's widget by id, also listed in `plugins`; `{ "id": "my-block", "type": "qml" }`; or `{ "source": "~/path/to/MyBlock.qml" }`).
- `widget`: a single widget entry that replaces the entire sidebar body while keeping Spaces' rail, slide animation, and exclusive zone (mirroring `tabsWidget`). Falls back to `widgets` if it fails to load.
- `space.widgets`: widgets to show on a line under each space's name, side by side, in order. Each is written as in the bar's own layout, as for `tabsWidget`: a plugin's widget by its id (in `plugins` as well), `{ "id": "my-widget", "type": "qml" }` for `~/.config/omarchy/bar/modules/my-widget.qml`, or `{ "source": "~/path/to/MyWidget.qml" }`. The rest of the entry is the widget's settings.

With `space.widgets`, each row is tall enough for the two lines. They show only while the sidebar is expanded.

### Built-in sidebar blocks

- `"spaces"`: the spaces list (takes remaining vertical space by default, `weight: 1`). Set `{ "id": "spaces", "newSpace": false }` to hide the `+ New space` footer.
- `"agents"`: a sticky list of active agents across all spaces (`waiting`, `done`, `working`), built on the same public sidebar widget API. Hides itself (taking no space) when no agents are active unless `showEmpty: true`. Collapsed on the rail, it draws one icon cell with the most urgent status dot; expanded, clicking an agent jumps straight to its window (`space window go`). Settings: `sort` (`"priority"` default, or `"space"`), `maxHeight` (px or fraction `<= 1`, default `0.4`), `showHeader` (default `true`), `showEmpty` (default `false`), `divider` (default `true`), `title` (default `"Agents"`), `icon` (Nerd Font glyph for the rail).
- `"search"`: the sidebar search input. Settings: `placeholder` (default `"Search"`).
- `"header"`: places the `"Spaces"` header and collapse toggle at a specific spot. Settings: `title` (default `"Spaces"`).

Any entry in `sidebar.widgets` can also set layout sizing keys: `height` (fixed px), `weight` (share of remaining height), `minHeight`, and `maxHeight` (px, or a fraction `0 < n <= 1` of the sidebar's height).

### Writing a sidebar widget

A custom block in `sidebar.widgets` (or a full replacement in `sidebar.widget`) is a QML `Item`. Spaces sets these properties once it loads, if it declares them, and updates them as they change (so bind to them rather than marking them `required`):

- `spaces`: live state and actions (`version: 1`):
  - `spaces`: every space in sidebar order, `{ id, label, named, icon, folder, meta, status, active, windows, leftAt, terminals }` (each terminal has `{ address, tab, folder, program, label, title, status, focused, statusChangedAt }`).
  - `agents`: every terminal currently reporting an agent status across all spaces, `{ address, space, spaceLabel, spaceIcon, spaceColor, tab, folder, program, label, title, status, focused, statusChangedAt }`.
  - `space`, `tabs`, `focusedMonitor`, `monitors`, `sidebarOpen`.
  - `goToSpace(id)`, `goToTab(target)`, `goToWindow(address)`, `newSpace()`, `newTab()`, `reorderSpace(id, position)`, `renameSpace(id)`, `openSpaceMenu(id, x, y)`, `toggleSidebar()`, `search()`, `run(args)`.
- `sidebar`: this screen's live rail and expansion geometry so widgets can adapt smoothly between collapsed rail and expanded panel: `opened`, `shownWidth`, `panelWidth`, `railWidth`, `railHidden`, `expansion` (`0..1`), `textShown` (`0..1`), `slot`, `margin`, `badgeSize`, `badgeRadius`, `controlSize`, `highlightWidth`, `textX`, `screen`, `tooltips`, plus `requestKeys(handler, onRelease)` and `releaseKeys(handler)` to take temporary exclusive keyboard focus through Spaces' top-layer key catcher.
- `settings`: the rest of the widget's entry in `shell.json`.
- `foreground`, `accent`, `hoverBackground`, `selectedBackground`, `statusColors`, `palette`: theme colours.
- `maxHeight`: the height budget available to the block.

For intrinsic sizing in `sidebar.widgets`, set `implicitHeight` (and `visible: false` when you have nothing to show, which collapses both the block and its spacing). A widget can also declare optional default sizing hints: `sidebarWeight`, `sidebarMinHeight`, `sidebarMaxHeight` (any of which can be overridden by the user in `shell.json`).

### Writing a space widget

A widget is a QML item. Spaces sets these properties once it loads, if it has them, and again as they change, so bind to them rather than marking them `required`:

- `space`: the space, `{ id, label, named, icon, folder, meta, status, active, windows, leftAt, terminals }`, as in `spaces` for a tabs widget.
- `settings`: the rest of its entry.
- `foreground`, `accent` and `statusColors`: the sidebar's colours.
- `maxWidth`: the room on the line.

Spaces makes it as wide as its `implicitWidth`, or its share of the line when the widgets don't all fit, so elide text to its `width`. A widget with nothing to show sets `visible: false`, and takes no room. Widgets only show: a click on one goes to its space, and a drag moves the space, as anywhere else on the row.

A widget's QML runs in the shell, once per space on each screen. Rather than running a command from each one, have a script keep what they show in [the space's metadata](cli.md#data-of-your-own) (`space meta`), and have the widget show `space.meta`. Scripts and agents can then read it too.

[`examples/space-git`](../../examples/space-git) does this for each space's git branch: a script that keeps `meta.git` up to date, and a widget that shows it.
