pragma ComponentBehavior: Bound

import QtQuick
import Quickshell
import qs.Commons
import qs.Commons as Commons
import "Spaces.mjs" as Spaces

// The sidebar's blocks, stacked down it in the order `sidebar.widgets` gives
// (by default its header, the spaces and the search), drawn on the base by
// the left edge (Base.qml). Spaces' own blocks and widgets of yours share
// the column: each block is as tall as its widget would be, or `height`, and
// those with a `weight` (the spaces, by default) share what's left. A widget
// of yours gets `spaces` (SpacesApi.qml), as a tabs widget does, and
// `sidebar`, how far the sidebar is expanded on its screen.
Item {
  id: root

  property var sidebar: null
  property var controller: null
  property var windowDrag: null
  property var sidebarSlot: null
  property var widgetRegistry: null
  property color foreground: Commons.Color.bar.text
  property real shownWidth: width
  property var screen: null

  readonly property string home: Quickshell.env("HOME") || ""
  readonly property var now: root.sidebar ? root.sidebar.now : Spaces.EMPTY
  readonly property string screenName: root.screen ? root.screen.name : ""
  readonly property color accent: Commons.Color.accent
  readonly property color selectedBackground: Commons.Color.menu.selectedBackground
  readonly property color hoverBackground: Qt.rgba(selectedBackground.r, selectedBackground.g, selectedBackground.b, selectedBackground.a * 0.6)
  readonly property var statusColors: root.controller ? root.controller.statusColors : null

  readonly property int margin: root.sidebar ? root.sidebar.inset : Style.spacing.sm
  readonly property int slot: root.sidebar ? root.sidebar.cell : 0
  readonly property real highlightWidth: Math.max(root.slot, root.shownWidth - root.margin * 2)
  readonly property real expansion: root.sidebar
    ? Math.max(0, Math.min(1,
      (root.shownWidth - root.sidebar.railWidth) / Math.max(1, root.sidebar.panelWidth - root.sidebar.railWidth)))
    : 0
  readonly property bool expandedHere: !!root.sidebar && root.sidebar.opened && !!root.sidebar.screen && !!root.screen
    && root.sidebar.screen.name === root.screen.name
  property real textShown: root.expandedHere ? 1 : 0
  Behavior on textShown { NumberAnimation { duration: Style.duration(120) } }

  readonly property var slotConfig: root.sidebarSlot || Spaces.sidebarSlot({}, "com.t4t5.spaces")
  readonly property var spaceWidgets: root.slotConfig.spaceWidgets || []

  SpacesApi {
    id: spacesApi
    now: root.now
    screenName: root.screenName
    sidebar: root.sidebar
    controller: root.controller
    windowDrag: root.windowDrag
    screenOf: function() { return root.screen }
    // The base's window covers its screen.
    windowTop: function() { return 0 }
  }

  // What a widget of yours gets as `sidebar`: whether the sidebar is expanded
  // on its screen, how far (from 0 on the rail to 1), how wide the rail's
  // column of icons is, how much of the block shows as it slides, and the
  // sidebar's search state.
  QtObject {
    id: sidebarApi
    readonly property bool opened: root.expandedHere
    readonly property real expansion: root.expansion
    readonly property int slot: root.slot
    readonly property real visibleWidth: root.highlightWidth
    readonly property bool searching: !!root.sidebar && root.sidebar.searching
    readonly property string filterText: root.sidebar ? root.sidebar.filterText : ""
    readonly property string selectedSpaceId: root.sidebar ? root.sidebar.selectedSpaceId : ""
    function endSearch() { if (root.sidebar) root.sidebar.endSearch() }
  }

  // A widget of yours: a plugin's bar widget by its id, or a QML module of
  // your own (`{ id, type: "qml" }` or `{ source }`), handed what it has
  // properties for once it loads, and again as they change.
  component WidgetHost: Item {
    id: host
    property var entry: null
    property real maxHeight: 0
    readonly property string customUrl: Spaces.customModuleUrl(host.entry, root.home)
    readonly property var registered: {
      var registry = root.widgetRegistry
      if (!host.entry || !host.entry.id || host.customUrl || !registry) return null
      var revision = registry.revision
      var widgets = registry.widgets
      return widgets && widgets[host.entry.id] ? widgets[host.entry.id].component : null
    }
    readonly property var item: registryLoader.item || moduleLoader.item
    property var registeredDropTarget: null

    function syncDropTarget() {
      var next = host.item && typeof host.item.dropAt === "function" ? host.item : null
      if (host.registeredDropTarget === next) return
      if (host.registeredDropTarget && root.windowDrag && root.screenName) {
        root.windowDrag.removeTarget(root.screenName, host.registeredDropTarget)
      }
      host.registeredDropTarget = next
      if (next && root.windowDrag && root.screenName) {
        root.windowDrag.addTarget(root.screenName, next)
      }
    }

    onItemChanged: host.syncDropTarget()
    Component.onDestruction: {
      if (host.registeredDropTarget && root.windowDrag && root.screenName) {
        root.windowDrag.removeTarget(root.screenName, host.registeredDropTarget)
      }
      host.registeredDropTarget = null
    }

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
      onStatusChanged: if (status === Loader.Error) console.warn("omarchy-spaces: couldn't load", host.customUrl)
    }

    onEntryChanged: host.inject()
    onMaxHeightChanged: host.give("maxHeight", host.maxHeight)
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
      host.give("settings", host.entry.settings || {})
      host.give("spaces", spacesApi)
      host.give("sidebar", sidebarApi)
      host.give("foreground", root.foreground)
      host.give("accent", root.accent)
      host.give("statusColors", root.statusColors)
      host.give("maxHeight", host.maxHeight)
    }
  }

  Item {
    id: stack
    anchors.fill: parent
    anchors.margins: root.margin

    property int revision: 0
    readonly property int gap: root.margin
    readonly property var descriptors: {
      var rev = stack.revision
      var out = []
      for (var i = 0; i < blocks.count; i++) {
        var block = blocks.itemAt(i)
        out.push(block ? {
          shown: block.shown,
          weight: block.weight,
          natural: block.natural,
          height: block.explicitHeight,
          minHeight: block.minHeight,
          maxHeight: block.maxHeightLimit,
        } : { shown: false, weight: 0, natural: 0, height: 0, minHeight: 0, maxHeight: 0 })
      }
      return out
    }
    readonly property var heights: Spaces.sidebarBlockHeights(stack.descriptors, stack.height, stack.gap)

    Repeater {
      id: blocks
      model: root.slotConfig.blocks || []
      onItemAdded: stack.revision++
      onItemRemoved: stack.revision++

      Item {
        id: blockHost
        required property var modelData
        required property int index

        readonly property var entry: modelData
        readonly property var entrySettings: (entry && entry.settings) || {}
        readonly property bool isBuiltin: Spaces.isBuiltinSidebarBlock(entry)
        readonly property string builtinId: isBuiltin ? entry.id : ""
        readonly property var item: isBuiltin ? (headerLoader.item || spacesLoader.item || searchLoader.item) : widgetHost.item

        readonly property bool shown: !!item && item.visible
        readonly property real natural: shown ? Math.max(0, Number(item.implicitHeight) || 0) : 0
        readonly property real explicitHeight: typeof entrySettings.height === "number" && entrySettings.height > 0 ? entrySettings.height : 0
        readonly property real weight: typeof entrySettings.weight === "number"
          ? Math.max(0, entrySettings.weight) : builtinId === "spaces" ? 1 : 0
        readonly property real minHeight: typeof entrySettings.minHeight === "number" ? Math.max(0, entrySettings.minHeight) : 0
        readonly property real maxHeightLimit: typeof entrySettings.maxHeight === "number" ? Math.max(0, entrySettings.maxHeight) : 0
        readonly property real budgetHeight: {
          var limit = blockHost.maxHeightLimit
          if (limit > 0) return limit <= 1 ? Math.round(stack.height * limit) : Math.round(limit)
          return stack.height
        }

        width: stack.width
        height: stack.heights[index] || 0
        y: {
          var at = 0
          for (var i = 0; i < index; i++) {
            var h = stack.heights[i] || 0
            if (h > 0) at += h + stack.gap
          }
          return at
        }
        clip: true

        // Spaces' own blocks, each in a Loader of its own so its bindings are
        // set as it's made.
        Loader {
          id: headerLoader
          active: blockHost.builtinId === "header"
          anchors.fill: parent
          sourceComponent: SidebarHeader {
            sidebar: root.sidebar
            screen: root.screen
            settings: blockHost.entrySettings
            foreground: root.foreground
            accent: root.accent
            hoverBackground: root.hoverBackground
            highlightWidth: root.highlightWidth
            textShown: root.textShown
          }
        }

        Loader {
          id: spacesLoader
          active: blockHost.builtinId === "spaces"
          anchors.fill: parent
          sourceComponent: SidebarList {
            sidebar: root.sidebar
            controller: root.controller
            windowDrag: root.windowDrag
            screen: root.screen
            settings: blockHost.entrySettings
            foreground: root.foreground
            shownWidth: root.shownWidth
            widgets: root.spaceWidgets
            widgetRegistry: root.widgetRegistry
          }
        }

        Loader {
          id: searchLoader
          active: blockHost.builtinId === "search"
          anchors.fill: parent
          sourceComponent: SidebarSearch {
            sidebar: root.sidebar
            controller: root.controller
            screen: root.screen
            textShown: root.textShown
            settings: blockHost.entrySettings
            foreground: root.foreground
            accent: root.accent
            hoverBackground: root.hoverBackground
            selectedBackground: root.selectedBackground
            highlightWidth: root.highlightWidth
          }
        }

        WidgetHost {
          id: widgetHost
          visible: !blockHost.isBuiltin
          anchors.fill: parent
          entry: blockHost.isBuiltin ? null : blockHost.entry
          maxHeight: blockHost.budgetHeight
        }
      }
    }
  }
}
