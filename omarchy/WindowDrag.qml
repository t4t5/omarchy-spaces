pragma ComponentBehavior: Bound

import QtQuick
import Quickshell
import Quickshell.Hyprland
import Quickshell.Io
import Quickshell.Wayland
import qs.Commons
import qs.Commons as Commons
import "Spaces.mjs" as Spaces

// Tracks a window being dragged toward the sidebar and draws its app icon on
// an input-transparent overlay while it is over the sidebar.
//
// `hypr/omarchy-spaces.lua` signals only the start and end of a drag; while
// active, this component queries Hyprland's UNIX socket for `cursorpos`,
// hit-tests against each screen's `SidebarList`, toggles `dragTag` on the
// window so Hyprland's window rule fades it cleanly, and sends the window on
// release if dropped on another space.
Scope {
  id: root

  property var watch: null
  readonly property var now: root.watch ? root.watch.now : Spaces.EMPTY
  readonly property var here: Spaces.focusedMonitor(root.now)

  readonly property string dragTag: "omarchy-spaces-drag"
  readonly property string hyprSocketPath: {
    var runtime = Quickshell.env("XDG_RUNTIME_DIR") || ""
    var sig = Quickshell.env("HYPRLAND_INSTANCE_SIGNATURE") || ""
    return runtime && sig ? runtime + "/hypr/" + sig + "/.socket.sock" : ""
  }

  // Each screen's sidebar drop targets (SidebarList or custom sidebar widgets
  // exposing `dropAt(x, y)`), by screen name.
  property var targets: ({})
  function addTarget(name, list) {
    if (!name || !list) return
    var next = Object.assign({}, root.targets)
    var current = Array.isArray(next[name]) ? next[name].slice() : []
    if (current.indexOf(list) < 0) current.push(list)
    next[name] = current
    root.targets = next
  }
  function removeTarget(name, list) {
    var current = root.targets[name]
    if (!Array.isArray(current)) return
    var filtered = current.filter(function(item) { return item !== list })
    var next = Object.assign({}, root.targets)
    if (filtered.length > 0) next[name] = filtered
    else delete next[name]
    root.targets = next
  }

  // Active drag state.
  property string dragId: ""
  property string dragAddress: ""
  property string dragClass: ""
  property bool faded: false

  // Current pointer hit-test over the sidebar; read by SidebarList and overlays.
  property bool overSidebar: false
  property string hoverScreen: ""
  property real hoverX: 0
  property real hoverY: 0
  property string hoverSpace: ""

  // The last drag that ended, so a `start` that arrives after its own `end`
  // or `cancel` (they are separate shell calls) is ignored rather than
  // leaving a stuck drag.
  property string lastEnded: ""

  function dropAt(screenName, x, y) {
    var list = screenName ? root.targets[screenName] : null
    if (!Array.isArray(list)) return { over: false, space: "" }
    var over = false
    for (var i = 0; i < list.length; i++) {
      var target = list[i]
      if (!target || typeof target.dropAt !== "function") continue
      var hit = target.dropAt(x, y)
      if (!hit) continue
      if (hit.space) return { over: true, space: String(hit.space) }
      if (hit.over) over = true
    }
    return { over: over, space: "" }
  }

  function setDragTag(address, on) {
    if (!address || !/^0x[0-9a-fA-F]+$/.test(address)) return
    var tag = (on ? "+" : "-") + root.dragTag
    Hyprland.dispatch('hl.dsp.window.tag({ tag = "' + tag + '", window = "address:' + address + '" })')
  }

  function applyFade(on) {
    if (root.faded === on) return
    root.faded = on
    root.setDragTag(root.dragAddress, on)
  }

  function clearDrag() {
    poll.stop()
    safety.stop()
    cursorSocket.connected = false
    if (root.faded) root.setDragTag(root.dragAddress, false)
    root.faded = false
    root.dragId = ""
    root.dragAddress = ""
    root.dragClass = ""
    root.overSidebar = false
    root.hoverScreen = ""
    root.hoverSpace = ""
  }

  function pollCursor() {
    if (!root.dragId || !root.hyprSocketPath || cursorSocket.connected) return
    cursorSocket.connected = true
  }

  function onCursorReply(text) {
    if (!root.dragId) return
    var pos = Spaces.parseCursorPos(text)
    if (!pos) return
    var spot = Spaces.screenAtPoint(Quickshell.screens, pos.x, pos.y)
    if (!spot) {
      root.overSidebar = false
      root.hoverScreen = ""
      root.hoverSpace = ""
      root.applyFade(false)
      return
    }
    var hit = root.dropAt(spot.name, spot.x, spot.y)
    root.hoverScreen = spot.name
    root.hoverX = spot.x
    root.hoverY = spot.y
    root.overSidebar = hit.over
    root.hoverSpace = hit.space && hit.space !== root.here.space ? hit.space : ""
    root.applyFade(hit.over)
  }

  // Entry point from `omarchy-shell shell call com.t4t5.spaces dragWindow`.
  function handleCommand(arg) {
    var cmd = Spaces.parseDragCommand(arg)
    if (!cmd) return
    if (cmd.action === "start") {
      if (cmd.id === root.lastEnded) return
      root.clearDrag()
      root.dragId = cmd.id
      root.dragAddress = cmd.address
      root.dragClass = cmd.appClass
      safety.restart()
      poll.start()
      root.pollCursor()
    } else if (cmd.action === "end") {
      root.lastEnded = cmd.id
      if (root.dragId === cmd.id) root.clearDrag()
      else root.setDragTag(cmd.address, false)
      var hit = root.dropAt(cmd.monitor, cmd.x, cmd.y)
      if (hit.space && hit.space !== root.here.space) {
        Quickshell.execDetached(["space", "window", "send", hit.space, "--window", cmd.address, "--silent"])
      }
    } else if (cmd.action === "cancel") {
      root.lastEnded = cmd.id
      if (root.dragId === cmd.id) root.clearDrag()
      else root.setDragTag(cmd.address, false)
    }
  }

  Component.onDestruction: root.clearDrag()

  Socket {
    id: cursorSocket
    path: root.hyprSocketPath
    parser: SplitParser {
      splitMarker: "}"
      onRead: function(chunk) {
        cursorSocket.connected = false
        root.onCursorReply(chunk)
      }
    }
    onConnectionStateChanged: {
      if (connected) {
        write("j/cursorpos")
        flush()
      }
    }
  }

  Timer {
    id: poll
    interval: 16
    repeat: true
    onTriggered: root.pollCursor()
  }

  // Fallback in case a release event is ever missed.
  Timer {
    id: safety
    interval: 60000
    onTriggered: root.clearDrag()
  }

  // The app's icon: the theme's, by its class or the last part of it
  // (org.gnome.Nautilus), or its desktop entry's. "" for none, which shows
  // its first letter instead.
  function iconFor(name) {
    if (!name) return ""
    var appsRevision = DesktopEntries.applications.values.length
    var tries = [name, name.toLowerCase(), name.split(".").pop(), name.split(".").pop().toLowerCase()]
    for (var i = 0; i < tries.length; i++) {
      var found = Quickshell.iconPath(tries[i], true)
      if (found) return found
    }
    var entry = DesktopEntries.heuristicLookup(name)
    if (entry && entry.icon) {
      if (entry.icon.charAt(0) === "/") return "file://" + entry.icon
      return Quickshell.iconPath(entry.icon, true) || ""
    }
    return ""
  }

  readonly property int iconSize: Style.space(44)
  readonly property string iconSource: iconFor(root.dragClass)

  // One overlay per screen so a drag moving between monitors never reassigns
  // a live PanelWindow's screen.
  Variants {
    model: Quickshell.screens

    PanelWindow {
      id: overlay
      required property var modelData
      readonly property bool shown: root.overSidebar && root.hoverScreen === modelData.name

      visible: shown
      screen: modelData
      anchors { top: true; bottom: true; left: true; right: true }
      exclusionMode: ExclusionMode.Ignore
      color: "transparent"
      mask: Region {}
      WlrLayershell.namespace: "omarchy-spaces-drag"
      WlrLayershell.layer: WlrLayer.Overlay
      WlrLayershell.keyboardFocus: WlrKeyboardFocus.None

      Item {
        id: token
        width: root.iconSize
        height: root.iconSize
        x: root.hoverX - width / 2
        y: root.hoverY - height / 2
        // Large and clear as it appears, then down to icon size.
        scale: overlay.shown ? 1 : 3
        opacity: overlay.shown ? 1 : 0
        Behavior on scale { NumberAnimation { duration: Style.duration(180); easing.type: Easing.OutCubic } }
        Behavior on opacity { NumberAnimation { duration: Style.duration(120) } }

        Rectangle {
          anchors.fill: parent
          radius: Math.round(width / 4)
          color: Commons.Color.popups.background
          border.width: 1
          border.color: root.hoverSpace !== "" ? Commons.Color.accent : Commons.Color.popups.border
        }

        Image {
          anchors.centerIn: parent
          width: Math.round(root.iconSize * 0.7)
          height: width
          sourceSize: Qt.size(width * 2, height * 2)
          source: root.iconSource
          visible: root.iconSource !== ""
          smooth: true
        }

        Text {
          anchors.centerIn: parent
          visible: root.iconSource === ""
          text: root.dragClass ? root.dragClass.split(".").pop().charAt(0).toUpperCase() : "?"
          color: Commons.Color.popups.text
          font.family: Style.font.family
          font.pixelSize: Math.round(root.iconSize * 0.45)
          font.bold: true
        }
      }
    }
  }
}
