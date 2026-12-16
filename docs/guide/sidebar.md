# The sidebar and the bar

The spaces have their own column down the left of the screen. The active space's tabs sit beside it on Omarchy's bar, in place of its workspaces. Both take the bar's look, which double-clicking the bar cycles between opaque, glassy and clear.

## The rail

Collapsed, the column is a rail of badges, one per space: two letters for its name, in a colour from the theme that stays with the name. The space you're in is outlined. A dot on a badge is an [agent's status](agent-status.md). Point at a badge, and the space's name shows beside it.

A key bound to `spaces.toggle_rail()` hides the rail, so your windows reach the screen's edge, and shows it again. The logo stays on the bar, and expanding the sidebar still shows all of it. It stays hidden across restarts.

## The sidebar

Click the logo above the rail, or press a key bound to `spaces.toggle_sidebar()`, to expand it and see each space's name. Your windows and the bar's tabs slide aside to reveal it, and the keyboard stays with your windows. A key bound to `spaces.find_space()` searches it, expanding it first if it's collapsed. See [Keys](keys.md).

## Icons

Right-click a space to give its badge an icon in place of its letters: a Nerd Font glyph, an emoji, or a custom image file (`png`, `svg`, `jpg`, `webp`, `ico`). Tab switches between glyphs and emoji, type to search both at once, or click **Choose image from Files…** (or press `Ctrl+O`) to pick a logo from Files. The badge shows the icon under the cursor until you pick one.

## Groups

When session providers report sidebar groups, or spaces have `meta.group`, the sidebar groups them under collapsible headers: **This computer** for ungrouped spaces, one header per local group, and one per provider group. Click a header to fold or unfold its spaces; keys still go to folded spaces.

Local groups are **This computer**, unprefixed groups such as `Presales`, and the reserved `local.*` namespace, including `local.tokenization` and any group made with **New group…**. Provider groups have `<provider>.<name>` ids such as `rex.digitalocean` or `herdr.vps`. They stay separate from local groups even when the provider is offline or isn't reporting the group.

- **Move to group:** right-click a local space (anything but `home`) and pick **Move to group…**. Choose **This computer**, an existing local group (including groups such as `local.tokenization` and groups no provider is currently reporting), or **New group…**, type a name and press Enter. Names are trimmed, must fit on one line, and duplicates are refused; Escape or clicking outside closes the picker without changing anything. Provider-owned spaces have no **Move to group** action, and provider groups never appear in the picker.
- **Drag and drop:** drag a local space onto another local group's header, empty row, or any member row to move it there, including onto a folded group's header. Dragging within its own group still reorders it as before, keeping nested spaces with their parent. Provider-owned spaces keep that same-group reordering, but never drop into another group, another host, or a local group; local spaces likewise can't drop onto provider groups or spaces.
- **New space in a group:** every header has **+**. For a local group, a reported `new_command` runs if present; otherwise Spaces creates a local space, sets its `meta.group` to the group (or creates it on **This computer**), and goes there. For a provider group, **+** only runs that group's registered `new_command`: a provider group with no command, or one reported offline, keeps **+** visible but disabled and never falls back to creating a local space there.
- **Rename group:** right-click a local group header (expanded or collapsed), or one reported locally such as `local.tokenization`, and pick **Rename group…**. The field starts with the current name selected: type to replace it, or press Right/End to append; Enter saves, and Escape or clicking outside cancels. Names are trimmed, must fit on one line and be at most 64 characters, and duplicates are refused case-insensitively, including **This computer**, provider groups and offline or metadata-only groups, so a hidden remote name can't be reused. Renaming the same group to a different case is allowed, and saving its unchanged name does nothing. **This computer** and provider groups (`rex.*`, `herdr.*`, …) have no rename action; provider actions on a group's header stay as they were.

Renaming changes only the group's display name, stored by its stable group id in `$XDG_STATE_HOME/omarchy-spaces/group-names` (`~/.local/state/omarchy-spaces/group-names` by default), so it survives restarts and is shared by the sidebar on every monitor and the **Move to group…** picker. Writes go to a temporary file and are renamed into place, so an interrupted save leaves the previous names intact. It doesn't change spaces' membership or order, folding, `meta.group`, provider commands, or remote groups, and local group ids (and `+` commands) stay the same. A renamed group's old name is free to use again; creating a new group with it gets a fresh id (`local.<name>-2`, …) if the old id is still in use and keeps the typed name as its display label only after the space move succeeds. The name file is loaded once before any rename can be saved. Entries for groups that are temporarily or permanently gone are kept rather than pruned on startup/restore (so a restored group keeps its name), but they don't make a group exist, don't block duplicate names, and don't reserve ids; reusing an id replaces or clears its stale name.

