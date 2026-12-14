pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Effects
import Quickshell
import qs.Commons
import qs.Commons as Commons
import "Spaces.mjs" as Spaces

// The active space's tabs, Spaces' own in the `tabs` slot: clicks switch
// tabs, double-clicks rename them inline, right-clicks open the tab menu,
// dragging reorders them along a horizontal bar, and the `+` opens a new one.
// Tabs share the room before the bar's next section progressively: tightening
// padding, eliding long titles, collapsing inactive labels to numeral + icon,
// and finally scrolling horizontally with edge fades when even compact tabs
// exceed the available space.
Item {
  id: root

  property var live: Spaces.monitorNamed(Spaces.EMPTY, "")
  property var bar: null
  property var controller: null
  property string screenName: ""
  property bool vertical: false
  property int barSize: Style.bar.sizeHorizontal
  property point origin: Qt.point(0, 0)
  property real tabsX: 0
  property real maxWidth: Infinity
  property color foreground: Commons.Color.bar.text
  property color accent: Commons.Color.accent
  property color hover: Commons.Color.menu.selectedBackground
  property string fontFamily: Style.font.family
  property int fontSize: Style.font.body
  property real cornerRadius: Style.cornerRadius
  // From the `tabs` settings.
  property var numerals: null
  property bool labels: true
  property bool newTab: true
  // The widgets inside each tab, as bar widget entries (Spaces.tabsSlot),
  // and the bar's widget registry, where a plugin's widget is found.
  property var widgets: []
  property var widgetRegistry: null
  readonly property string home: Quickshell.env("HOME") || ""
  readonly property var statusColors: root.controller ? root.controller.statusColors : null
  readonly property int widgetGap: Style.spacing.xs

  signal goToTab(string target)
  signal newTabRequested()
  signal tabMenuRequested(string id, real x, real y)
  signal reorderRequested(string id, int position)

  // The tabs shown: while one is dragged, as they were when it began, so the
  // drag isn't cut short when an agent's status changes; and once dropped, as
  // they will be, until `space watch` has them so.
  readonly property var model: root.heldTabs || root.live
  property var heldTabs: null
  readonly property var cells: Spaces.tabCells(root.model.tabs, root.model.space === "home")
  readonly property bool showNewTab: !root.vertical && root.newTab && root.model.tabs.length < 10

  // The tab being dragged, where it would drop, and how far it has moved.
  property int dragFrom: -1
  property int dragTo: -1
  property real dragDx: 0
  property var dragWidths: []
  property var dragGaps: []
  readonly property var dragShifts: Spaces.tabShifts(root.dragWidths, root.dragFrom, root.dragTo, root.rowSpacing, root.dragGaps)
  readonly property real dragThreshold: Math.round(root.barSize * 0.4)
  readonly property real rowSpacing: Style.space(1)
  readonly property real normalTabPadding: Style.spacing.lg
  readonly property real compactTabPadding: Style.spacing.xs
  readonly property real minLabelRoom: Math.round(root.fontSize * 1.4) + Style.spacing.sm
  readonly property real fadeWidth: Style.space(20)
  property int layoutRevision: 0

  readonly property real plusRoom: root.showNewTab ? newTabHost.width + (root.cells.length > 0 ? root.rowSpacing : 0) : 0
  readonly property real viewportMaxWidth: root.maxWidth === Infinity ? Infinity : Math.max(0, root.maxWidth - root.plusRoom)

  readonly property var layout: {
    var rev = root.layoutRevision
    if (root.vertical) return { padding: root.normalTabPadding, widths: [], showLabels: [], overflow: false }
    var items = []
    var gapRoom = 0
    for (var i = 0; i < tabRepeater.count; i++) {
      var cell = tabRepeater.itemAt(i)
      if (!cell) continue
      if (cell.gap) {
        gapRoom += cell.gapWidth + root.rowSpacing
      } else {
        items.push({
          natural: cell.naturalContent,
          compact: cell.compactContent,
          canDropLabel: cell.canDropLabel,
          active: cell.current,
          editing: cell.editing,
        })
      }
    }
    var count = items.length
    var room = root.viewportMaxWidth === Infinity
      ? Infinity
      : Math.max(0, root.viewportMaxWidth - gapRoom - root.rowSpacing * Math.max(0, count - 1))
    return Spaces.tabLayout(items, room, {
      normalPadding: root.normalTabPadding,
      compactPadding: root.compactTabPadding,
      minLabelRoom: root.minLabelRoom,
    })
  }
  readonly property real tabPadding: root.layout.padding
  readonly property real contentWidth: stripRow.implicitWidth
  readonly property real viewportWidth: root.vertical ? root.barSize
    : (root.viewportMaxWidth === Infinity ? root.contentWidth : Math.min(root.contentWidth, root.viewportMaxWidth))
  readonly property real scrollX: stripFlick.contentX
  readonly property bool overflowing: !root.vertical && root.contentWidth > root.viewportWidth + 0.5
  readonly property string activeTabId: {
    var tabs = root.model.tabs
    for (var i = 0; i < tabs.length; i++) if (tabs[i].active) return tabs[i].id
    return ""
  }
  readonly property string editingTabId: root.controller ? root.controller.renaming : ""

  implicitWidth: root.vertical ? root.barSize
    : (root.cells.length > 0
      ? root.viewportWidth + (root.showNewTab ? root.rowSpacing + newTabHost.width : 0)
      : (root.showNewTab ? newTabHost.width : 0))
  implicitHeight: root.vertical ? stripColumn.implicitHeight : root.barSize

  function scrollTo(target, animate) {
    var maxScroll = Math.max(0, root.contentWidth - root.viewportWidth)
    var clamped = Math.max(0, Math.min(maxScroll, target))
    scrollAnim.stop()
    if (animate && Math.abs(stripFlick.contentX - clamped) > 0.5) {
      scrollAnim.from = stripFlick.contentX
      scrollAnim.to = clamped
      scrollAnim.start()
    } else {
      stripFlick.contentX = clamped
    }
  }

  function scrollBy(delta) {
    if (!root.overflowing || root.dragFrom >= 0) return
    root.scrollTo(stripFlick.contentX + delta, false)
  }

  function ensureActiveVisible(animate) {
    if (root.vertical || root.dragFrom >= 0) return
    var maxScroll = Math.max(0, root.contentWidth - root.viewportWidth)
    if (maxScroll <= 0) {
      if (stripFlick.contentX !== 0) root.scrollTo(0, false)
      return
    }
    var targetCell = null
    for (var i = 0; i < tabRepeater.count; i++) {
      var cell = tabRepeater.itemAt(i)
      if (!cell || cell.gap) continue
      if (cell.editing) { targetCell = cell; break }
      if (cell.current) targetCell = cell
    }
    if (!targetCell) {
      if (stripFlick.contentX > maxScroll) root.scrollTo(maxScroll, false)
      return
    }
    var next = Spaces.scrollIntoView(stripFlick.contentX, root.viewportWidth, root.contentWidth, targetCell.x, targetCell.width, root.fadeWidth)
    root.scrollTo(next, animate)
  }

  onActiveTabIdChanged: Qt.callLater(function() { root.ensureActiveVisible(true) })
  onEditingTabIdChanged: Qt.callLater(function() { root.ensureActiveVisible(true) })
  onViewportWidthChanged: Qt.callLater(function() { root.ensureActiveVisible(false) })
  onContentWidthChanged: Qt.callLater(function() { root.ensureActiveVisible(false) })

  function startDrag(index) {
    if (root.controller) {
      root.controller.closeMenu()
      root.controller.endNaming(false)
    }
    settling.stop()
    var all = []
    var widths = []
    for (var i = 0; i < tabRepeater.count; i++) {
      var cell = tabRepeater.itemAt(i)
      all.push(cell.width)
      if (!cell.gap) widths.push(cell.width)
    }
    root.dragWidths = widths
    root.dragGaps = Spaces.tabGaps(root.cells, all, root.rowSpacing)
    root.heldTabs = root.model
    root.dragTo = index
    root.dragFrom = index
  }

  function drag(dx) {
    root.dragDx = Spaces.tabDragOffset(root.dragWidths, root.dragFrom, dx, root.rowSpacing, root.dragGaps)
    root.dragTo = Spaces.tabDropIndex(root.dragWidths, root.dragFrom, root.dragDx, root.rowSpacing, root.dragGaps)
  }

  function endDrag() {
    root.dragFrom = -1
    root.dragTo = -1
    root.dragDx = 0
    root.heldTabs = null
  }

  function drop() {
    var from = root.dragFrom
    var to = root.dragTo
    var held = root.heldTabs
    if (from < 0 || !held) return
    root.dragFrom = -1
    root.dragTo = -1
    root.dragDx = 0
    if (from === to) {
      root.heldTabs = null
      return
    }
    root.heldTabs = Spaces.reorderTabs(held, from, to)
    settling.restart()
    root.reorderRequested(held.tabs[from].id, to + 1)
  }

  onLiveChanged: {
    if (!root.heldTabs) return
    if (root.dragFrom < 0) {
      if (root.heldTabs.space !== root.live.space || Spaces.sameTabs(root.heldTabs, root.live)) root.settle()
      return
    }
    var ids = function(model) { return model.space + " " + model.tabs.map(function(tab) { return tab.id }).join(" ") }
    if (ids(root.heldTabs) !== ids(root.live)) Qt.callLater(root.endDrag)
  }

  function settle() {
    settling.stop()
    if (root.dragFrom < 0) root.heldTabs = null
  }

  Timer {
    id: settling
    interval: 1000
    onTriggered: root.settle()
  }

  // Where the tabs take the mouse. The bar lays an area of its own over each
  // widget, to drag it along the bar, which a press on a tab would go to
  // first; this lies over that one, in the bar's window, where the tabs are.
  // The `+` stays under the bar's, to drag the widget by.
  Item {
    id: tabMouse
    parent: root.QsWindow.contentItem || root
    visible: root.visible && stripBar.visible && root.cells.length > 0
    z: 1
    x: parent === root ? 0 : root.origin.x + root.tabsX
    y: parent === root ? 0 : root.origin.y
    width: root.viewportWidth
    height: root.barSize

    WheelHandler {
      enabled: root.overflowing
      acceptedDevices: PointerDevice.Mouse | PointerDevice.TouchPad
      onWheel: function(event) {
        var delta = Math.abs(event.pixelDelta.x) > Math.abs(event.pixelDelta.y)
          ? -event.pixelDelta.x
          : event.pixelDelta.y !== 0 ? -event.pixelDelta.y
          : Math.abs(event.angleDelta.x) > Math.abs(event.angleDelta.y)
            ? -event.angleDelta.x / 3
            : -event.angleDelta.y / 3
        if (delta !== 0) root.scrollBy(delta)
        event.accepted = true
      }
    }
  }

  Row {
    id: stripBar
    visible: !root.vertical
    height: root.barSize
    spacing: root.rowSpacing

    Item {
      id: stripViewport
      visible: root.cells.length > 0
      width: root.viewportWidth
      height: root.barSize
      readonly property bool fadeLeft: root.overflowing && stripFlick.contentX > 1
      readonly property bool fadeRight: root.overflowing && stripFlick.contentX < root.contentWidth - root.viewportWidth - 1
      // The layer follows the fades a step later, never during a geometry
      // change: the fades flip as the viewport resizes, and switching the
      // layer off then deletes its MultiEffect, a geometry listener on this
      // item, while Qt is still calling a copy of its listeners, so Quickshell
      // crashes (QTBUG-54732).
      readonly property bool fadeWanted: stripViewport.fadeLeft || stripViewport.fadeRight
      property bool fading: false
      function syncFading() { stripViewport.fading = stripViewport.fadeWanted }
      onFadeWantedChanged: Qt.callLater(stripViewport.syncFading)
      Component.onCompleted: Qt.callLater(stripViewport.syncFading)

      layer.enabled: stripViewport.fading
      layer.effect: MultiEffect {
        maskEnabled: true
        maskSource: fadeMask
        maskThresholdMin: 0.0
        maskSpreadAtMin: 1.0
      }

      Flickable {
        id: stripFlick
        anchors.fill: parent
        clip: true
        interactive: false
        boundsBehavior: Flickable.StopAtBounds
        contentWidth: stripRow.implicitWidth
        contentHeight: root.barSize
        flickableDirection: Flickable.HorizontalFlick

        NumberAnimation {
          id: scrollAnim
          target: stripFlick
          property: "contentX"
          duration: Style.duration(150)
          easing.type: Easing.OutCubic
        }

        Row {
          id: stripRow
          height: root.barSize
          spacing: root.rowSpacing

          Repeater {
            id: tabRepeater
            model: root.vertical ? [] : root.cells
            onItemAdded: root.layoutRevision++
            onItemRemoved: root.layoutRevision++

            TabCell {
              id: cellHost
              required property var modelData
              cell: modelData
              mouseLayer: tabMouse
              assignedWidth: cellHost.tab && cellHost.tabIndex >= 0 && cellHost.tabIndex < root.layout.widths.length
                ? root.layout.widths[cellHost.tabIndex] : 0
              showLabel: !cellHost.tab || cellHost.tabIndex < 0 || cellHost.tabIndex >= root.layout.showLabels.length
                ? true : root.layout.showLabels[cellHost.tabIndex]
              dragged: cellHost.tab !== null && root.dragFrom === cellHost.tabIndex
              shift: cellHost.tab ? root.dragShifts.tabs[cellHost.tabIndex] || 0
                : root.dragShifts.gaps[modelData.before] || 0
              onDragMoved: function(dx) {
                if (!cellHost.tab) return
                if (root.dragFrom < 0) {
                  if (root.model.tabs.length < 2 || Math.abs(dx) < root.dragThreshold) return
                  root.startDrag(cellHost.tabIndex)
                }
                if (cellHost.dragged) root.drag(dx)
              }
              onDropped: Qt.callLater(root.drop)
              onDragCanceled: root.endDrag()
            }
          }
        }
      }

      // Soft alpha mask at clipped edges when the strip scrolls horizontally.
      Item {
        id: fadeMask
        visible: false
        width: stripViewport.width
        height: stripViewport.height
        layer.enabled: stripViewport.fading
        readonly property real stopSize: Math.min(0.25, root.fadeWidth / Math.max(1, width))

        Rectangle {
          anchors.fill: parent
          gradient: Gradient {
            orientation: Gradient.Horizontal
            GradientStop { position: 0.0; color: stripViewport.fadeLeft ? "transparent" : "white" }
            GradientStop { position: fadeMask.stopSize; color: "white" }
            GradientStop { position: 1.0 - fadeMask.stopSize; color: "white" }
            GradientStop { position: 1.0; color: stripViewport.fadeRight ? "transparent" : "white" }
          }
        }
      }
    }

    Item {
      id: newTabHost
      visible: root.showNewTab
      width: newTabLabel.implicitWidth + root.normalTabPadding * 2
      height: root.barSize

      Rectangle {
        anchors.fill: parent
        anchors.margins: Style.spacing.xs
        radius: root.cornerRadius
        color: newTabMouse.containsMouse ? root.hover : "transparent"
      }

      Text {
        id: newTabLabel
        anchors.fill: parent
        anchors.leftMargin: root.normalTabPadding
        anchors.rightMargin: root.normalTabPadding
        verticalAlignment: Text.AlignVCenter
        horizontalAlignment: Text.AlignHCenter
        textFormat: Text.PlainText
        text: "+"
        color: root.foreground
        opacity: 0.6
        font.family: root.fontFamily
        font.pixelSize: root.fontSize
      }

      MouseArea {
        id: newTabMouse
        anchors.fill: parent
        hoverEnabled: true
        cursorShape: Qt.PointingHandCursor
        onClicked: root.newTabRequested()
      }
    }
  }

  Column {
    id: stripColumn
    visible: root.vertical

    Repeater {
      model: root.vertical ? root.cells : []

      TabCell {
        required property var modelData
        cell: modelData
      }
    }
  }

  // A widget from `tabs.widgets` inside a tab: a registered bar widget by its
  // id, or a custom QML module, loaded and handed, if it has them, `tab`
  // (Spaces.publicTab), `settings` (the rest of its entry), `foreground`,
  // `accent`, `statusColors` and `maxWidth` (the room inside the tab). Each is
  // as wide as it would be (`implicitWidth`), or its share when they don't all
  // fit; one hidden, or no wider than nothing, takes no room.
  component TabWidget: Item {
    id: host
    property var entry: null
    property var tab: null
    property real maxWidth: 0
    // Whether a module that fails to load goes unmentioned, as all but one
    // tab's do.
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
    readonly property real natural: host.item && host.item.visible ? Math.max(0, host.item.implicitWidth) : 0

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
    onTabChanged: host.give("tab", host.tab)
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
      host.give("tab", host.tab)
      host.give("foreground", root.foreground)
      host.give("accent", root.accent)
      host.give("statusColors", root.statusColors)
      host.give("maxWidth", host.maxWidth)
    }
  }

  // One tab, or an empty number on `home`: draws its numeral, widgets, label,
  // status dot, and inline rename field, and handles clicks, double-clicks,
  // menus, and drag-to-reorder.
  component TabCell: Item {
    id: button

    property var cell: null
    readonly property var tab: cell && cell.tab ? cell.tab : null
    readonly property int tabIndex: button.tab ? cell.index : -1
    readonly property int slot: button.tab ? button.tab.slot : (button.cell ? button.cell.gap : 0)
    readonly property bool gap: !button.tab
    readonly property bool gapRun: button.gap && !!button.cell && !!button.cell.run
    readonly property bool current: !!button.tab && button.tab.active
    readonly property string status: button.tab ? button.tab.status : ""
    readonly property bool editing: !!button.tab && !!root.controller && root.controller.renaming === button.tab.id
    readonly property bool menuOpen: !!button.tab && !!root.controller && root.controller.menuTabFor === button.tab.id
      && !!root.controller.menuScreen && root.controller.menuScreen.name === root.screenName

    readonly property bool hasWidgets: !root.vertical && !button.gap && root.widgets.length > 0
    readonly property var publicTab: button.hasWidgets ? Spaces.publicTab(button.tab) : null
    readonly property bool widgetsShown: button.hasWidgets && !button.editing && tabWidgets.totalWidth > 0

    property real assignedWidth: 0
    property bool showLabel: true

    readonly property string numberText: Spaces.numeralFor(button.slot, root.numerals)
    readonly property string fallbackSlot: button.slot > 0 ? String(button.slot) : "·"
    readonly property string labelText: root.labels && button.tab ? button.tab.label : ""
    readonly property string visibleLabelText: button.showLabel ? button.labelText : ""
    readonly property string displayText: {
      if (button.gap) return button.gapRun ? "…" : (button.numberText || button.fallbackSlot)
      if (root.vertical) return button.numberText || button.fallbackSlot
      // The numeral is drawn before the widgets.
      if (button.widgetsShown) return button.visibleLabelText
      if (!button.numberText && !button.visibleLabelText) return button.fallbackSlot
      return button.numberText + (button.numberText && button.visibleLabelText ? " " : "") + button.visibleLabelText
    }
    readonly property string tooltipText: !root.vertical && !button.gap && button.labelText !== ""
      && (!button.showLabel || label.truncated)
      ? button.labelText : ""

    property Item mouseLayer: null
    property bool dragged: false
    signal dragMoved(real dx)
    signal dropped()
    signal dragCanceled()

    property real shift: 0
    Behavior on shift { NumberAnimation { duration: Style.duration(120); easing.type: Easing.OutCubic } }
    z: button.dragged ? 1 : 0
    transform: Translate { x: button.dragged ? root.dragDx : button.shift }

    // Metrics independent of `showLabel` and `width`, so `root.layout` can
    // compute widths without binding loops.
    TextMetrics {
      id: numberMetrics
      font: label.font
      text: button.numberText || button.fallbackSlot
    }
    TextMetrics {
      id: labelMetrics
      font: label.font
      text: button.labelText
    }
    TextMetrics {
      id: fullTextMetrics
      font: label.font
      text: button.numberText + (button.numberText && button.labelText ? " " : "") + button.labelText
    }
    TextMetrics {
      id: gapMetrics
      font: label.font
      text: button.gapRun ? "…" : (button.numberText || button.fallbackSlot)
    }

    readonly property real dotRoom: button.status !== "" && !root.vertical ? dot.width + Style.spacing.sm : 0
    // How far the numeral and widgets push the label along.
    readonly property real widgetsRoom: button.widgetsShown
      ? (widgetNumber.visible ? widgetNumber.implicitWidth : 0) + tabWidgets.totalWidth + (button.displayText !== "" ? Style.spacing.sm : 0)
      : 0

    readonly property real numberW: Math.ceil(Math.max(numberMetrics.width, numberMetrics.advanceWidth))
    readonly property real labelW: Math.ceil(Math.max(labelMetrics.width, labelMetrics.advanceWidth))
    readonly property real fullTextW: Math.ceil(Math.max(fullTextMetrics.width, fullTextMetrics.advanceWidth))
    readonly property real gapWidth: Math.ceil(Math.max(gapMetrics.width, gapMetrics.advanceWidth)) + root.normalTabPadding * 2

    readonly property bool canDropLabel: !button.editing && !button.gap && button.labelText !== ""
      && (button.numberText !== "" || button.widgetsShown)
    readonly property real coreWidth: {
      if (button.widgetsShown) {
        return (widgetNumber.visible ? widgetNumber.implicitWidth : 0) + tabWidgets.totalWidth + button.dotRoom
      }
      if (button.numberText !== "" || button.labelText === "") {
        return button.numberW + button.dotRoom
      }
      // Numerals and icons are both off: keep enough room for a short prefix.
      return Math.min(button.labelW, Math.round(root.fontSize * 3)) + button.dotRoom
    }
    readonly property real fullContentWidth: {
      if (button.widgetsShown) {
        return button.coreWidth + (button.labelText !== "" ? Style.spacing.sm + button.labelW : 0)
      }
      if (button.labelText === "") return button.numberW + button.dotRoom
      return button.fullTextW + button.dotRoom
    }
    readonly property real naturalContent: button.editing
      ? editor.implicitWidth + button.dotRoom
      : Math.min(button.fullContentWidth, Math.max(button.coreWidth, Style.space(220) - root.normalTabPadding * 2))
    readonly property real compactContent: button.editing ? button.naturalContent : button.coreWidth

    width: root.vertical ? root.barSize
      : button.gap ? button.gapWidth
      : button.assignedWidth > 0 ? button.assignedWidth : (button.naturalContent + root.normalTabPadding * 2)
    height: root.vertical ? Style.space(26) : root.barSize

    Rectangle {
      anchors.fill: parent
      anchors.margins: Style.spacing.xs
      radius: root.cornerRadius
      color: button.editing ? Qt.rgba(root.accent.r, root.accent.g, root.accent.b, 0.08)
        : button.menuOpen || button.dragged || (mouse.containsMouse && !button.current && root.dragFrom < 0) ? root.hover : "transparent"
      border.width: button.editing ? Math.max(1, Style.space(1)) : 0
      border.color: Qt.rgba(root.accent.r, root.accent.g, root.accent.b, 0.6)
    }

    Item {
      anchors.fill: parent
      clip: true

      Text {
        id: widgetNumber
        visible: button.widgetsShown && button.numberText !== ""
        x: root.tabPadding
        anchors.verticalCenter: parent.verticalCenter
        textFormat: Text.PlainText
        text: button.numberText + " "
        color: label.color
        opacity: label.opacity
        font: label.font
      }

      // Its widgets, side by side, each as wide as it gets
      // (Spaces.widgetWidths); one that takes none takes no gap either.
      // Visibility tracks `hasWidgets && !editing`, never `totalWidth`, so
      // hidden children can't deadlock their own `visible`.
      Item {
        id: tabWidgets
        visible: button.hasWidgets && !button.editing
        x: root.tabPadding + (widgetNumber.visible ? widgetNumber.implicitWidth : 0)
        width: tabWidgets.shownWidth
        height: parent.height
        property int revision: 0
        readonly property var naturals: {
          var revision = tabWidgets.revision
          var out = []
          for (var i = 0; i < tabWidgetHosts.count; i++) {
            var host = tabWidgetHosts.itemAt(i)
            out.push(host ? host.natural : 0)
          }
          return out
        }
        readonly property real totalWidth: Spaces.sumWidths(tabWidgets.naturals, root.widgetGap)
        readonly property real room: Math.max(0, button.width - root.tabPadding * 2 - (widgetNumber.visible ? widgetNumber.implicitWidth : 0) - button.dotRoom)
        readonly property var widths: Spaces.widgetWidths(tabWidgets.naturals, tabWidgets.room, root.widgetGap)
        readonly property real shownWidth: Spaces.sumWidths(tabWidgets.widths, root.widgetGap)

        Repeater {
          id: tabWidgetHosts
          model: button.hasWidgets ? root.widgets : []
          onItemAdded: tabWidgets.revision++
          onItemRemoved: tabWidgets.revision++

          TabWidget {
            required property var modelData
            required property int index
            entry: modelData
            tab: button.publicTab
            maxWidth: tabWidgets.room
            quiet: button.tabIndex !== 0
            x: {
              var at = 0
              for (var i = 0; i < index; i++) {
                var w = tabWidgets.widths[i] || 0
                if (w > 0) at += w + root.widgetGap
              }
              return at
            }
            width: tabWidgets.widths[index] || 0
            height: tabWidgets.height
          }
        }
      }

      Text {
        id: label
        visible: !button.editing && (!button.widgetsShown || button.displayText !== "")
        x: root.vertical ? 0 : root.tabPadding + button.widgetsRoom
        width: Math.max(0, parent.width - (root.vertical ? 0 : root.tabPadding * 2 + button.widgetsRoom + button.dotRoom))
        height: parent.height
        verticalAlignment: Text.AlignVCenter
        horizontalAlignment: button.widgetsShown ? Text.AlignLeft : Text.AlignHCenter
        textFormat: Text.PlainText
        text: button.displayText
        elide: Text.ElideRight
        color: button.current ? root.accent : root.foreground
        opacity: button.current ? 1 : button.gap ? 0.3 : 0.6
        font.family: root.fontFamily
        font.pixelSize: root.fontSize
        font.bold: button.current
      }
    }

    Row {
      id: editor
      visible: button.editing && !root.vertical
      x: root.tabPadding
      anchors.verticalCenter: parent.verticalCenter

      Text {
        id: editNumber
        visible: button.numberText !== ""
        textFormat: Text.PlainText
        text: button.numberText + " "
        color: label.color
        font: label.font
      }

      Text {
        id: editName
        readonly property real numberRoom: editNumber.visible ? editNumber.implicitWidth : 0
        readonly property real room: Math.max(Style.space(40), Style.space(220) - root.tabPadding * 2 - numberRoom - button.dotRoom - caret.width - 1)
        width: text === "" ? placeholder.x + placeholder.implicitWidth : Math.min(implicitWidth, room)
        textFormat: Text.PlainText
        text: button.editing && root.controller ? root.controller.nameText : ""
        elide: Text.ElideLeft
        color: label.color
        font: label.font
        readonly property bool selected: button.editing && !!root.controller && root.controller.nameSelected && text !== ""

        Text {
          id: placeholder
          visible: editName.text === ""
          x: caret.x + caret.width
          anchors.verticalCenter: parent.verticalCenter
          textFormat: Text.PlainText
          text: "name"
          color: root.foreground
          opacity: 0.35
          font.family: root.fontFamily
          font.pixelSize: root.fontSize
        }

        Rectangle {
          visible: editName.selected
          z: -1
          width: editName.contentWidth
          height: root.fontSize + Style.spacing.xxs
          anchors.verticalCenter: parent.verticalCenter
          radius: Math.max(1, Style.space(2))
          color: Qt.rgba(root.accent.r, root.accent.g, root.accent.b, 0.3)
        }

        Rectangle {
          id: caret
          visible: button.editing && !editName.selected
          x: editName.contentWidth + 1
          width: Math.max(1, Style.space(2))
          height: root.fontSize + Style.spacing.xxs
          anchors.verticalCenter: parent.verticalCenter
          color: root.accent

          SequentialAnimation on opacity {
            running: button.editing
            loops: Animation.Infinite
            alwaysRunToEnd: false
            NumberAnimation { to: 1; duration: 0 }
            PauseAnimation { duration: 530 }
            NumberAnimation { to: 0; duration: 0 }
            PauseAnimation { duration: 530 }
          }
        }
      }
    }

    StatusDot {
      id: dot
      status: button.status
      colors: root.controller ? root.controller.statusColors : null
      workingColor: root.foreground
      size: Math.max(5, Math.round(root.fontSize * 0.45))
      x: root.vertical ? parent.width * 0.7
        : button.editing ? editor.x + editor.implicitWidth + Style.spacing.sm
        : button.widgetsShown && button.displayText === ""
          ? tabWidgets.x + tabWidgets.shownWidth + Style.spacing.sm
        : label.x + Math.min(label.contentWidth, label.width) + Style.spacing.sm
      y: root.vertical ? Style.spacing.xs : (parent.height - height) / 2
    }

    MouseArea {
      id: mouse
      property real pressX: 0
      property bool wasDrag: false
      readonly property real visibleLeft: Math.max(0, button.x - root.scrollX)
      readonly property real visibleRight: Math.min(root.viewportWidth, button.x + button.width - root.scrollX)
      readonly property bool tooltipHovered: containsMouse && !button.editing && root.dragFrom < 0
      parent: button.mouseLayer || button
      visible: !button.mouseLayer || visibleRight > visibleLeft
      x: button.mouseLayer ? visibleLeft : 0
      width: button.mouseLayer ? Math.max(0, visibleRight - visibleLeft) : button.width
      height: button.height
      hoverEnabled: true
      preventStealing: true
      cursorShape: button.editing ? Qt.IBeamCursor : button.dragged ? Qt.ClosedHandCursor : Qt.PointingHandCursor
      acceptedButtons: !root.vertical && !!button.tab ? Qt.LeftButton | Qt.RightButton : Qt.LeftButton
      function syncTooltip() {
        if (!root.bar) return
        if (mouse.tooltipHovered && button.tooltipText !== "") root.bar.showTooltip(mouse, button.tooltipText)
        else root.bar.hideTooltip(mouse)
      }
      onTooltipHoveredChanged: mouse.syncTooltip()
      Connections {
        target: button
        function onTooltipTextChanged() { mouse.syncTooltip() }
      }
      Component.onDestruction: if (root.bar) root.bar.hideTooltip(mouse)
      onPressed: function(event) {
        mouse.wasDrag = false
        mouse.pressX = mouse.x + event.x
      }
      onPositionChanged: function(event) {
        if (!button.mouseLayer || button.editing || !(mouse.pressedButtons & Qt.LeftButton)) return
        button.dragMoved(mouse.x + event.x - mouse.pressX)
        if (button.dragged) mouse.wasDrag = true
      }
      onReleased: if (button.dragged) button.dropped()
      onCanceled: if (button.dragged) button.dragCanceled()
      onClicked: function(event) {
        if (button.editing || mouse.wasDrag) return
        if (event.button !== Qt.RightButton) {
          root.goToTab(button.tab ? button.tab.id : String(button.cell.gap))
          return
        }
        var at = mouse.mapToItem(null, event.x, event.y)
        root.tabMenuRequested(button.tab.id, at.x, at.y)
      }
      onDoubleClicked: function(event) {
        if (!root.vertical && !button.editing && event.button === Qt.LeftButton && button.tab && root.controller) {
          root.controller.renameTab(button.tab.id)
        }
      }
    }
  }
}
