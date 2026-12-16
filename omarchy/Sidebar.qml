pragma ComponentBehavior: Bound

import QtQuick
import Quickshell
import Quickshell.Hyprland
import Quickshell.Io
import Quickshell.Wayland
import qs.Commons
import "Spaces.mjs" as Spaces

// The spaces sidebar: its rows, search and cursor, geometry, slide animation,
// and exclusive-zone reservation. The base (Base.qml) draws it by the left
// edge, under the windows. Collapsed, it is a rail down every screen, as wide
// as the badges each row starts with, so the spaces always have their column
// and the windows and the bar's tabs sit beside it. Expanding it claims its
// whole width on one screen, so Hyprland slides the windows aside and they
// uncover the rest of each row; collapsing slides them back over it. Where
// nothing covers it, it is cut off where the windows would be. Picking a space
// runs `space go`, which stays the only thing that knows how spaces map to
// workspaces.
//
// Expanding it (with a key, or the toggle at its top) is only visual: the
// keyboard stays with the windows. Searching it takes the keyboard
// through Controller.qml to filter the list; a pick, Escape, or focus moving
// to a window ends the search. A sidebar expanded just for the search
// collapses again with it.
Item {
  id: root

  // Emitted when the search ends by itself (a pick, Escape, focus moving to a
  // window), so the service can tell the shell.
  signal searchEnded()

  // What `space watch` says (Watch.qml) and the shared plugin controller
  // (Controller.qml).
  property var watch: null
  property var controller: null
  readonly property var now: root.watch ? root.watch.now : Spaces.EMPTY

  // Whether the sidebar is expanded, and whether you are searching it, which
  // holds the keyboard. `searchOnly` marks one expanded only for the search.
  property bool opened: false
  property bool searching: false
  property bool searchOnly: false
  // The screen it expands on, or last expanded on.
  property var screen: null
  // Hyprland's window motion, read from `hyprctl animations -j`.
  property var motion: ({ duration: 379, bezier: [0.23, 1, 0.32, 1] })
  property string filterText: ""
  // The order the spaces were dragged into, by their ids, until `space watch`
  // has them so.
  property var pendingOrder: null
  readonly property var rows: Spaces.ordered(root.now.spaces, root.pendingOrder)
  readonly property var groups: root.now.groups || []
  readonly property bool grouped: Spaces.hasGroups(root.rows, root.groups)
  // Collapsed group ids ("" for local `This computer`), persisted across restarts.
  property var collapsedGroups: []
  readonly property string collapsedGroupsFile: (Quickshell.env("XDG_STATE_HOME") || (Quickshell.env("HOME") + "/.local/state")) + "/omarchy-spaces/collapsed-groups"
  // Local group display names, keyed by the group's stable id and persisted
  // across restarts. Shared by the sidebar on every monitor, the group picker
  // and rename validation; never changes membership, order or collapse.
  property var groupNames: ({})
  readonly property string groupNamesFile: (Quickshell.env("XDG_STATE_HOME") || (Quickshell.env("HOME") + "/.local/state")) + "/omarchy-spaces/group-names"
  readonly property var shownItems: Spaces.sidebarItems(root.rows, root.groups, root.collapsedGroups, root.filterText, root.groupNames)
  readonly property var shownRows: Spaces.sidebarSpaces(root.shownItems)
  // The space you moved the cursor to, by its id, which a fresh list then
  // keeps it on; "" while it's where it starts.
  property string picked: ""
  readonly property int selectedIndex: Spaces.cursorIndex(root.shownRows, root.filterText, root.picked)
  readonly property string selectedSpaceId: root.selectedIndex >= 0 && root.selectedIndex < root.shownRows.length
    ? root.shownRows[root.selectedIndex].id : ""
  readonly property int selectedItemIndex: Spaces.itemIndexOfSpace(root.shownItems, root.selectedSpaceId)
  readonly property string error: root.watch && root.rows.length === 0 ? root.watch.error : ""
  property double searchedAt: 0
  // Enter pressed before there was a list, to act on once it arrives.
  property bool pending: false
  // Whether its header, the toggle and title, is on the bar, the tabs being
  // first there (TabsWidget.qml), so the list starts without one.
  property bool headerOnBar: false

  property int customWidth: 0
  // Whether the rail names the space under the pointer (`sidebar.tooltips`).
  property bool tooltips: true
  readonly property int panelWidth: root.customWidth > 0 ? Math.max(root.railWidth, Style.space(root.customWidth)) : Style.space(200)

  // The rail's geometry, from which the list's follows (SidebarList.qml).
  // Whatever `inset` and `badgeScale` are set to, these hold:
  //  1. The rail's icons share one centre line, `axis`, with the menu's logo
  //     on a top or bottom bar above or below them. Omarchy's bar sets the
  //     logo in from the screen's edge by its left section's margin (8, in
  //     its Bar.qml) and half the menu's slot, so the rail is twice that
  //     wide and its icons centre in it.
  //  2. Collapsed, every icon's box is a square `cell`: the toggle, each
  //     space's row and its highlight, the `+` and the search.
  //  3. One padding, `inset`, sets the cell in from the rail's edges, the
  //     list in from the sidebar's, and a row's highlight short of the cut.
  //  4. A space's row highlights its whole cell; a control (the toggle, the
  //     `+`, the search) highlights a smaller box, `controlSize`, between a
  //     badge and a cell, centred in its cell. The search's box stretches
  //     from there with the sidebar, as far short of the cut as it starts in.
  //  5. On the rail, the space you're in has its badge bordered in the
  //     theme's foreground.
  readonly property real axis: Style.space(8) + Style.bar.iconSlot / 2
  readonly property int railWidth: Math.round(axis * 2)
  readonly property int inset: Style.spacing.sm
  readonly property int cell: railWidth - inset * 2
  readonly property real badgeScale: 0.7
  readonly property int badgeSize: Math.round(cell * badgeScale)
  readonly property int badgeRadius: Math.round(badgeSize / 4)
  readonly property int controlSize: Math.round((badgeSize + cell) / 2)
  // From the icon column to a row's text: the spaces' names, and the title
  // in the header. None: the badge's own margin in its cell is the gap.
  readonly property int textGap: 0

  // The search's magnifier, drawn larger than the rail's other icons.
  readonly property int searchIconSize: Math.round(badgeSize * 0.72)
  // Hyprland's outer gap on the left, from `hyprctl getoption`.
  property int gapLeft: 0
  // How far from its screen's left edge the windows begin by the rail.
  readonly property int railEdge: railWidth + gapLeft
  // Whether the rail is hidden (`toggleRail`): the windows then reach the
  // screen's edge, while the logo stays on the bar and expanding still shows
  // the whole sidebar. Kept across restarts by a file in the state folder.
  property bool railHidden: false
  // The room the rail takes beside the windows: its width, or none.
  readonly property int railRoom: railHidden ? 0 : railWidth
  readonly property string railHiddenFile: (Quickshell.env("XDG_STATE_HOME") || (Quickshell.env("HOME") + "/.local/state")) + "/omarchy-spaces/rail-hidden"
  // How much of it the windows leave uncovered on its screen, from the rail's
  // width to its whole width, on the curve Hyprland slides them on, starting
  // as they start. It is worked out from the clock each frame, rather than by
  // a NumberAnimation, so it can run `lead` ahead: Hyprland draws the windows
  // where they are in the frame it shows, while what the shell draws reaches
  // the screen a frame after, so the bar is told where they will be by then.
  // Measured on a recording, the bar lagged the windows by one frame of the
  // screen, either way.
  property real uncovered: railRoom
  // How much of it to draw: never less than the windows uncover, so no gap
  // opens between its edge and theirs. Ahead of them as they uncover more,
  // and behind them, under them, as they cover it again.
  property real revealed: railRoom
  readonly property real slideTo: opened ? panelWidth : railRoom
  property real slideFrom: railRoom
  property double slideStart: 0
  // With no windows to move, nothing to keep up with but itself, so the bar
  // and the sidebar keep to each other frame for frame.
  property bool leading: true
  readonly property int lead: {
    if (!root.leading) return 0
    var rate = root.screen ? Spaces.monitorNamed(root.now, root.screen.name).refresh : 0
    return rate > 0 ? Math.round(1000 / rate) : 8
  }
  // Turned around partway, Hyprland slides the windows from where they are,
  // taking the whole time again.
  onSlideToChanged: {
    root.slideFrom = root.uncovered
    root.slideStart = Date.now()
    slide.start()
    root.step()
  }

  // How much is uncovered `elapsed` milliseconds into the slide.
  function uncoveredAt(elapsed) {
    var duration = root.motion.duration
    var progress = duration > 0 ? elapsed / duration : 1
    return root.slideFrom + (root.slideTo - root.slideFrom) * Spaces.ease(root.motion.bezier, progress)
  }

  function step() {
    var elapsed = Date.now() - root.slideStart
    root.uncovered = root.uncoveredAt(elapsed + root.lead)
    root.revealed = root.slideTo > root.slideFrom ? root.uncovered : root.uncoveredAt(elapsed)
    if (elapsed >= root.motion.duration) slide.stop()
  }

  FrameAnimation {
    id: slide
    onTriggered: root.step()
  }
  // Where the windows' left edge is on its screen as they slide: the bar
  // shows the background up to it and keeps the space's tabs past it
  // (TabsWidget.qml), so the bar parts along the same line as the screen.
  // Every other screen parts at `railEdge`.
  readonly property real edge: uncovered + gapLeft

  // Expands it on `screen`, or the focused one.
  function show(screen) {
    if (root.opened) return
    root.screen = screen || (root.controller ? root.controller.focusedScreen() : null)
    root.leading = root.windowsToMove()
    root.opened = true
    root.picked = ""
  }

  function hide() {
    if (!root.opened) return
    var wasSearching = root.searching
    root.stopSearching()
    root.leading = root.windowsToMove()
    root.opened = false
    if (root.controller) {
      root.controller.endNaming(false)
      root.controller.closeMenu()
      root.controller.closeIconPicker()
    }
    if (wasSearching) root.searchEnded()
  }

  function toggleSidebar(screen) {
    if (root.opened) root.hide()
    else root.show(screen)
  }

  // Hides the rail, or shows it again.
  function toggleRail() {
    root.railHidden = !root.railHidden
    root.leading = root.windowsToMove()
    Quickshell.execDetached(["sh", "-c", root.railHidden
      ? "mkdir -p \"${1%/*}\" && : > \"$1\""
      : "rm -f -- \"$1\"", "sh", root.railHiddenFile])
  }
  Process {
    running: true
    command: ["test", "-e", root.railHiddenFile]
    onExited: function(code) { if (code === 0) root.railHidden = true }
  }

  Process {
    running: true
    command: ["cat", root.collapsedGroupsFile]
    stdout: StdioCollector {
      onStreamFinished: root.collapsedGroups = Spaces.parseCollapsedGroups(text)
    }
  }

  // Loaded once on startup; saved after each rename with a fixed shell script
  // and the path/JSON passed as positional arguments, never interpolated into
  // the script text. Mutations are gated until the initial load finishes so
  // an early rename can never overwrite existing names on disk.
  property bool groupNamesLoaded: false
  property bool groupNamesDirty: false
  Process {
    id: groupNamesProc
    property string output: ""
    property bool streamDone: false
    property bool exited: false
    running: true
    command: ["cat", root.groupNamesFile]
    stdout: StdioCollector {
      onStreamFinished: {
        groupNamesProc.output = text
        groupNamesProc.streamDone = true
        groupNamesProc.finish()
      }
    }
    onExited: function(code) {
      groupNamesProc.exited = true
      groupNamesProc.finish()
    }
    function finish() {
      if (root.groupNamesLoaded || !groupNamesProc.streamDone || !groupNamesProc.exited) return
      root.groupNames = Spaces.parseGroupNames(groupNamesProc.output)
      root.groupNamesLoaded = true
    }
  }

  Process {
    id: saveGroupNamesProc
    onExited: function(code) {
      if (code !== 0) console.warn("omarchy-spaces: couldn't save group names to", root.groupNamesFile)
      if (!root.groupNamesDirty) return
      root.groupNamesDirty = false
      Qt.callLater(root.queueGroupNamesSave)
    }
  }

  function queueGroupNamesSave() {
    if (!root.groupNamesLoaded) return
    if (saveGroupNamesProc.running) {
      root.groupNamesDirty = true
      return
    }
    var argv = Spaces.groupNamesWriteCommand(root.groupNamesFile, root.groupNames)
    if (argv.length === 0) return
    saveGroupNamesProc.command = argv
    saveGroupNamesProc.running = true
  }

  // Sets a local group's display name, keyed by its stable id. Returns false
  // when group names haven't loaded yet, the id isn't a renameable local
  // group, or the name is empty.
  function setGroupName(id, name) {
    if (!root.groupNamesLoaded) return false
    var key = String(id == null ? "" : id).trim()
    if (!Spaces.canRenameGroup(key)) return false
    var text = String(name == null ? "" : name).trim()
    if (!text) return false
    var names = root.groupNames || {}
    var had = Object.prototype.hasOwnProperty.call(names, key)
    var next = {}
    for (var existing in names) next[existing] = names[existing]
    // No override is needed when the label is the group's own default.
    if (text === Spaces.groupDefaultLabel(key, root.groups)) delete next[key]
    else next[key] = text
    var has = Object.prototype.hasOwnProperty.call(next, key)
    if (had === has && (!has || next[key] === names[key])) return true
    root.groupNames = next
    root.queueGroupNamesSave()
    return true
  }

  function toggleGroup(id) {
    var key = String(id || "")
    var next = root.collapsedGroups.slice()
    var at = next.indexOf(key)
    if (at >= 0) next.splice(at, 1)
    else next.push(key)
    root.collapsedGroups = next
    var encoded = Spaces.formatCollapsedGroups(next)
    Quickshell.execDetached(["sh", "-c", encoded
      ? "mkdir -p \"${1%/*}\" && printf '%s\\n' \"$2\" > \"$1\""
      : "rm -f -- \"$1\"", "sh", root.collapsedGroupsFile, encoded])
  }

  // Takes the keyboard to search the list, showing the sidebar for it if it
  // is hidden.
  function search() {
    if (root.searching) return
    if (root.controller) {
      root.controller.endNaming(false)
      root.controller.closeMenu()
      root.controller.closeIconPicker()
    }
    root.searchOnly = !root.opened
    root.show()
    root.filterText = ""
    root.searchedAt = Date.now()
    root.picked = ""
    root.pending = false
    root.searching = true
    if (root.controller) root.controller.focusKeys()
  }

  // Hands the keyboard back to the windows, and hides a sidebar that was
  // shown just for the search.
  function endSearch() {
    if (!root.searching) return
    if (root.searchOnly) {
      root.hide()
      return
    }
    root.stopSearching()
    root.searchEnded()
  }

  // Ends a search while keeping the sidebar open (e.g. when a menu or rename
  // takes over).
  function cancelSearch() {
    if (!root.searching) return
    root.searchOnly = false
    root.stopSearching()
    root.searchEnded()
  }

  function stopSearching() {
    root.searching = false
    root.searchOnly = false
    root.pending = false
    if (root.filterText) root.setFilter("")
  }

  function handleSearchKey(event, ctrl, printable) {
    if (event.key === Qt.Key_Escape) {
      if (root.filterText) root.setFilter("")
      else root.endSearch()
    } else if (Util.editsFilter(event, root.filterText)) {
      root.setFilter(Util.editedFilter(event, root.filterText))
    } else if (event.key === Qt.Key_Up || (ctrl && event.key === Qt.Key_P) || event.key === Qt.Key_Backtab) {
      root.move(-1)
    } else if (event.key === Qt.Key_Down || (ctrl && event.key === Qt.Key_N) || event.key === Qt.Key_Tab) {
      root.move(1)
    } else if (event.key === Qt.Key_Return || event.key === Qt.Key_Enter) {
      root.activate(root.selectedIndex)
    } else if (printable) {
      root.setFilter(root.filterText + event.text)
    } else {
      return
    }
    event.accepted = true
  }

  onNowChanged: {
    if (root.pendingOrder && Spaces.orderSettled(root.now.spaces, root.pendingOrder)) root.settleOrder()
    // An Enter pressed before there was a list, once all that follows from it
    // is in place.
    if (root.pending) Qt.callLater(function() {
      if (!root.pending || root.shownRows.length === 0) return
      root.pending = false
      root.activate(root.selectedIndex)
    })
  }

  function setFilter(next) {
    root.filterText = next
    root.picked = ""
  }

  function move(delta) {
    var count = root.shownRows.length
    if (count === 0) return
    root.picked = root.shownRows[(root.selectedIndex + delta + count) % count].id
  }

  function select(index) {
    if (index >= 0 && index < root.shownRows.length) root.picked = root.shownRows[index].id
  }

  function selectById(id) {
    if (id) root.picked = String(id)
  }

  // `noWarp` leaves the pointer where it is, rather than have it jump to the
  // window you land on, so clicking from space to space keeps it on the sidebar.
  function activate(index, noWarp) {
    if (root.searching && root.shownRows.length === 0 && !(root.watch && root.watch.ready)) {
      root.pending = true
      return
    }
    if (index < 0 || index >= root.shownRows.length) return
    var row = root.shownRows[index]
    if (root.controller) root.controller.closeMenu()
    root.endSearch()
    // It says why in a notification if it can't.
    Quickshell.execDetached(noWarp ? ["space", "go", "--no-warp", row.id] : ["space", "go", row.id])
  }

  function click(index) {
    root.activate(index, true)
  }

  function clickById(id) {
    var index = root.shownRows.findIndex(function(r) { return r.id === id })
    if (index >= 0) root.activate(index, true)
  }

  // Moves the space at `from` in the list to `to`, where a drag dropped it,
  // with the spaces nested under it. The list shows the new order at once
  // rather than waiting for `space watch` to print it, so the row doesn't
  // jump back first. Only the whole list is dragged, never a search's, whose
  // order is the search's own.
  function reorder(from, to) {
    if (from === to || root.filterText !== "") return
    var row = root.rows[from]
    if (!row || row.id === "home" || to < 1) return
    root.pendingOrder = Spaces.moveSpace(root.rows, from, to).map(function(r) { return r.id })
    root.picked = row.id
    ordering.restart()
    // Positions count from the first space below home.
    Quickshell.execDetached(["space", "reorder", row.id, String(to)])
  }

  function reorderById(fromId, toId) {
    if (!fromId || !toId || fromId === toId || root.filterText !== "") return
    var from = root.rows.findIndex(function(r) { return r.id === fromId })
    var to = root.rows.findIndex(function(r) { return r.id === toId })
    if (from < 1 || to < 1 || from === to) return
    root.reorder(from, to)
  }

  function settleOrder() {
    ordering.stop()
    root.pendingOrder = null
  }

  // `space watch` might never have it, if something else changed meanwhile or
  // the space couldn't move.
  Timer {
    id: ordering
    interval: 1000
    onTriggered: root.settleOrder()
  }

  // The `+`: a new space with a terminal in the folder you are in.
  function newSpace() {
    root.newSpaceWith(["space", "new"])
  }

  function newSpaceWith(command) {
    if (root.controller) {
      root.controller.closeMenu()
      root.controller.endNaming(false)
    }
    var argv = []
    if (command && command.length > 0) {
      for (var i = 0; i < command.length; i++) argv.push(String(command[i]))
    }
    if (argv.length === 0) argv = ["space", "new"]
    Quickshell.execDetached(argv)
  }

  // What a generic group creator is doing: the group it will place the space
  // in, the space it made and the JSON it printed.
  property string pendingGroupId: ""
  property string pendingSpaceId: ""
  property string groupCreateOutput: ""

  // Creates a space in `group` (its header or empty row): its provider's
  // registered new_command when it has one, else a local space created
  // silently, tagged with `meta.group`, then gone to. Commands stay argv.
  function newSpaceInGroup(group) {
    var plan = Spaces.groupCreatePlan(group)
    if (!plan) return
    if (root.controller) {
      root.controller.closeMenu()
      root.controller.endNaming(false)
    }
    if (plan.kind === "command") {
      Quickshell.execDetached(plan.argv)
      return
    }
    if (root.pendingGroupId || newInGroupProc.running || setGroupProc.running) return
    root.pendingGroupId = plan.group
    root.pendingSpaceId = ""
    root.groupCreateOutput = ""
    newInGroupProc.code = -1
    newInGroupProc.streams = 0
    newInGroupProc.command = plan.argv
    newInGroupProc.running = true
  }

  Process {
    id: newInGroupProc
    property int code: -1
    property int streams: 0
    stdout: StdioCollector {
      onStreamFinished: {
        root.groupCreateOutput = text
        newInGroupProc.streams += 1
        newInGroupProc.finish()
      }
    }
    stderr: StdioCollector {
      onStreamFinished: {
        newInGroupProc.streams += 1
        newInGroupProc.finish()
      }
    }
    onExited: function(code) {
      newInGroupProc.code = code
      newInGroupProc.finish()
    }
    function finish() {
      if (newInGroupProc.code < 0 || newInGroupProc.streams < 2) return
      var group = root.pendingGroupId
      if (newInGroupProc.code !== 0 || !group) {
        root.pendingGroupId = ""
        root.pendingSpaceId = ""
        return
      }
      var id = Spaces.createdSpaceId(root.groupCreateOutput)
      if (!id) {
        root.pendingGroupId = ""
        return
      }
      root.pendingSpaceId = id
      var args = Spaces.groupMoveCommand(id, group)
      if (args.length === 0) {
        root.pendingGroupId = ""
        root.pendingSpaceId = ""
        return
      }
      setGroupProc.command = args
      setGroupProc.running = true
    }
  }

  Process {
    id: setGroupProc
    onExited: function(code) {
      var id = root.pendingSpaceId
      root.pendingGroupId = ""
      root.pendingSpaceId = ""
      if (code === 0 && id) Quickshell.execDetached(["space", "go", id])
    }
  }

  // Whether there are tiled windows on its screen, which Hyprland moves when
  // the sidebar claims or returns its width. Floating ones stay put.
  function windowsToMove() {
    return !!root.screen && Spaces.monitorNamed(root.now, root.screen.name).tiled
  }

  Process {
    id: motionProc
    command: ["hyprctl", "animations", "-j"]
    stdout: StdioCollector {
      onStreamFinished: {
        var motion = Spaces.windowMotion(text)
        if (motion) root.motion = motion
      }
    }
  }

  Process {
    id: gapsProc
    command: ["hyprctl", "getoption", "general:gaps_out", "-j"]
    stdout: StdioCollector {
      onStreamFinished: {
        var gap = Spaces.gapLeft(text)
        if (gap !== null) root.gapLeft = gap
      }
    }
  }

  Component.onCompleted: {
    motionProc.running = true
    gapsProc.running = true
  }

  Connections {
    target: Hyprland
    function onRawEvent(event) {
      if (event.name === "configreloaded") {
        if (!motionProc.running) motionProc.running = true
        if (!gapsProc.running) gapsProc.running = true
      }
    }
  }

  // On each screen, a one-pixel-wide panel on a top layer, drawing nothing
  // and taking no clicks, that reserves the sidebar's width, the rail's or the
  // whole of it, which makes Hyprland move the windows. Hyprland reserves room
  // for surfaces in the order they were mapped, and the shell makes the bar
  // first, so this reserves room below a top bar and the bar never moves.
  //
  // When a screen moves in the layout (a scale change or undocking can do
  // that), the shell remaps its bar and dock 250ms later (Omarchy's
  // ScreenMoveRemap), which puts them after this panel: it would then reserve
  // the whole height and push the bar aside. So it remaps too, after them.
  Variants {
    model: Quickshell.screens

    PanelWindow {
      id: room
      required property var modelData
      readonly property bool expanded: root.opened && !!root.screen && root.screen.name === modelData.name
      property bool remapping: false
      visible: !remapping
      screen: modelData
      anchors { left: true; top: true; bottom: true }
      implicitWidth: 1
      exclusionMode: ExclusionMode.Normal
      exclusiveZone: expanded ? root.panelWidth : root.railRoom
      mask: Region {}
      color: "transparent"
      WlrLayershell.namespace: "omarchy-spaces-sidebar-room"
      WlrLayershell.layer: WlrLayer.Top
      WlrLayershell.keyboardFocus: WlrKeyboardFocus.None

      // Settles longer than the shell's 200ms, so it remaps after the bar.
      Timer {
        id: remapSettle
        interval: 400
        onTriggered: room.remapping = true
      }
      // Unmapped for a beat, so Hyprland doesn't coalesce the two.
      Timer {
        interval: 50
        running: room.remapping
        onTriggered: room.remapping = false
      }
      Connections {
        target: room.modelData
        function onXChanged() { remapSettle.restart() }
        function onYChanged() { remapSettle.restart() }
      }
    }
  }
}
