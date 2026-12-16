pragma ComponentBehavior: Bound

import QtQuick
import Quickshell
import qs.Commons
import qs.Commons as Commons
import qs.Ui
import "Spaces.mjs" as Spaces

// The spaces list, drawn on the base by the left edge, with its search field
// at the bottom. The sidebar (Sidebar.qml) holds the rows, the search, the
// cursor and the rename; the keyboard reaches it through the sidebar's panel,
// so the field and a name being renamed draw their own caret. A right-click
// opens a space's menu (SpaceMenu.qml) where you clicked.
//
// It is laid out at the sidebar's whole width, and the base cuts it off where
// the windows begin (`shownWidth`). Each row starts with its icon in the
// rail's column, the part that always shows: the toggle, a badge for each
// space, the `+` and the search, each centred on the rail by what it draws,
// in line with the menu on the bar above. What highlights a row ends just
// short of the cut, so collapsed it is a square around the icon, and it
// grows as the windows slide aside. On the rail, the space you're in has its
// badge bordered in the theme's foreground, and the others' badges are
// dimmed; as the sidebar expands, the border fades, they come up, and its
// row's highlight fades in instead.
//
// Drag a space up or down to move it. A press turns into a drag only once it
// has moved a good part of a row, so a click stays a click; the rows between
// slide aside to show where it will drop. `home` stays first, and a search's
// list, in the search's order, can't be dragged.
//
// The widgets in `sidebar.space.widgets` show on a line under each space's
// name, side by side, each handed the space (`SpaceWidget`). They only show:
// the row takes the clicks and the drags. With any, a row is tall enough for
// the two lines, if a cell isn't; its highlight stays a cell on the rail.
Item {
  id: root

  property var sidebar: null
  property var controller: null
  property var windowDrag: null
  property var settings: ({})
  property color foreground: Commons.Color.bar.text
  // How much of it shows, from its left edge.
  property real shownWidth: width
  // The screen it is drawn on.
  property var screen: null
  readonly property bool grouped: !!root.sidebar && root.sidebar.grouped && root.sidebar.filterText === ""
  readonly property bool showNewSpace: !(root.settings && root.settings.newSpace === false) && !root.grouped

  // The collapsed rail shows only badges, so the space under the pointer is
  // named in a tooltip beside it. Off with `sidebar.tooltips: false`.
  //
  // It is the bar's tooltip (plugins/bar/Bar.qml in the shell): the same
  // bubble, 6 px off the rail as the bar's is off the bar, over any gap and
  // window border, and the same timing. The first waits 400 ms, so a passing pointer shows none; once one
  // is up, or was a moment ago, the next shows at once, so running down the
  // rail reads each name.
  property string tipText: ""
  property real tipY: 0
  property bool tipUp: false
  readonly property bool tipShown: root.tipUp && root.sidebar.tooltips && root.tipText !== "" && root.expansion < 0.05 && root.dragFrom < 0

  function showTip(name, y) {
    var warm = root.tipUp || tipWarm.running
    root.tipText = name
    root.tipY = y
    if (warm) {
      tipDelay.stop()
      root.tipUp = true
    } else {
      tipDelay.restart()
    }
  }

  function hideTip(name) {
    if (root.tipText !== name) return
    tipDelay.stop()
    if (root.tipUp) tipWarm.restart()
    root.tipUp = false
    root.tipText = ""
  }

  Timer {
    id: tipDelay
    interval: 400
    onTriggered: root.tipUp = root.tipText !== ""
  }

  // How long after a tooltip hides the next still skips the delay: long
  // enough to cross the gap between two rows.
  Timer {
    id: tipWarm
    interval: 400
  }

  // A popup of the rail's window, as the bar's tooltip is of the bar's:
  // Hyprland draws it above the windows and doesn't animate it.
  PopupWindow {
    visible: root.tipShown && !!root.QsWindow.window
    color: "transparent"
    implicitWidth: Math.ceil(tipBox.implicitWidth)
    implicitHeight: Math.ceil(tipBox.implicitHeight)
    anchor {
      window: root.QsWindow.window
      rect.x: root.sidebar.railWidth + 6
      rect.y: Math.max(0, Math.round(root.tipY - tipBox.implicitHeight / 2))
      rect.width: 1
      rect.height: 1
      edges: Edges.Top | Edges.Left
      gravity: Edges.Bottom | Edges.Right
      adjustment: PopupAdjustment.Slide
    }

    BorderSurface {
      id: tipBox
      anchors.fill: parent
      implicitWidth: tipLabel.implicitWidth + 20
      implicitHeight: tipLabel.implicitHeight + 14
      color: Commons.Color.tooltip.background
      borderSpec: Border.surfaceSpec("tooltip", "border", Commons.Color.tooltip.border, 1)
      radius: Style.cornerRadius

      Text {
        id: tipLabel
        textFormat: Text.PlainText
        anchors.centerIn: parent
        text: root.tipText
        color: Commons.Color.tooltip.text
        font.family: root.fontFamily
        font.pixelSize: Style.font.body
      }
    }
  }
  // The widgets under each space's name, as bar widget entries
  // (Spaces.sidebarSlot), and the bar's widget registry, where a plugin's
  // widget is found.
  property var widgets: []
  property var widgetRegistry: null
  readonly property string home: Quickshell.env("HOME") || ""
  readonly property var statusColors: root.controller ? root.controller.statusColors : null

  readonly property color accent: Commons.Color.accent
  readonly property color selectedBackground: Commons.Color.menu.selectedBackground
  // Under the pointer or the search's cursor, lighter than the space you're
  // in, which keeps `selectedBackground`.
  readonly property color hoverBackground: Qt.rgba(selectedBackground.r, selectedBackground.g, selectedBackground.b, selectedBackground.a * 0.6)
  readonly property string fontFamily: Style.font.family
  // The rail's geometry, and the rules it keeps, are the sidebar's.
  readonly property int margin: root.sidebar.inset
  // The icon column at the start of each row: a cell, as wide as it is tall.
  readonly property int slot: root.sidebar.cell
  readonly property int badgeSize: root.sidebar.badgeSize
  // How wide a row's highlight is: to just short of the cut, so collapsed,
  // a cell.
  readonly property real highlightWidth: Math.max(root.slot, root.shownWidth - root.margin * 2)
  // How far it has expanded, from 0 at the rail to 1.
  readonly property real expansion: Math.max(0, Math.min(1,
    (root.shownWidth - root.sidebar.railWidth) / Math.max(1, root.sidebar.panelWidth - root.sidebar.railWidth)))
  // Every row is a cell tall, so collapsed, each icon's box is square; with
  // widgets, tall enough for them under the name too.
  readonly property bool hasWidgets: root.widgets.length > 0
  readonly property int detailHeight: Math.ceil(detailMetrics.height)
  readonly property int widgetGap: Style.spacing.md
  readonly property int rowHeight: root.hasWidgets
    ? Math.max(root.slot, Math.ceil(nameMetrics.height) + root.detailHeight + Style.spacing.xxs * 3)
    : root.slot
  // How much its text shows: all of it while the sidebar is expanded on this
  // screen, none of it otherwise, fading quickly between, so the rail is
  // icons alone.
  property real textShown: root.sidebar.opened && !!root.sidebar.screen && !!root.screen
    && root.sidebar.screen.name === root.screen.name ? 1 : 0
  Behavior on textShown { NumberAnimation { duration: Style.duration(120) } }
  // Where a row's text starts, past its icon.
  readonly property int textX: root.slot + root.sidebar.textGap

  // The row being dragged, where it would drop, and how far it has moved.
  property int dragFrom: -1
  property int dragTo: -1
  property int dragOver: -1
  property string dragAction: ""
  property string dragGroup: ""
  property real dragDy: 0
  // From one row to the next.
  readonly property real pitch: root.rowHeight + list.spacing
  // How far a press has to move up or down to become a drag.
  readonly property real dragThreshold: Math.round(root.rowHeight * 0.4)
  // Compact height of a group header row.
  readonly property int groupHeaderHeight: Math.max(24, Math.round(root.slot * 0.8))
  // Green online dot colour, matching the theme's `done` colour.
  readonly property color onlineColor: (root.statusColors && root.statusColors.done) ? root.statusColors.done : "#4ade80"

  function endDrag() {
    root.dragFrom = -1
    root.dragTo = -1
    root.dragOver = -1
    root.dragAction = ""
    root.dragGroup = ""
    root.dragDy = 0
  }

  // Pointer position in the list viewport, mapped before dragDy changes the
  // dragged row's transform for this event.
  function pointerInList(mouse, origin) {
    var at = origin.mapToItem(list, mouse.x, mouse.y)
    return { x: at.x, y: at.y, contentY: list.contentY + at.y }
  }

  // The list item at content Y, using delegates' untransformed layout y/height
  // (their slide/drag Translate must not move the drop target).
  function itemIndexAt(contentY) {
    for (var i = 0; i < list.count; i++) {
      var entry = list.itemAtIndex(i)
      if (!entry) continue
      if (contentY >= entry.y && contentY < entry.y + entry.height) return i
    }
    return -1
  }

  // Where the dragged space would drop, from a pointer already in the list.
  function updateDragTarget(pointer) {
    var items = root.sidebar ? root.sidebar.shownItems : []
    var over = pointer ? root.itemIndexAt(pointer.contentY) : -1
    var plan = Spaces.groupDropTarget(items, root.dragFrom, over)
    root.dragOver = plan.action === "none" ? -1 : plan.over
    root.dragAction = plan.action
    root.dragGroup = plan.group || ""
    root.dragTo = plan.action === "reorder" ? plan.to : -1
    return plan
  }

  // The shown items, kept in place as `space watch` updates them (see
  // Spaces.syncModel), so a row isn't remade each time its space changes.
  ListModel {
    id: entries
  }

  function syncEntries() {
    Spaces.syncModel(entries, root.sidebar ? root.sidebar.shownItems : [])
  }

  onSidebarChanged: root.syncEntries()

  Connections {
    target: root.sidebar
    function onShownItemsChanged() { root.syncEntries() }
  }

  // Set while a drop moves the rows, so the ones aside jump to their new
  // places rather than sliding back from the old.
  property bool settling: false

  function reveal() {
    if (root.sidebar.selectedItemIndex >= 0) list.positionViewAtIndex(root.sidebar.selectedItemIndex, ListView.Contain)
  }

  FontMetrics {
    id: nameMetrics
    font.family: root.fontFamily
    font.pixelSize: Style.font.body
  }

  FontMetrics {
    id: detailMetrics
    font.family: root.fontFamily
    font.pixelSize: Style.font.bodySmall
  }

  Connections {
    target: root.sidebar
    function onSelectedItemIndexChanged() { root.reveal() }
    function onShownItemsChanged() { Qt.callLater(root.reveal) }
  }

  // A glyph centred in its box by the ink it draws, not by the cell it takes:
  // Nerd Font icons overhang their cell, and letters sit on a baseline.
  component Glyph: Item {
    id: glyph
    property alias text: label.text
    property alias color: label.color
    property alias font: label.font

    TextMetrics {
      id: ink
      font: label.font
      text: label.text
    }

    Text {
      id: label
      x: Math.round((glyph.width - ink.tightBoundingRect.width) / 2 - ink.tightBoundingRect.x)
      y: Math.round((glyph.height - ink.tightBoundingRect.height) / 2 - (label.baselineOffset + ink.tightBoundingRect.y))
      textFormat: Text.PlainText
    }
  }

  // An icon centred in the icon column.
  component SlotIcon: Glyph {
    property bool lit: false
    width: root.slot
    height: parent.height
    color: lit ? root.accent : root.foreground
    opacity: lit ? 1 : 0.6
    font.family: root.fontFamily
    font.pixelSize: Style.font.icon
  }

  // A row-wide button's box: a control's box around its icon on the rail,
  // widening across the row as the sidebar expands, inset as much at its end
  // as at its start, and as tall throughout. Filled only under the pointer
  // (`lit`).
  component ButtonBox: Rectangle {
    property bool lit: false
    readonly property real inset: (root.slot - root.sidebar.controlSize) / 2
    readonly property real fullWidth: Math.min(parent.width, root.highlightWidth) - inset * 2
    x: Math.round(inset)
    y: Math.round((parent.height - height) / 2)
    width: root.sidebar.controlSize + Math.max(0, fullWidth - root.sidebar.controlSize) * root.expansion
    height: root.sidebar.controlSize
    radius: root.sidebar.badgeRadius
    color: lit ? root.hoverBackground : "transparent"
  }

  // A row's highlight, ending just short of the cut: lighter under the
  // pointer (`lit`), steady for the space you're in (`held`) once the
  // sidebar expands, where the badge alone marks it on the rail.
  component Highlight: Rectangle {
    property bool lit: false
    property bool held: false
    width: Math.min(parent.width, root.highlightWidth)
    // A cell on the rail, however tall the row, growing to it as the
    // sidebar expands.
    height: root.slot + (parent.height - root.slot) * root.expansion
    y: Math.round((parent.height - height) / 2)
    radius: Style.cornerRadius
    color: {
      var base = root.selectedBackground
      var alpha = Math.max(held ? base.a * root.expansion : 0, lit ? root.hoverBackground.a : 0)
      return Qt.rgba(base.r, base.g, base.b, alpha)
    }
  }

  // A widget from `sidebar.space.widgets` on a space's row: a registered bar
  // widget by its id, or a custom QML module, loaded and handed, if it has
  // them, `space` (Spaces.publicSpaceRow), `settings` (the rest of its
  // entry), `foreground`, `accent`, `statusColors` and `maxWidth` (the room
  // on the line). Each is as wide as it would be (`implicitWidth`), or its
  // share of the line when they don't all fit, and as tall as the line; one
  // hidden, or no wider than nothing, takes no room.
  component SpaceWidget: Item {
    id: host
    property var entry: null
    property var space: null
    property real maxWidth: 0
    // Whether a module that fails to load goes unmentioned, as all but one
    // row's do.
    property bool quiet: false
    readonly property string customUrl: Spaces.customModuleUrl(host.entry, root.home)
    readonly property var registered: {
      var registry = root.widgetRegistry
      if (!host.entry || !host.entry.id || host.customUrl || !registry) return null
      var revision = registry.revision
      var widgets = registry.widgets
      return widgets && widgets[host.entry.id] ? widgets[host.entry.id].component : null
    }
    readonly property var item: registryLoader.item || moduleLoader.item
    // Read from the widget, but never bound back to `host.visible`, which
    // `item.visible` follows, so a hidden host can't keep itself hidden.
    readonly property real natural: host.item && host.item.visible ? host.item.implicitWidth : 0

    clip: true

    // Two loaders, since setting `source` clears `sourceComponent`.
    Loader {
      id: registryLoader
      active: !!host.registered
      sourceComponent: host.registered
      width: host.width
      height: host.height
      onLoaded: host.inject()
    }

    Loader {
      id: moduleLoader
      active: !!host.entry && host.customUrl !== ""
      source: active ? host.customUrl : ""
      width: host.width
      height: host.height
      onLoaded: host.inject()
      onStatusChanged: if (status === Loader.Error && !host.quiet) console.warn("omarchy-spaces: couldn't load", host.customUrl)
    }

    onEntryChanged: host.inject()
    onSpaceChanged: host.give("space", host.space)
    onMaxWidthChanged: host.give("maxWidth", host.maxWidth)
    Connections {
      target: root
      function onForegroundChanged() { host.give("foreground", root.foreground) }
      function onAccentChanged() { host.give("accent", root.accent) }
      function onStatusColorsChanged() { host.give("statusColors", root.statusColors) }
    }

    function give(name, value) {
      if (host.item && name in host.item) host.item[name] = value
    }

    function inject() {
      if (!host.item || !host.entry) return
      host.give("settings", host.entry.settings)
      host.give("space", host.space)
      host.give("foreground", root.foreground)
      host.give("accent", root.accent)
      host.give("statusColors", root.statusColors)
      host.give("maxWidth", host.maxWidth)
    }
  }

  Item {
    anchors.fill: parent

    ListView {
      id: list
      anchors.fill: parent
      model: entries
      clip: true
      spacing: 0
      boundsBehavior: Flickable.StopAtBounds
      interactive: root.dragFrom < 0

        delegate: Item {
          id: entryItem
          required property string json
          required property int index
          readonly property var modelData: JSON.parse(json)

          readonly property string kind: modelData.kind || "space"
          readonly property bool isGroup: kind === "group"
          readonly property bool isEmpty: kind === "empty"
          readonly property bool isSpace: kind === "space"
          readonly property var row: isSpace ? modelData.row : null
          // Nested under the space above (Spaces nests one level).
          readonly property bool nested: isSpace && Number(modelData.depth) > 0
          readonly property bool bareNestedIcon: nested && !!icon && !imageIcon
          // Collapsed, every space centres its badge on the rail. Expanded, a
          // nested one lines its badge up with its parent's name, its own
          // name just after it.
          readonly property real collapsedBadgeX: (root.slot - root.badgeSize) / 2
          readonly property real expandedBadgeW: bareNestedIcon ? Math.round(root.badgeSize * 0.58) : root.badgeSize
          readonly property real expandedBadgeX: nested ? root.textX : collapsedBadgeX
          readonly property real badgeX: collapsedBadgeX + (expandedBadgeX - collapsedBadgeX) * root.expansion
          readonly property real badgeW: root.badgeSize + (expandedBadgeW - root.badgeSize) * root.expansion
          readonly property real labelLeft: nested
            ? root.textX + (expandedBadgeX + expandedBadgeW + Style.spacing.xs - root.textX) * root.expansion
            : root.textX
          readonly property int groupTopGap: isGroup && !modelData.first ? Style.spacing.xs : 0

          readonly property bool selected: isSpace && !!row && row.id === root.sidebar.selectedSpaceId
          // Its name is being typed.
          readonly property bool renaming: isSpace && !!row && !!root.controller && root.controller.renaming !== "" && root.controller.renaming === row.id
          readonly property bool menuOpen: isSpace && !!row && !!root.controller && root.controller.menuFor !== "" && root.controller.menuFor === row.id
          // Its icon is being picked: the badge shows the one under the
          // picker's cursor.
          readonly property bool picking: isSpace && !!row && !!root.controller && root.controller.iconFor !== "" && root.controller.iconFor === row.id
          readonly property string icon: isSpace && !!row ? (picking && root.controller.iconPreview ? root.controller.iconPreview : row.icon) : ""
          readonly property bool imageIcon: isSpace && !home && Spaces.isImageIcon(icon)
          readonly property bool home: isSpace && !!row && row.id === "home"
          // A window being dragged over this screen's sidebar would go here if let go of now.
          readonly property bool dropTarget: isSpace && !!row && !!root.windowDrag && !!root.screen
            && root.windowDrag.hoverScreen === root.screen.name
            && root.windowDrag.hoverSpace !== ""
            && root.windowDrag.hoverSpace === row.id && !row.active
          readonly property color hue: !isSpace || home ? root.foreground
            : (Spaces.badgeColor(row.label, root.controller ? root.controller.palette : Spaces.DEFAULT_PALETTE) || root.foreground)
          readonly property bool dragged: isSpace && root.dragFrom === index
          readonly property bool groupDropTarget: isSpace && root.dragFrom >= 0
            && root.dragAction === "group" && root.dragOver === index
          // The space as its widgets see it.
          readonly property var space: isSpace && root.hasWidgets ? Spaces.publicSpaceRow(row) : null
          // Aside, to open the gap a dragged row would drop into.
          property real shift: isSpace ? Spaces.dragShift(index, root.dragFrom, root.dragTo, root.pitch) : 0
          Behavior on shift { enabled: !root.settling; NumberAnimation { duration: Style.duration(120); easing.type: Easing.OutCubic } }

          width: ListView.view.width
          height: isGroup ? root.groupHeaderHeight + groupTopGap
            : isEmpty ? root.slot
            : root.rowHeight
          z: dragged ? 1 : 0
          transform: Translate { y: entryItem.dragged ? root.dragDy : entryItem.shift }

          // ------------------------------------------------ group header
          Item {
            id: groupHeader
            visible: entryItem.isGroup
            x: 0
            y: entryItem.groupTopGap
            width: parent.width
            height: root.groupHeaderHeight

            readonly property bool onlineKnown: entryItem.isGroup && entryItem.modelData.online !== null && entryItem.modelData.online !== undefined
            readonly property bool isOnline: entryItem.isGroup && entryItem.modelData.online === true
            readonly property bool canCreate: entryItem.isGroup && Spaces.canCreateInGroup(entryItem.modelData)
            readonly property bool menuOpen: entryItem.isGroup && !!root.controller && root.controller.menuGroupFor !== "" && root.controller.menuGroupFor === entryItem.modelData.id
            readonly property bool renamingGroup: entryItem.isGroup && !!root.controller && root.controller.groupRenameFor !== "" && root.controller.groupRenameFor === entryItem.modelData.id
            readonly property bool groupDropTarget: entryItem.isGroup && root.dragFrom >= 0
              && root.dragAction === "group" && root.dragGroup === String(entryItem.modelData.id || "")
            readonly property string tip: {
              if (!entryItem.isGroup) return ""
              var label = String(entryItem.modelData.label || "")
              if (!groupHeader.onlineKnown) return label
              return label + " · " + (groupHeader.isOnline ? "connected" : (entryItem.modelData.status || "offline"))
            }

            // Subtle hover highlight (compact box on rail, full width when expanded).
            Rectangle {
              width: Math.min(parent.width, root.highlightWidth)
              height: parent.height
              radius: Style.cornerRadius
              color: groupHeader.groupDropTarget ? root.selectedBackground
                : groupHeader.menuOpen || groupHeader.renamingGroup || (groupMouse.containsMouse && !groupAddMouse.containsMouse) ? root.hoverBackground : "transparent"
              border.width: groupHeader.groupDropTarget ? 1 : 0
              border.color: root.accent
            }

            // Placed before the `+` button's Row so clicking `+` creates a space
            // without toggling collapse.
            MouseArea {
              id: groupMouse
              anchors.fill: parent
              hoverEnabled: true
              acceptedButtons: Qt.LeftButton | Qt.RightButton
              cursorShape: Qt.PointingHandCursor
              onContainsMouseChanged: {
                if (containsMouse) root.showTip(groupHeader.tip, groupHeader.mapToItem(null, 0, groupHeader.height / 2).y)
                else root.hideTip(groupHeader.tip)
              }
              onClicked: function(mouse) {
                if (!entryItem.isGroup) return
                if (mouse.button !== Qt.RightButton) {
                  root.sidebar.toggleGroup(entryItem.modelData.id)
                  return
                }
                // Its provider's menu items, if it reports any, and Rename
                // group… for local groups (see the space row's for the
                // coordinates).
                var groupId = String(entryItem.modelData.id || "")
                var group = (root.sidebar.groups || []).find(function(g) { return g.id === groupId })
                if (!root.controller || Spaces.groupMenuActions(group, groupId).length === 0) return
                var at = groupMouse.mapToItem(null, mouse.x, mouse.y)
                root.controller.openGroupMenu(groupId, at.x, at.y, root.screen)
              }
            }

            // Group icon (monitor for local, server for remote), centred in the rail slot.
            Item {
              width: root.slot
              height: parent.height

              Glyph {
                anchors.fill: parent
                text: entryItem.isGroup ? (entryItem.modelData.icon || "\u{f048b}") : ""
                color: root.foreground
                opacity: groupMouse.containsMouse ? 0.9 : 0.55
                font.family: root.fontFamily
                font.pixelSize: Math.max(12, Math.round(Style.font.icon * 0.82))
              }

              // Compact offline dot on the rail when collapsed (online is the
              // default, so it stays quiet until the sidebar is expanded).
              Rectangle {
                visible: groupHeader.onlineKnown && !groupHeader.isOnline && root.expansion < 0.5
                width: 6
                height: 6
                radius: 3
                x: Math.round(root.slot / 2 + 4)
                y: Math.round(parent.height / 2 + 2)
                color: Qt.rgba(root.foreground.r, root.foreground.g, root.foreground.b, 0.35)
                opacity: 1 - root.expansion * 2
              }
            }

            // Expanded header contents: label, optional offline status, `+`, dot, chevron.
            Row {
              anchors.left: parent.left
              anchors.leftMargin: root.textX
              anchors.right: parent.right
              anchors.rightMargin: Style.spacing.xs
              anchors.verticalCenter: parent.verticalCenter
              spacing: Style.spacing.xs
              opacity: root.textShown

              Text {
                id: groupLabel
                width: Math.max(20, parent.width
                  - (groupStatusText.visible ? groupStatusText.implicitWidth + parent.spacing : 0)
                  - (groupAddBtn.visible ? groupAddBtn.width + parent.spacing : 0)
                  - (groupOnlineDot.visible ? groupOnlineDot.width + parent.spacing : 0)
                  - groupChevron.width - parent.spacing)
                anchors.verticalCenter: parent.verticalCenter
                textFormat: Text.PlainText
                text: entryItem.isGroup ? String(entryItem.modelData.label || "") : ""
                color: root.foreground
                opacity: groupMouse.containsMouse ? 0.9 : 0.6
                font.family: root.fontFamily
                font.pixelSize: Style.font.bodySmall
                font.weight: Font.Medium
                elide: Text.ElideRight
              }

              Text {
                id: groupStatusText
                visible: groupHeader.onlineKnown && !groupHeader.isOnline && String(entryItem.modelData.status || "") !== ""
                anchors.verticalCenter: parent.verticalCenter
                textFormat: Text.PlainText
                text: entryItem.isGroup ? String(entryItem.modelData.status || "") : ""
                color: root.foreground
                opacity: 0.45
                font.family: root.fontFamily
                font.pixelSize: Style.font.caption
              }

              Item {
                id: groupAddBtn
                visible: entryItem.isGroup
                width: 20
                height: 20
                anchors.verticalCenter: parent.verticalCenter

                Rectangle {
                  anchors.fill: parent
                  radius: Style.cornerRadius / 2
                  color: groupHeader.canCreate && groupAddMouse.containsMouse ? root.selectedBackground : "transparent"
                }

                Glyph {
                  anchors.fill: parent
                  // Plus (nf-md-plus).
                  text: "\u{f0415}"
                  color: groupHeader.canCreate && groupAddMouse.containsMouse ? root.accent : root.foreground
                  opacity: groupHeader.canCreate ? (groupAddMouse.containsMouse ? 1 : 0.6) : 0.25
                  font.family: root.fontFamily
                  font.pixelSize: Style.font.bodySmall
                }

                MouseArea {
                  id: groupAddMouse
                  anchors.fill: parent
                  hoverEnabled: true
                  cursorShape: groupHeader.canCreate ? Qt.PointingHandCursor : Qt.ArrowCursor
                  onClicked: function(mouse) {
                    mouse.accepted = true
                    if (entryItem.isGroup && groupHeader.canCreate)
                      root.sidebar.newSpaceInGroup(entryItem.modelData)
                  }
                }
              }

              Rectangle {
                id: groupOnlineDot
                visible: groupHeader.onlineKnown
                width: 6
                height: 6
                radius: 3
                anchors.verticalCenter: parent.verticalCenter
                color: groupHeader.isOnline ? root.onlineColor : Qt.rgba(root.foreground.r, root.foreground.g, root.foreground.b, 0.35)
              }

              Glyph {
                id: groupChevron
                width: 14
                height: 14
                anchors.verticalCenter: parent.verticalCenter
                // nf-md-chevron_right when collapsed, nf-md-chevron_down when open.
                text: entryItem.isGroup && entryItem.modelData.collapsed ? "\u{f0142}" : "\u{f0140}"
                color: root.foreground
                opacity: 0.5
                font.family: root.fontFamily
                font.pixelSize: Style.font.bodySmall
              }
            }
          }

          // ------------------------------------------------ empty group "+ New space"
          Item {
            id: emptyGroupRow
            visible: entryItem.isEmpty
            anchors.fill: parent
            readonly property bool groupDropTarget: entryItem.isEmpty && root.dragFrom >= 0
              && root.dragAction === "group"
              && root.dragGroup === String(entryItem.modelData.group || "")
              && root.dragOver === entryItem.index

            ButtonBox {
              lit: emptyMouse.containsMouse || emptyGroupRow.groupDropTarget
              border.width: emptyGroupRow.groupDropTarget ? 1 : 0
              border.color: root.accent
            }

            SlotIcon {
              text: "\u{f0415}"
              lit: emptyMouse.containsMouse
            }

            Text {
              x: root.textX
              width: parent.width - x - Style.spacing.xs
              height: parent.height
              verticalAlignment: Text.AlignVCenter
              textFormat: Text.PlainText
              text: entryItem.isEmpty ? String(entryItem.modelData.label || "New space") : ""
              color: emptyMouse.containsMouse ? root.accent : root.foreground
              opacity: (emptyMouse.containsMouse ? 1 : 0.55) * root.textShown
              font.family: root.fontFamily
              font.pixelSize: Style.font.bodySmall
              elide: Text.ElideRight
            }

            MouseArea {
              id: emptyMouse
              anchors.fill: parent
              hoverEnabled: true
              cursorShape: Qt.PointingHandCursor
              onContainsMouseChanged: {
                var tip = entryItem.isEmpty ? String(entryItem.modelData.label || "New space") : ""
                if (containsMouse && tip) root.showTip(tip, emptyGroupRow.mapToItem(null, 0, emptyGroupRow.height / 2).y)
                else root.hideTip(tip)
              }
              onClicked: if (entryItem.isEmpty) root.sidebar.newSpaceInGroup(entryItem.modelData)
            }
          }

          // ------------------------------------------------ space row
          Item {
            id: rowItem
            visible: entryItem.isSpace
            anchors.fill: parent

            // The cursor shows while searching; otherwise only under the
            // pointer, or while the row is being renamed or has its menu open.
            Highlight {
              held: !!entryItem.row && entryItem.row.active
              lit: entryItem.renaming || entryItem.menuOpen || entryItem.picking || entryItem.dragged || entryItem.dropTarget || entryItem.groupDropTarget
                || (!(root.controller && root.controller.menuRow) && !(root.controller && root.controller.iconRow) && entryItem.selected && (root.sidebar.searching || rowMouse.containsMouse))
              border.width: entryItem.renaming || entryItem.dropTarget || entryItem.groupDropTarget ? 1 : 0
              border.color: root.accent
            }

            // Its badge: two letters on a tint of its colour, or the icon you
            // picked for it, a glyph in its colour or an emoji; a house for
            // home, which is no folder's. A nested space's glyph or emoji
            // drops its tint as the sidebar expands, to sit beside its name.
            Rectangle {
              id: badge
              x: entryItem.badgeX
              anchors.verticalCenter: parent.verticalCenter
              width: entryItem.badgeW
              height: root.badgeSize
              radius: root.sidebar.badgeRadius
              color: Qt.rgba(entryItem.hue.r, entryItem.hue.g, entryItem.hue.b,
                (entryItem.home || entryItem.imageIcon ? 0.1 : 0.16)
                * (entryItem.bareNestedIcon ? (1 - root.expansion) : 1))
              opacity: !!entryItem.row && entryItem.row.active ? 1 : 1 - 0.45 * (1 - root.expansion)

              // The space you're in, on the rail: bordered in the theme's
              // foreground, fading as the sidebar expands. Drawn over the badge
              // rather than as its border, which would leave the badge's tint
              // a ring short as it faded.
              Rectangle {
                anchors.fill: parent
                visible: !!entryItem.row && entryItem.row.active && root.expansion < 1
                radius: parent.radius
                color: "transparent"
                border.width: 1
                border.color: Qt.rgba(root.foreground.r, root.foreground.g, root.foreground.b, 0.6 * (1 - root.expansion))
              }

              Image {
                id: badgeImage
                visible: entryItem.imageIcon && status === Image.Ready
                anchors.fill: parent
                anchors.margins: Math.max(2, Math.round(root.badgeSize * 0.1))
                source: entryItem.imageIcon ? Spaces.fileUrl(entryItem.icon) : ""
                fillMode: Image.PreserveAspectFit
                smooth: true
                mipmap: true
                asynchronous: true
                cache: true
                sourceSize.width: root.badgeSize * 2
                sourceSize.height: root.badgeSize * 2
              }

              Glyph {
                readonly property bool letters: !entryItem.home && (!entryItem.icon || entryItem.imageIcon)
                visible: !entryItem.imageIcon || badgeImage.status !== Image.Ready
                anchors.fill: parent
                // A house (nf-md-home_outline).
                text: entryItem.home ? "\u{f06a1}" : (!entryItem.imageIcon && entryItem.icon) || Spaces.monogram(entryItem.row ? entryItem.row.label : "")
                color: entryItem.bareNestedIcon && root.expansion > 0.5 ? root.foreground : entryItem.hue
                opacity: entryItem.home ? 0.8
                  : (entryItem.bareNestedIcon && root.expansion > 0.5 ? (!!entryItem.row && entryItem.row.active ? 0.85 : 0.55) : 1)
                font.family: root.fontFamily
                font.pixelSize: entryItem.home ? Style.font.icon
                  : letters ? Math.round(root.badgeSize * 0.42)
                  : Math.round(root.badgeSize * (Spaces.isGlyph(entryItem.icon) ? 0.55 : 0.6))
                font.bold: letters
              }
            }

            // What its agents are doing, on the badge's corner, at full
            // strength however dimmed the badge is.
            StatusDot {
              status: entryItem.row ? entryItem.row.status : ""
              colors: root.controller ? root.controller.statusColors : null
              workingColor: root.foreground
              size: Math.max(6, Math.round(root.badgeSize * 0.28))
              x: badge.x + badge.width - width * 0.7
              y: badge.y - height * 0.3
            }

            // Its name, centred, or above its widgets when any of them shows.
            Item {
              anchors.fill: parent
              anchors.leftMargin: entryItem.labelLeft
              anchors.rightMargin: Style.spacing.rowPaddingX
              opacity: root.textShown

              Text {
                id: nameText
                width: parent.width
                anchors.verticalCenter: parent.verticalCenter
                anchors.verticalCenterOffset: details.shown ? -(root.detailHeight + Style.spacing.xxs) / 2 : 0
                textFormat: Text.PlainText
                text: entryItem.renaming ? root.controller.nameText : (entryItem.row ? entryItem.row.label : "")
                // The search's cursor; otherwise the highlight says which space you're in.
                color: entryItem.selected && root.sidebar.searching ? root.accent : root.foreground
                font.family: root.fontFamily
                font.pixelSize: Style.font.body
                font.bold: !!entryItem.row && entryItem.row.active
                elide: entryItem.renaming ? Text.ElideLeft : Text.ElideRight

                // The keyboard reaches the rename through the controller's
                // panel, so the name draws its own selection, under the text,
                // and its own caret, which a selection hides.
                Rectangle {
                  visible: entryItem.renaming && root.controller.nameSelected
                  z: -1
                  width: Math.min(nameText.contentWidth, nameText.width)
                  height: Style.font.subtitle + Style.spacing.xxs
                  anchors.verticalCenter: parent.verticalCenter
                  radius: Math.max(1, Style.space(2))
                  color: Qt.rgba(root.accent.r, root.accent.g, root.accent.b, 0.3)
                }

                Rectangle {
                  visible: entryItem.renaming && !root.controller.nameSelected
                  x: Math.min(nameText.contentWidth, nameText.width) + 1
                  width: Math.max(1, Style.space(2))
                  height: Style.font.subtitle + Style.spacing.xxs
                  anchors.verticalCenter: parent.verticalCenter
                  color: root.accent

                  SequentialAnimation on opacity {
                    running: entryItem.renaming
                    loops: Animation.Infinite
                    alwaysRunToEnd: false
                    NumberAnimation { to: 1; duration: 0 }
                    PauseAnimation { duration: 530 }
                    NumberAnimation { to: 0; duration: 0 }
                    PauseAnimation { duration: 530 }
                  }
                }
              }

              // Its widgets, side by side, each as wide as it gets
              // (Spaces.widgetWidths); one that takes none takes no gap either.
              Item {
                id: details
                visible: root.hasWidgets
                anchors.top: nameText.bottom
                anchors.topMargin: Style.spacing.xxs
                width: parent.width
                height: root.detailHeight
                clip: true
                readonly property bool shown: details.widths.some(function(w) { return w > 0 })
                // Counts the widgets coming and going, as `count` can change
                // before `itemAt` has the new one.
                property int revision: 0
                readonly property var naturals: {
                  var revision = details.revision
                  var out = []
                  for (var i = 0; i < hosts.count; i++) {
                    var host = hosts.itemAt(i)
                    out.push(host ? host.natural : 0)
                  }
                  return out
                }
                readonly property var widths: Spaces.widgetWidths(details.naturals, details.width, root.widgetGap)

                Repeater {
                  id: hosts
                  model: root.widgets
                  onItemAdded: details.revision++
                  onItemRemoved: details.revision++

                  SpaceWidget {
                    required property var modelData
                    required property int index
                    entry: modelData
                    space: entryItem.space
                    maxWidth: details.width
                    quiet: !entryItem.isSpace || !entryItem.row || entryItem.row.id !== (root.sidebar.shownRows.length > 0 ? root.sidebar.shownRows[0].id : "")
                    x: {
                      var at = 0
                      for (var i = 0; i < index; i++) {
                        var w = details.widths[i] || 0
                        if (w > 0) at += w + root.widgetGap
                      }
                      return at
                    }
                    width: details.widths[index] || 0
                    height: details.height
                  }
                }
              }
            }

            // Click to go there, right-click for the space's menu, drag to
            // reorder it within its group or move it onto another group's
            // header or member row.
            MouseArea {
              id: rowMouse
              // Where the press was, in the list, which doesn't move with the
              // row; and whether it became a drag, which isn't a click.
              property real pressY: 0
              property bool wasDrag: false
              anchors.fill: parent
              hoverEnabled: true
              preventStealing: true
              acceptedButtons: Qt.LeftButton | Qt.RightButton
              cursorShape: entryItem.renaming ? Qt.IBeamCursor
                : entryItem.dragged ? Qt.ClosedHandCursor : Qt.PointingHandCursor
              onContainsMouseChanged: {
                if (!entryItem.row) return
                if (containsMouse && root.dragFrom < 0) root.sidebar.selectById(entryItem.row.id)
                // The rail's tooltip (see tipText).
                var name = entryItem.home ? "home" : String(entryItem.row.label || "")
                if (containsMouse) root.showTip(name, rowItem.mapToItem(null, 0, rowItem.height / 2).y)
                else root.hideTip(name)
              }
              onPressed: function(mouse) {
                rowMouse.wasDrag = false
                rowMouse.pressY = root.pointerInList(mouse, rowMouse).y
              }
              onPositionChanged: function(mouse) {
                if (!(rowMouse.pressedButtons & Qt.LeftButton) || !entryItem.row) return
                // Capture the pointer before changing dragDy, so mapping the
                // row doesn't add this move's translation twice.
                var pointer = root.pointerInList(mouse, rowMouse)
                var dy = pointer.y - rowMouse.pressY
                if (root.dragFrom < 0) {
                  if (entryItem.renaming || root.sidebar.filterText !== ""
                      || !Spaces.startsDrag(entryItem.row, dy, root.dragThreshold)) return
                  if (root.controller) root.controller.closeMenu()
                  root.dragFrom = entryItem.index
                  root.dragOver = -1
                  root.dragAction = ""
                  root.dragGroup = ""
                  root.dragTo = -1
                  rowMouse.wasDrag = true
                }
                if (!entryItem.dragged) return
                root.dragDy = dy
                root.updateDragTarget(pointer)
              }
              onReleased: function(mouse) {
                if (!entryItem.dragged) return
                var from = root.dragFrom
                var items = root.sidebar.shownItems
                // Recompute from the release point, before endDrag moves the
                // row back and clears the target, so it can't go stale.
                var pointer = root.pointerInList(mouse, rowMouse)
                var plan = root.updateDragTarget(pointer)
                var fromId = items[from] && items[from].row ? items[from].row.id : ""
                // The rows move to the new order as the drag ends, in one go;
                // a move to another group uses the menu's own command.
                root.settling = true
                if (plan.action === "reorder") {
                  var toId = items[plan.to] && items[plan.to].row ? items[plan.to].row.id : ""
                  if (fromId && toId && fromId !== toId) root.sidebar.reorderById(fromId, toId)
                } else if (plan.action === "group" && fromId) {
                  if (root.controller) root.controller.moveSpaceToGroup(fromId, plan.group)
                }
                root.endDrag()
                root.settling = false
              }
              onCanceled: if (entryItem.dragged) root.endDrag()
              onClicked: function(mouse) {
                if (!entryItem.row || entryItem.renaming || rowMouse.wasDrag) return
                if (mouse.button !== Qt.RightButton) {
                  root.sidebar.clickById(entryItem.row.id)
                } else if (root.controller && Spaces.rowActions(entryItem.row).length > 0) {
                  // The base covers the screen, so its coordinates are the
                  // screen's, which the menu's surface shares.
                  var at = rowMouse.mapToItem(null, mouse.x, mouse.y)
                  root.controller.openMenu(entryItem.row.id, at.x, at.y, root.screen)
                }
              }
            }
          }
        }

        // The `+`: a new space with a terminal in the folder you are in.
        footer: Item {
          visible: root.showNewSpace
          width: ListView.view ? ListView.view.width : 0
          height: root.showNewSpace ? root.rowHeight : 0

          Item {
            anchors.fill: parent

            ButtonBox {
              lit: plusMouse.containsMouse
            }

            SlotIcon {
              // A plus (nf-md-plus).
              text: "\u{f0415}"
              lit: plusMouse.containsMouse
            }

            Text {
              x: root.textX
              width: parent.width - x
              height: parent.height
              verticalAlignment: Text.AlignVCenter
              textFormat: Text.PlainText
              text: "New space"
              color: plusMouse.containsMouse ? root.accent : root.foreground
              opacity: (plusMouse.containsMouse ? 1 : 0.6) * root.textShown
              font.family: root.fontFamily
              font.pixelSize: Style.font.body
              elide: Text.ElideRight
            }

            MouseArea {
              id: plusMouse
              anchors.fill: parent
              hoverEnabled: true
              cursorShape: Qt.PointingHandCursor
              onClicked: root.sidebar.newSpace()
            }
          }
        }
      }

      Text {
        anchors.centerIn: parent
        width: parent.width
        visible: root.sidebar.shownRows.length === 0 && (root.sidebar.error !== "" || root.sidebar.filterText !== "")
        horizontalAlignment: Text.AlignHCenter
        wrapMode: Text.Wrap
        textFormat: Text.PlainText
        text: root.sidebar.error !== "" ? root.sidebar.error : "No space matches “" + root.sidebar.filterText + "”"
        color: root.foreground
        opacity: 0.7
        font.family: root.fontFamily
        font.pixelSize: Style.font.body
      }
    }

  // Whether a point on this screen (in its logical pixels) is over this
  // sidebar, and which space row it lands on (WindowDrag.qml).
  function dropAt(x, y) {
    var at = root.mapFromItem(null, x, y)
    if (at.x < 0 || at.x >= root.shownWidth || at.y < 0 || at.y >= root.height)
      return { over: false, space: "" }
    var inList = list.mapFromItem(null, x, y)
    if (inList.y < 0 || inList.y >= list.height)
      return { over: true, space: "" }
    var entry = list.itemAt(list.contentX + Math.max(0, Math.min(inList.x, list.width - 1)), list.contentY + inList.y)
    return { over: true, space: entry && entry.isSpace && entry.row ? String(entry.row.id || "") : "" }
  }

  Component.onCompleted: {
    root.syncEntries()
    if (root.windowDrag && root.screen) root.windowDrag.addTarget(root.screen.name, root)
  }
  Component.onDestruction: if (root.windowDrag && root.screen) root.windowDrag.removeTarget(root.screen.name, root)
}
