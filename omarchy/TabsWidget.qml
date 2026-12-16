pragma ComponentBehavior: Bound

import QtQuick
import QtQuick.Shapes
import Quickshell
import qs.Commons
import qs.Commons as Commons
import qs.Ui
import "Spaces.mjs" as Spaces

// The Spaces bar frame on Omarchy's bar, in place of its menu and workspaces.
//
// The bar parts where the windows begin, by the sidebar's rail or by the whole
// sidebar. Before that line it draws the shaded recess and, when first in the
// left section, the sidebar's header (BarHeader.qml). Past it, from a rounded
// corner, it draws its `tabs` slot, sliding with the windows as the sidebar
// opens.
//
// The `tabs` slot (Spaces.tabsSlot) shows Spaces' own tabs, set by the `tabs`
// key (`false` hides them), or the bar widget or custom QML module in
// `tabsWidget` (which wins if both are set), getting the bar, its settings,
// `maxWidth`, and `spaces` (below), as one on the bar does.
BarWidget {
  id: root
  moduleName: "com.t4t5.spaces"

  readonly property string home: Quickshell.env("HOME") || ""
  readonly property var watchState: root.service && root.service.watch ? root.service.watch.now : Spaces.EMPTY
  readonly property var live: Spaces.monitorNamed(root.watchState, root.screenName)
  readonly property bool ignored: root.live.ignored === true
  visible: !root.ignored
  readonly property color foreground: root.bar ? root.bar.barForeground : Commons.Color.bar.text
  readonly property color accent: Commons.Color.accent
  readonly property color hover: Commons.Color.menu.selectedBackground
  readonly property string fontFamily: root.bar ? root.bar.fontFamily : Style.font.family
  readonly property int fontSize: Style.font.body
  readonly property real padding: root.vertical ? 0 : Style.spaceReal(4)
  // The space's corner rounds as Hyprland rounds windows.
  readonly property real cornerRadius: Style.cornerRadius

  readonly property var tabsSlot: Spaces.tabsSlot(root.settings, root.moduleName)
  // Spaces' own tabs' settings, from `tabs`.
  readonly property var tabsSettings: root.tabsSlot.settings
  function checkTabsSlot() {
    if (root.tabsSlot.misplaced) console.warn("omarchy-spaces: `tabs` holds Spaces' own tabs' settings; put another widget in `tabsWidget`")
  }
  onTabsSlotChanged: root.checkTabsSlot()

  implicitWidth: root.ignored ? 0 : (root.vertical ? root.barSize : tabsHost.x + tabsHost.implicitWidth + root.padding)
  implicitHeight: root.ignored ? 0 : (root.vertical ? tabsHost.implicitHeight : root.barSize)

  function run(args) {
    Quickshell.execDetached(args)
  }

  // The service, which runs the one `space watch` and holds the sidebar.
  readonly property var service: {
    var shell = root.bar ? root.bar.shell : null
    if (!shell || typeof shell.serviceFor !== "function") return null
    var services = shell.services
    return shell.serviceFor("com.t4t5.spaces")
  }
  readonly property var sidebar: root.service && root.service.sidebar ? root.service.sidebar : null
  readonly property var controller: root.service && root.service.controller ? root.service.controller : null

  // Where this widget sits on its bar, which spans its screen, and how far
  // right its tabs may reach before the next section (centerBegin, centerBox,
  // or rightModules) or any left-section siblings after it.
  property point origin: Qt.point(0, 0)
  property real obstacleEdge: Infinity
  property real trailingLeftWidth: 0
  property bool placeQueued: false
  property bool measureQueued: false
  function place() {
    root.placeQueued = false
    var content = root.QsWindow.contentItem
    if (content) root.origin = content.mapFromItem(root, 0, 0)
    root.measureBar()
  }
  function placeLater() {
    if (root.placeQueued) return
    root.placeQueued = true
    Qt.callLater(root.place)
  }
  function measureLater() {
    if (root.measureQueued) return
    root.measureQueued = true
    Qt.callLater(root.measureBar)
  }
  property var followed: []
  property var barGeomWatched: []
  property var barTreeWatched: []
  property var barLeftSection: null
  property var barLeftSlot: null
  property var barContainer: null
  function unfollow() {
    for (var item of root.followed) {
      if (!item) continue
      item.xChanged.disconnect(root.placeLater)
      item.yChanged.disconnect(root.placeLater)
      item.parentChanged.disconnect(root.follow)
    }
    root.followed = []
  }
  function unwatchBar() {
    for (var item of root.barGeomWatched) {
      if (!item) continue
      if (item.xChanged) item.xChanged.disconnect(root.measureLater)
      if (item.widthChanged) item.widthChanged.disconnect(root.measureLater)
      if (item.visibleChanged) item.visibleChanged.disconnect(root.measureLater)
      if (item.activeChanged) item.activeChanged.disconnect(root.measureLater)
      if (item.drawnChanged) item.drawnChanged.disconnect(root.measureLater)
    }
    for (var node of root.barTreeWatched) {
      if (!node) continue
      if (node.childrenChanged) node.childrenChanged.disconnect(root.watchBarLater)
    }
    root.barGeomWatched = []
    root.barTreeWatched = []
    root.barLeftSection = null
    root.barLeftSlot = null
    root.barContainer = null
  }
  property bool watchBarQueued: false
  function watchBarLater() {
    if (root.watchBarQueued) return
    root.watchBarQueued = true
    Qt.callLater(root.watchBar)
  }
  function watchBar() {
    root.watchBarQueued = false
    root.unwatchBar()
    if (root.vertical) {
      root.obstacleEdge = Infinity
      root.trailingLeftWidth = 0
      return
    }
    // Locate LeftModules (`ModuleList` with `region === "left"`, not our own
    // `ModuleSlot`, which also has `region === "left"`) and the `horizontalBar`
    // container holding LeftModules, CenterModules, and RightModules.
    var leftSection = null
    var leftSlot = null
    for (var cur = root; cur && cur.parent; cur = cur.parent) {
      if ("region" in cur.parent && cur.parent.region === "left" && "listRows" in cur.parent) {
        leftSection = cur.parent
        leftSlot = cur
        break
      }
    }
    var container = leftSection ? leftSection.parent : null
    root.barLeftSection = leftSection
    root.barLeftSlot = leftSlot
    root.barContainer = container

    var geom = []
    var tree = []
    function addGeom(item) {
      if (!item || geom.indexOf(item) >= 0) return
      if (item.xChanged) item.xChanged.connect(root.measureLater)
      if (item.widthChanged) item.widthChanged.connect(root.measureLater)
      if (item.visibleChanged) item.visibleChanged.connect(root.measureLater)
      if (item.activeChanged) item.activeChanged.connect(root.measureLater)
      if (item.drawnChanged) item.drawnChanged.connect(root.measureLater)
      geom.push(item)
    }
    function addTree(item) {
      if (!item || tree.indexOf(item) >= 0) return
      if (item.childrenChanged) item.childrenChanged.connect(root.watchBarLater)
      tree.push(item)
    }

    var window = root.QsWindow.window
    if (window) addGeom(window)
    if (leftSection) {
      addTree(leftSection)
      for (var i = 0; i < leftSection.children.length; i++) {
        var sibling = leftSection.children[i]
        if (sibling && sibling !== leftSlot) addGeom(sibling)
      }
    }
    if (container) {
      addGeom(container)
      addTree(container)
      for (var j = 0; j < container.children.length; j++) {
        var child = container.children[j]
        if (!child || child === leftSection) continue
        if (("region" in child && child.region === "right") || ("besideRight" in child && child.besideRight)) {
          addGeom(child)
        } else if ("drawn" in child) {
          addGeom(child)
          addTree(child)
          for (var k = 0; k < child.children.length; k++) {
            var sec = child.children[k]
            if (!sec || !("active" in sec)) continue
            addGeom(sec)
            addTree(sec)
            for (var m = 0; m < sec.children.length; m++) {
              addGeom(sec.children[m])
            }
          }
        }
      }
    }
    root.barGeomWatched = geom
    root.barTreeWatched = tree
    root.measureLater()
  }
  function measureBar() {
    root.measureQueued = false
    if (root.vertical) {
      root.obstacleEdge = Infinity
      root.trailingLeftWidth = 0
      return
    }
    var window = root.QsWindow.window
    var content = root.QsWindow.contentItem

    // Width of any widgets sitting after Spaces in the bar's left section.
    var trailing = 0
    if (root.barLeftSection && root.barLeftSlot) {
      var seenSelf = false
      var siblings = root.barLeftSection.children
      for (var i = 0; i < siblings.length; i++) {
        var sib = siblings[i]
        if (sib === root.barLeftSlot) {
          seenSelf = true
          continue
        }
        if (seenSelf && sib && sib.visible && "widgetKey" in sib && typeof sib.width === "number" && sib.width > 0) {
          trailing += sib.width
        }
      }
    }

    // Leftmost edge of any center or right section on the bar.
    var edge = Infinity
    if (root.barContainer && content) {
      var parts = root.barContainer.children
      for (var j = 0; j < parts.length; j++) {
        var child = parts[j]
        if (!child || child === root.barLeftSection || !child.visible) continue
        if ("region" in child && child.region === "right") {
          if (child.width > 0) edge = Math.min(edge, content.mapFromItem(child, 0, 0).x)
        } else if ("besideRight" in child && child.besideRight) {
          if (child.active && child.width > 0) {
            edge = Math.min(edge, content.mapFromItem(child, 0, 0).x)
            // On a notched screen where center moves beside right, stay clear
            // of the display notch in the middle of the top edge too.
            if (window && window.width > 0) edge = Math.min(edge, window.width / 2 - Style.space(110))
          }
        } else if ("drawn" in child && child.drawn) {
          for (var k = 0; k < child.children.length; k++) {
            var sec = child.children[k]
            if (!sec || !("active" in sec) || !sec.active) continue
            for (var m = 0; m < sec.children.length; m++) {
              var piece = sec.children[m]
              if (piece && piece.visible && typeof piece.width === "number" && piece.width > 0) {
                edge = Math.min(edge, content.mapFromItem(piece, 0, 0).x)
              }
            }
          }
        }
      }
    }

    // Fallback when Omarchy's bar structure isn't recognized (so maxWidth never
    // silently degrades to Infinity).
    if (edge === Infinity && window) {
      var layout = root.bar ? root.bar.layoutConfig : null
      var beginCount = layout && Array.isArray(layout.centerBegin) ? layout.centerBegin.length : 0
      var hasCenter = beginCount > 0 || (layout && Array.isArray(layout.center) && layout.center.length > 0)
      if (typeof window.peekEdge === "number" && window.peekEdge > 0) {
        edge = window.peekEdge - (beginCount > 0 ? Style.bar.iconSlot * 2 : 0)
      } else if (window.width > 0) {
        edge = hasCenter
          ? window.width / 2 - Style.space(120) - beginCount * Style.bar.iconSlot
          : window.width - Style.space(220)
      }
    }

    root.trailingLeftWidth = trailing
    root.obstacleEdge = edge
  }
  function follow() {
    root.unfollow()
    var items = []
    for (var item = root; item; item = item.parent) {
      item.xChanged.connect(root.placeLater)
      item.yChanged.connect(root.placeLater)
      item.parentChanged.connect(root.follow)
      items.push(item)
    }
    root.followed = items
    root.watchBarLater()
    root.placeLater()
  }
  Connections {
    target: root.bar
    function onLayoutConfigChanged() { root.watchBarLater() }
  }
  onVerticalChanged: root.watchBarLater()
  Component.onCompleted: {
    root.follow()
    root.tellHeader()
    root.checkTabsSlot()
  }
  Component.onDestruction: {
    root.unfollow()
    root.unwatchBar()
    if (root.service) root.service.setHeader(root, false)
  }

  readonly property string screenName: {
    var window = root.QsWindow.window
    return window && window.screen ? window.screen.name : ""
  }
  // Whether the sidebar parts this bar: the widget can follow its edge.
  readonly property bool parts: !root.vertical && root.fixedEdge === "start" && !!root.sidebar
  // Where the windows begin on this screen, as they slide.
  readonly property real edge: {
    if (!root.parts) return 0
    var here = !!root.sidebar.screen && root.sidebar.screen.name === root.screenName
    // Never over the logo's column, which stays with the rail hidden.
    return here ? Math.max(root.sidebar.edge, root.sidebar.railEdge) : root.sidebar.railEdge
  }
  // How far the background reaches: to where the windows begin, but none
  // with the rail hidden and the sidebar shut, as nothing is beside them.
  // The gap past the sidebar grows in with its first pixels, so it doesn't
  // jump in as it starts to slide.
  readonly property real recessEdge: {
    if (!root.parts) return 0
    var here = !!root.sidebar.screen && root.sidebar.screen.name === root.screenName
    var uncovered = here ? root.sidebar.uncovered : root.sidebar.railRoom
    return uncovered + Math.min(root.sidebar.gapLeft, uncovered)
  }
  onPartsChanged: root.placeLater()

  // Whether the sidebar's header sits on this bar, in place of its own.
  readonly property bool hasHeader: root.parts && !!root.bar
    && Spaces.headerOnBar({ position: root.bar.position, layout: root.bar.layoutConfig }, root.moduleName)
  function tellHeader() {
    if (root.service) root.service.setHeader(root, root.hasHeader)
  }
  onHasHeaderChanged: root.tellHeader()
  onServiceChanged: root.tellHeader()

  // Where the tabs start: a little past the sidebar's cut.
  readonly property real tabsX: Math.max(root.padding, root.edge - root.origin.x + Style.spacing.sm)

  // Room left before the bar's centre (or right section when center is empty).
  readonly property real maxWidth: root.obstacleEdge === Infinity ? Infinity
    : Math.max(0, root.obstacleEdge - Style.spacing.sm - root.trailingLeftWidth - root.padding - root.origin.x - root.tabsX)

  function toggleSidebar() {
    if (!root.sidebar) return
    var window = root.QsWindow.window
    root.sidebar.toggleSidebar(window ? window.screen : null)
  }

  function openTabMenu(id, x, y) {
    var window = root.QsWindow.window
    if (!root.controller || !window || !window.screen) return
    var top = root.bar && root.bar.position === "bottom" ? window.screen.height - window.height : 0
    root.controller.openTabMenu(id, x, top + y, window.screen)
  }

  // What a widget in the `tabs` slot gets as `spaces`, if it has the property.
  SpacesApi {
    id: spacesApi
    now: root.watchState
    screenName: root.screenName
    sidebar: root.sidebar
    controller: root.controller
    screenOf: function() {
      var window = root.QsWindow.window
      return window ? window.screen : null
    }
    // A bar along the bottom has its window at the bottom of the screen.
    windowTop: function() {
      var window = root.QsWindow.window
      return window && window.screen && root.bar && root.bar.position === "bottom" ? window.screen.height - window.height : 0
    }
  }

  // The background, from the screen's edge to where the windows begin, over
  // the bar's whole thickness, and the space's part of the bar's rounded
  // corner past it.
  Item {
    id: recess
    visible: !root.vertical && root.recessEdge > 0.5
    x: -root.origin.x
    y: -root.origin.y
    width: root.recessEdge
    height: root.barSize
    readonly property color shade: {
      var bar = Commons.Color.bar.background
      return Qt.rgba(0, 0, 0, Spaces.recessAlpha(bar.r, bar.g, bar.b))
    }

    Rectangle {
      anchors.fill: parent
      color: recess.shade
    }

    Shape {
      visible: root.cornerRadius > 0
      x: recess.width
      width: root.cornerRadius
      height: root.cornerRadius
      preferredRendererType: Shape.CurveRenderer

      ShapePath {
        strokeWidth: -1
        fillColor: recess.shade
        startX: 0; startY: 0
        PathLine { x: root.cornerRadius; y: 0 }
        PathArc {
          x: 0; y: root.cornerRadius
          radiusX: root.cornerRadius; radiusY: root.cornerRadius
          direction: PathArc.Counterclockwise
        }
        PathLine { x: 0; y: 0 }
      }
    }
  }

  // The sidebar's header on the bar, over the rail, when first in the left
  // section.
  Item {
    visible: root.hasHeader
    x: -root.origin.x
    y: -root.origin.y
    width: root.edge
    height: root.barSize
    clip: true

    Loader {
      active: root.hasHeader
      anchors.fill: parent
      sourceComponent: BarHeader {
        sidebar: root.sidebar
        barSize: root.barSize
        foreground: root.foreground
        accent: root.accent
        hover: root.hover
        screenName: root.screenName
        onToggleRequested: root.toggleSidebar()
        onMenuRequested: root.run(["omarchy-shell", "shell", "toggle", "omarchy.menu", "{\"menu\":\"root\"}"])
      }
    }
  }

  // The `tabs` slot: Spaces' own tabs, or another widget.
  Item {
    id: tabsHost
    readonly property bool own: root.tabsSlot.shown && (!root.tabsSlot.widget || !tabsWidget.found)
    x: root.vertical ? 0 : root.tabsX
    implicitWidth: tabsHost.own ? ownTabs.implicitWidth : tabsWidget.implicitWidth
    implicitHeight: tabsHost.own ? ownTabs.implicitHeight : tabsWidget.implicitHeight
    width: implicitWidth
    height: implicitHeight

    Loader {
      id: ownTabs
      active: tabsHost.own
      anchors.fill: parent
      sourceComponent: TabsStrip {
        live: root.live
        bar: root.bar
        controller: root.controller
        screenName: root.screenName
        vertical: root.vertical
        barSize: root.barSize
        origin: root.origin
        tabsX: root.tabsX
        maxWidth: root.maxWidth
        foreground: root.foreground
        accent: root.accent
        hover: root.hover
        fontFamily: root.fontFamily
        fontSize: root.fontSize
        cornerRadius: root.cornerRadius
        numerals: root.tabsSettings.numerals === false ? false
          : Array.isArray(root.tabsSettings.numerals) ? root.tabsSettings.numerals : null
        labels: root.tabsSettings.labels !== false
        newTab: root.tabsSettings.newTab !== false
        widgets: root.tabsSlot.tabWidgets
        widgetRegistry: root.service ? root.service.barWidgetRegistry : null
        onGoToTab: function(target) { spacesApi.goToTab(target) }
        onNewTabRequested: root.run(["space", "tab", "new"])
        onTabMenuRequested: function(id, x, y) { root.openTabMenu(id, x, y) }
        onReorderRequested: function(id, pos) { root.run(["space", "tab", "reorder", id, String(pos)]) }
      }
    }

    HostedWidget {
      id: tabsWidget
      entry: root.tabsSlot.widget
      maxWidth: root.maxWidth
    }
  }

  // Another bar widget in a slot: a registered one by its id, or a custom QML
  // module, loaded and handed its props as the bar does (and `spaces`). Until
  // it's `found`, the slot shows Spaces' own: a plugin's widget is registered
  // only while the shell sees its id in shell.json, which this entry, inside
  // Spaces', isn't, so it has to be in `plugins` too.
  component HostedWidget: Item {
    id: host
    property var entry: null
    property real maxWidth: Infinity
    readonly property string customUrl: Spaces.customModuleUrl(host.entry, root.home)
    readonly property var registered: {
      var registry = root.service ? root.service.barWidgetRegistry : null
      if (!host.entry || !host.entry.id || host.entry.id === root.moduleName || host.customUrl || !registry) return null
      var revision = registry.revision
      var widgets = registry.widgets
      return widgets && widgets[host.entry.id] ? widgets[host.entry.id].component : null
    }
    readonly property var item: registryLoader.item || moduleLoader.item
    readonly property bool found: !!host.item

    // Collapse the size rather than binding `host.visible` to `item.visible`:
    // `item.visible` goes false while any ancestor is hidden, so binding
    // `host.visible` to it would deadlock when the slot shows again.
    implicitWidth: host.item && host.item.visible ? (root.vertical ? root.barSize : host.item.implicitWidth) : 0
    implicitHeight: host.item && host.item.visible ? (root.vertical ? host.item.implicitHeight : root.barSize) : 0
    width: implicitWidth
    height: implicitHeight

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
      onStatusChanged: if (status === Loader.Error) console.warn("omarchy-spaces: couldn't load", host.customUrl)
    }

    onEntryChanged: host.inject()
    onMaxWidthChanged: if (host.item && "maxWidth" in host.item) host.item.maxWidth = host.maxWidth
    Connections {
      target: root
      function onBarChanged() { host.inject() }
      function onFixedEdgeChanged() { host.inject() }
    }

    function inject() {
      var target = host.item
      if (!target || !host.entry) return
      if ("fixedEdge" in target) target.fixedEdge = root.fixedEdge
      if ("bar" in target) target.bar = root.bar
      if ("moduleName" in target && host.entry.id) target.moduleName = host.entry.id
      if ("settings" in target) target.settings = host.entry.settings
      if ("spaces" in target) target.spaces = spacesApi
      if ("maxWidth" in target) target.maxWidth = host.maxWidth
    }

    // Say so when a plugin's widget doesn't turn up, rather than only showing
    // Spaces' own. (A custom module that fails says so as it loads.)
    Timer {
      running: !!host.entry && !host.customUrl && !host.found
      interval: 5000
      onTriggered: {
        var source = host.entry.settings && host.entry.settings.source
        if (host.entry.id === root.moduleName) console.warn("omarchy-spaces: the tabs slot can't hold " + root.moduleName)
        else if (source) console.warn("omarchy-spaces: invalid source \"" + source + "\" for the slot; use an absolute or ~/ path")
        else if (host.entry.settings && host.entry.settings.type && !host.entry.id) console.warn("omarchy-spaces: custom slot entry with type \"" + host.entry.settings.type + "\" needs an id or source")
        else console.warn("omarchy-spaces: no bar widget \"" + host.entry.id + "\" for the slot; is it in shell.json's plugins?")
      }
    }
  }
}
