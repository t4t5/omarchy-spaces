pragma ComponentBehavior: Bound

import QtQuick
import Quickshell
import qs.Commons
import qs.Commons as Commons
import "Spaces.mjs" as Spaces

// Composes the sidebar's content inside `Base.qml`'s `sidebarPart`: either a
// full-replacement widget (`sidebar.widget`, mirroring `tabsWidget`), or a
// vertical stack of blocks (`sidebar.widgets`, defaulting to `["spaces",
// "search"]`) where built-in blocks (`header`, `spaces`, `agents`, `search`)
// and custom QML / plugin widgets share one layout and one public API.
Item {
  id: root

  property var sidebar: null
  property var controller: null
  property var sidebarSlot: null
  property var widgetRegistry: null
  property color foreground: Commons.Color.bar.text
  property real shownWidth: width
  property var screen: null

  readonly property string home: Quickshell.env("HOME") || ""
  readonly property var now: root.sidebar ? root.sidebar.now : Spaces.EMPTY
  readonly property string screenName: root.screen ? root.screen.name : ""
  readonly property var live: Spaces.monitorNamed(root.now, root.screenName)
  readonly property color accent: Commons.Color.accent
  readonly property color selectedBackground: Commons.Color.menu.selectedBackground
  readonly property color hoverBackground: Qt.rgba(selectedBackground.r, selectedBackground.g, selectedBackground.b, selectedBackground.a * 0.6)
  readonly property var statusColors: root.controller ? root.controller.statusColors : null
  readonly property var palette: root.controller ? root.controller.palette : Spaces.DEFAULT_PALETTE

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

  readonly property var effectiveBlocks: {
    var list = (root.slotConfig.blocks || []).slice()
    var hasHeader = list.some(function(entry) { return Spaces.isBuiltinSidebarBlock(entry) && entry.id === "header" })
    if (root.sidebar && !root.sidebar.headerOnBar && root.slotConfig.header !== false && !hasHeader) {
      list.unshift({ id: "header", settings: {} })
    }
    return list
  }

  function run(args) {
    Quickshell.execDetached(args)
  }

  // Unified public Spaces API injected as `spaces` into sidebar widgets
  // (built-in `agents`, custom blocks in `sidebar.widgets`, and full
  // replacements in `sidebar.widget`).
  QtObject {
    id: spacesApi
    readonly property int version: 1
    readonly property var space: Spaces.publicSpace(root.now, root.live.space)
    readonly property var spaces: root.now.spaces.map(Spaces.publicSpaceRow)
    readonly property var agents: Spaces.publicAgents(root.now.spaces, root.palette)
    readonly property var tabs: root.live.tabs.map(Spaces.publicTab)
    readonly property string focusedMonitor: root.now.focused
    readonly property var monitors: root.now.monitors.map(function(m) {
      return {
        name: m.name,
        space: m.space,
        tab: m.tab,
        tabs: m.tabs.map(Spaces.publicTab),
      }
    })
    readonly property bool sidebarOpen: root.expandedHere

    function goToSpace(id) { root.run(["space", "go", "--no-warp", String(id)]) }
    function goToTab(target) { root.run(["space", "tab", "go", "--no-warp", String(target)]) }
    function goToWindow(address) { root.run(["space", "window", "go", String(address)]) }
    function newSpace() { if (root.sidebar) root.sidebar.newSpace(); else root.run(["space", "new"]) }
    function newTab() { root.run(["space", "tab", "new"]) }
    function reorderSpace(id, position) { root.run(["space", "reorder", String(id), String(position)]) }
    function renameSpace(id) {
      if (!root.controller) return
      var target = String(id || "")
      if (!target) {
        root.controller.renameSpace()
        return
      }
      var row = root.now.spaces.find(function(r) { return r.id === target })
      if (row) root.controller.startRename(row)
    }
    function openSpaceMenu(id, x, y) {
      if (root.controller) root.controller.openMenu(String(id), x, y, root.screen)
    }
    function toggleSidebar() { if (root.sidebar) root.sidebar.toggleSidebar(root.screen) }
    function search() { if (root.sidebar) root.sidebar.search() }
    function run(args) {
      if (Array.isArray(args) && args.length > 0) root.run(args)
    }
  }

  // Per-screen sidebar geometry and focus helpers injected as `sidebar` into
  // public sidebar widgets so they can adapt smoothly between collapsed rail
  // and expanded panel.
  QtObject {
    id: sidebarApi
    readonly property bool opened: root.expandedHere
    readonly property real shownWidth: root.shownWidth
    readonly property int panelWidth: root.sidebar ? root.sidebar.panelWidth : 0
    readonly property int railWidth: root.sidebar ? root.sidebar.railWidth : 0
    readonly property bool railHidden: !!root.sidebar && root.sidebar.railHidden
    readonly property real expansion: root.expansion
    readonly property real textShown: root.textShown
    readonly property int slot: root.slot
    readonly property int margin: root.margin
    readonly property int badgeSize: root.sidebar ? root.sidebar.badgeSize : 0
    readonly property int badgeRadius: root.sidebar ? root.sidebar.badgeRadius : 0
    readonly property int controlSize: root.sidebar ? root.sidebar.controlSize : 0
    readonly property real highlightWidth: root.highlightWidth
    readonly property int textX: root.slot + (root.sidebar ? root.sidebar.textGap : 0)
    readonly property string screen: root.screenName
    readonly property bool tooltips: !root.sidebar || root.sidebar.tooltips

    function requestKeys(handler, onRelease) {
      if (root.controller) root.controller.requestKeys(handler, onRelease)
    }
    function releaseKeys(handler) {
      if (root.controller) root.controller.releaseKeys(handler || null)
    }
  }

  // Shared helper for hosting a public sidebar widget: either a built-in
  // component (like `AgentsWidget`), a registered bar widget by id, or a
  // custom QML module (`{ id, type: "qml" }` or `{ source }`).
  component PublicWidgetHost: Item {
    id: host
    property var entry: null
    property Component builtinComponent: null
    property real maxHeight: 0
    readonly property string customUrl: host.builtinComponent ? "" : Spaces.customModuleUrl(host.entry, root.home)
    readonly property var registered: {
      var registry = root.widgetRegistry
      if (host.builtinComponent || !host.entry || !host.entry.id || host.customUrl || !registry) return null
      var revision = registry.revision
      var widgets = registry.widgets
      return widgets && widgets[host.entry.id] ? widgets[host.entry.id].component : null
    }
    readonly property var item: builtinLoader.item || registryLoader.item || moduleLoader.item
    readonly property bool found: !!host.item

    Loader {
      id: builtinLoader
      active: !!host.builtinComponent
      sourceComponent: host.builtinComponent
      width: host.width
      height: host.height
      onLoaded: host.inject()
    }

    Loader {
      id: registryLoader
      active: !host.builtinComponent && !!host.registered
      sourceComponent: host.registered
      width: host.width
      height: host.height
      onLoaded: host.inject()
    }

    Loader {
      id: moduleLoader
      active: !host.builtinComponent && !!host.entry && host.customUrl !== ""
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
      function onHoverBackgroundChanged() { host.give("hoverBackground", root.hoverBackground) }
      function onSelectedBackgroundChanged() { host.give("selectedBackground", root.selectedBackground) }
      function onStatusColorsChanged() { host.give("statusColors", root.statusColors) }
      function onPaletteChanged() { host.give("palette", root.palette) }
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
      host.give("hoverBackground", root.hoverBackground)
      host.give("selectedBackground", root.selectedBackground)
      host.give("statusColors", root.statusColors)
      host.give("palette", root.palette)
      host.give("maxHeight", host.maxHeight)
    }
  }

  Component {
    id: agentsComponent
    AgentsWidget {}
  }

  // Full-sidebar replacement (`sidebar.widget`). Falls back to the composed
  // block stack until it loads (or if it never does).
  PublicWidgetHost {
    id: replacementHost
    anchors.fill: parent
    entry: root.slotConfig.widget
    maxHeight: root.height
  }

  // Composed vertical block stack (`sidebar.widgets`).
  Item {
    id: stack
    visible: !replacementHost.found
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
      model: root.effectiveBlocks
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
        // Built-in `agents` uses the public widget host directly so it runs on
        // the exact same API as external sidebar widgets.
        readonly property bool isPublic: !isBuiltin || builtinId === "agents"
        readonly property var item: isPublic ? publicHost.item : (headerLoader.item || spacesLoader.item || searchLoader.item)

        readonly property bool shown: !!item && item.visible
        readonly property real natural: shown ? Math.max(0, Number(item.implicitHeight) || 0) : 0
        readonly property real explicitHeight: typeof entrySettings.height === "number" && entrySettings.height > 0 ? entrySettings.height : 0
        readonly property real weight: {
          if (typeof entrySettings.weight === "number") return Math.max(0, entrySettings.weight)
          if (item && typeof item.sidebarWeight === "number") return Math.max(0, item.sidebarWeight)
          if (item && item.fillHeight === true) return 1
          return builtinId === "spaces" ? 1 : 0
        }
        readonly property real minHeight: {
          if (typeof entrySettings.minHeight === "number") return Math.max(0, entrySettings.minHeight)
          if (item && typeof item.sidebarMinHeight === "number") return Math.max(0, item.sidebarMinHeight)
          return 0
        }
        readonly property real maxHeightLimit: {
          if (typeof entrySettings.maxHeight === "number") return Math.max(0, entrySettings.maxHeight)
          if (item && typeof item.sidebarMaxHeight === "number") return Math.max(0, item.sidebarMaxHeight)
          return 0
        }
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

        // Internal built-in blocks (`header`, `spaces`, `search`). Each has
        // its own Loader so bindings are set before creation.
        Loader {
          id: headerLoader
          active: !blockHost.isPublic && blockHost.builtinId === "header"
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
          active: !blockHost.isPublic && blockHost.builtinId === "spaces"
          anchors.fill: parent
          sourceComponent: SidebarList {
            sidebar: root.sidebar
            controller: root.controller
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
          active: !blockHost.isPublic && blockHost.builtinId === "search"
          anchors.fill: parent
          sourceComponent: SidebarSearch {
            sidebar: root.sidebar
            settings: blockHost.entrySettings
            foreground: root.foreground
            accent: root.accent
            hoverBackground: root.hoverBackground
            selectedBackground: root.selectedBackground
            highlightWidth: root.highlightWidth
          }
        }

        // Public widgets (`agents` built-in + custom QML + plugin widgets).
        PublicWidgetHost {
          id: publicHost
          visible: blockHost.isPublic
          anchors.fill: parent
          entry: blockHost.isPublic ? blockHost.entry : null
          builtinComponent: blockHost.builtinId === "agents" ? agentsComponent : null
          maxHeight: blockHost.budgetHeight
        }
      }
    }
  }
}