Moving a local space changes only its `meta.group` (removing it for **This computer**), so it persists across reloads and keeps other metadata, provider links, and the original session where it is. It is a visual placement move between local groups, not a remote retarget. New groups are named `local.<name>` and live in the metadata of their spaces.

Moving a tab or window between spaces is also limited to the same host: the tab/window picker and dropping a dragged window on a sidebar space offer all local spaces (across local groups) for a local source, or only spaces of the same provider host for a remote source. A local tab can't be sent to a provider space such as `rex.digitalocean`, nor a remote one to this computer or another host.

The isolation rules live in Spaces' sidebar helpers (`omarchy/Spaces.mjs`) and don't change the `space meta`, `space tab send`, or `space window send` CLI commands.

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
    "widgets": [{ "id": "tab-icons", "type": "qml" }],
    "newTab": false
  }
}
```

- `numerals`: a list of strings to number tabs 1–10 with, or `false` for no numbers.
- `labels`: `false` shows only the numbers (and any `widgets`), without the tabs' names.
- `widgets`: widgets to show inside each tab, after its numeral and before its name, side by side, in order. Written as in `tabsWidget` below. With `numerals: false` and `labels: false` too, tabs show only their widgets (falling back to the tab number when empty).
- `newTab`: `false` hides the `+`.

### Writing a tab widget

A widget in `tabs.widgets` is a QML item. Spaces sets these properties once it loads, if it has them, and again as they change, so bind to them rather than marking them `required`:

- `tab`: the tab, `{ id, slot, label, named, status, apps, active }`, as in `spaces.tabs` below. `apps` are the apps open in it, each once, last used first, as `{ class, program }` (`program` is what runs in a terminal, `""` otherwise).
- `settings`: the rest of its entry.
- `foreground`, `accent` and `statusColors`: the bar's colours.
- `maxWidth`: the room inside the tab.

Make it as wide as it needs to be with `implicitWidth`. A widget with nothing to show sets `visible: false`, and takes no room. Widgets only show: clicks, right-clicks, double-clicks and drags go to the tab.

[`examples/tab-icons`](../../examples/tab-icons) uses this to show each tab's open apps as icons (from your desktop icon theme, a folder of SVGs, or a Nerd Font glyph map).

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
- `space`: the space shown on this screen, `{ id, label, named, icon, folder, meta, status, terminals }`. `icon` is a glyph, emoji, image path, or `""`; `folder` is the space's folder path or `""`; `meta` is its metadata object (`space meta`); `status` is `""`, `"working"`, `"done"` or `"waiting"`; `terminals` is its terminal windows, each `{ address, tab, folder, program, label, title, status, statusChangedAt }`. A terminal's `title` is its window's title, and `statusChangedAt` when its `status` last changed, in milliseconds since 1970 (`0` with no status). Spaces counts that from when it started watching, so it starts over when the shell restarts.
- `spaces`: every space in sidebar order, each `{ id, label, named, icon, folder, meta, parent, status, active, windows, leftAt, terminals }`. `parent` is the id of the space it's nested under, right above it, or `""` (see [Order](cli.md#order)).
- `tabs`: its tabs, each `{ id, slot, label, named, status, apps, active }`. `slot` is the tab's number; `status` is `""`, `"working"`, `"done"` or `"waiting"`; `apps` are the apps open in it, each once, last used first, as `{ class, program }` (`program` is what runs in a terminal, `""` when there's none).
- `sidebarOpen`: whether the sidebar is expanded on this screen.
- `renaming`, `renameText` and `renameSelected`: the id of the tab being renamed, the name typed so far, and whether all of it is selected (so the next keypress replaces it). Spaces takes the keys: Enter keeps the name, Escape drops it.
- `goToSpace(id)`, `goToTab(target)` and `goToWindow(address)`: a tab by its id or its number, a window by its address.
- `newSpace()` and `newTab()`.
- `renameSpace(id)` and `renameTab(id)`: starts renaming a space or a tab, or with `""` the one you're on.
- `reorderSpace(id, position)` and `reorderTab(id, position)`: moves it to a position, counting from 1. Spaces count from the first below `home`.
- `openSpaceMenu(id, x, y)` and `openTabMenu(id, x, y)`: opens its menu at a point in the widget's window, from `mapToItem(null, x, y)`.
- `toggleSidebar()`.
- `search()`: searches the spaces, expanding the sidebar first if it's collapsed.

Treat the `id`s as opaque: pass them back to `spaces`, but don't read anything into their form. New fields can be added to `spaces` at any time. Spaces is young, so a field may still change or go, but when one does `version` goes up and the change is in the release notes, so a widget can check `spaces.version` before relying on it.

```qml
import QtQuick
import qs.Commons
import qs.Commons as Commons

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
        color: modelData.active ? Commons.Color.accent : Commons.Color.bar.text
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
    "widgets": ["header", "spaces", { "id": "my-agents", "type": "qml" }, "search"],
    "space": {
      "widgets": [{ "id": "space-git", "type": "qml" }]
    }
  }
}
```

- `width`: how wide the sidebar is when expanded, `200` by default.
- `tooltips`: `false` to stop the rail naming the space under the pointer.
- `widgets`: what the sidebar shows, from the top down. Leave it out for `["header", "spaces", "search"]`.
- `space.widgets`: widgets to show on a line under each space's name, side by side, in order.

Widgets of your own are written as in the bar's own layout, as for `tabsWidget`: a plugin's widget by its id (in `plugins` as well), `{ "id": "my-widget", "type": "qml" }` for `~/.config/omarchy/bar/modules/my-widget.qml`, or `{ "source": "~/path/to/MyWidget.qml" }`. The rest of the entry is the widget's settings.

### What the sidebar shows

`widgets` can hold Spaces' own parts, by name, as well as widgets of yours:

- `"header"`: the title and the toggle. It hides while the header is on the bar (see [The logo](#the-logo)). `title` changes its title from `Spaces`.
- `"spaces"`: the spaces. `"newSpace": false` hides **New space** under them.
- `"search"`: the search. `placeholder` changes its text from `Search`.

Each part is as tall as it needs to be, apart from the spaces, which take the room the others leave. Any entry can change that:

- `height`: how tall it is.
- `weight`: takes a share of the room the others leave, by its weight. The spaces have `1`.
- `minHeight` and `maxHeight`: how short or tall it can be. A number up to `1` is a share of the sidebar's height, so `0.4` is two fifths of it.

### Writing a sidebar widget

A widget in `widgets` is a QML item. Spaces sets these properties once it loads, if it has them, and again as they change, so bind to them rather than marking them `required`:

- `spaces`: the spaces, and what you can do with them, as for [a tabs widget](#writing-a-tabs-widget). `goToWindow(address)` with a terminal from `spaces.spaces` goes to it, say.
- `sidebar`: `opened`, whether it's expanded on this screen; `expansion`, how far, from `0` on the rail to `1`; `slot`, how wide the rail's column of icons is; and `visibleWidth`, how much of the widget shows as the sidebar slides.
- `settings`: the rest of its entry.
- `foreground`, `accent` and `statusColors`: the sidebar's colours.
- `maxHeight`: the most room it can have.

Make it as tall as it needs to be with `implicitHeight`. A widget with nothing to show sets `visible: false`, and takes no room. It shows on the rail too: start it at the left edge, `slot` wide, to draw something in line with the badges there, and draw the rest as the sidebar expands.

### Writing a space widget

A widget is a QML item. Spaces sets these properties once it loads, if it has them, and again as they change, so bind to them rather than marking them `required`:

- `space`: the space, `{ id, label, named, icon, folder, meta, status, active, windows, leftAt, terminals }`, as in `spaces` for a tabs widget.
- `settings`: the rest of its entry.
- `foreground`, `accent` and `statusColors`: the sidebar's colours.
- `maxWidth`: the room on the line.

Spaces makes it as wide as its `implicitWidth`, or its share of the line when the widgets don't all fit, so elide text to its `width`. A widget with nothing to show sets `visible: false`, and takes no room. Widgets only show: a click on one goes to its space, and a drag moves the space, as anywhere else on the row.

A widget's QML runs in the shell, once per space on each screen. Rather than running a command from each one, have a script keep what they show in [the space's metadata](cli.md#data-of-your-own) (`space meta`), and have the widget show `space.meta`. Scripts and agents can then read it too.

[`examples/space-git`](../../examples/space-git) does this for each space's git branch: a script that keeps `meta.git` up to date, and a widget that shows it.
