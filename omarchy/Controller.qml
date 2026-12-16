pragma ComponentBehavior: Bound

import QtQuick
import Quickshell
import Quickshell.Hyprland
import Quickshell.Io
import Quickshell.Wayland
import qs.Commons
import "Spaces.mjs" as Spaces

// Shared interaction and theme state for the plugin: context menus
// (SpaceMenu.qml), the tab move picker (MovePicker.qml), the icon picker
// (IconPicker.qml), inline renaming for spaces and tabs, the theme's badge and
// status colours, and the top-layer panel that holds the keyboard while typing
// (renaming or searching the sidebar).
Item {
  id: root

  // What `space watch` says (Watch.qml), and the sidebar (Sidebar.qml).
  property var watch: null
  property var sidebar: null
  readonly property var now: root.watch ? root.watch.now : Spaces.EMPTY
  readonly property var here: Spaces.focusedMonitor(root.now)
  readonly property var rows: root.sidebar ? root.sidebar.rows : root.now.spaces

  // What is being renamed: a space's id, as `space rename` takes it, or a
  // tab's, as `space tab rename` does. The name typed so far, and whether all
  // of it is selected, as it starts, for typing to replace. The name it had,
  // and whether you had given it that name.
  property string renaming: ""
  property string nameText: ""
  property bool nameSelected: false
  property string nameFrom: ""
  property bool nameWasSet: false
  property double renamedAt: 0
  // Whether the sidebar was expanded only for the rename, to collapse once it
  // ends.
  property bool renameOnly: false
  readonly property bool naming: renaming !== ""
  // Whatever holds the keyboard: a name being typed or the sidebar's search.
  readonly property bool typing: root.naming || (!!root.sidebar && root.sidebar.searching)

  // The id of the space whose menu is open, its row, and where on the screen
  // it opens; or, opened on a tab, its id and the tab, which is only there
  // while you are in its space.
  property string menuFor: ""
  readonly property var menuRow: menuFor ? rows.find(function(row) { return row.id === menuFor }) || null : null
  property string menuTabFor: ""
  readonly property var menuTabAt: root.menuTabFor ? Spaces.findTab(root.now, root.menuTabFor) : null
  readonly property var menuTab: root.menuTabAt ? root.menuTabAt.tab : null
  // Gone to another space, or the tab ended: the menu doesn't come back.
  onMenuTabChanged: if (!root.menuTab && root.menuTabFor) root.closeMenu()
  // Or, opened on a group's header in the sidebar, its id and the group its
  // provider reports, whose menu items it gives (Spaces.groupActions).
  property string menuGroupFor: ""
  readonly property var menuGroup: root.menuGroupFor
    ? (root.now.groups || []).find(function(g) { return g.id === root.menuGroupFor }) || null
    : null
  // Its provider stopped reporting it: the menu goes, unless it's a local
  // group that can still be renamed from that menu.
  onMenuGroupChanged: if (!root.menuGroup && root.menuGroupFor && !Spaces.canRenameGroup(root.menuGroupFor)) root.closeMenu()
  // The local group whose "Rename group…" editor is open (GroupRename.qml),
  // in the menu's place.
  property string groupRenameFor: ""
  // Group display names are loaded from disk before any rename/new-group name
  // can be saved, so startup can't overwrite existing names.
  readonly property bool groupNamesReady: !root.sidebar || root.sidebar.groupNamesLoaded
  // The space whose "Move to group…" picker is open (GroupPicker.qml), in the
  // menu's place. A row that goes meanwhile closes it.
  property string groupPickerFor: ""
  readonly property var groupPickerRow: root.groupPickerFor
    ? rows.find(function(row) { return row.id === root.groupPickerFor }) || null
    : null
  onGroupPickerRowChanged: if (!root.groupPickerRow && root.groupPickerFor) root.closeMenu()
  readonly property var menuTabSpace: {
    var id = root.menuTabAt && root.menuTabAt.monitor ? root.menuTabAt.monitor.space : ""
    return id ? rows.find(function(row) { return row.id === id }) || null : null
  }
  readonly property var menuActions: root.menuTabFor
    ? Spaces.tabActions(root.menuTab, root.menuTabAt ? root.menuTabAt.monitor : root.here, root.moveTargets.length > 0, root.now.menu ? root.now.menu.tab : [], root.menuTabSpace ? root.menuTabSpace.meta : null)
    : root.menuGroupFor ? Spaces.groupMenuActions(root.menuGroup, root.menuGroupFor)
    : Spaces.rowActions(root.menuRow, root.now.menu ? root.now.menu.space : [])
  // Whether the tab's menu has given way to asking whether to close it, and
  // what it asks.
  property bool confirmingClose: false
  readonly property string closeWarning: Spaces.closeTabWarning(root.menuTab)
  // Whether it has given way to picking a space to move a tab or window to
  // (MovePicker.qml), or a key opened that by itself, in the middle of the
  // screen; and the spaces to pick from.
  property bool movingTab: false
  property bool movingWindow: false
  property bool moveWindowSilent: false
  // The window the picker was opened on, by address, and the space it was
  // dragged from; focus can move while it is open, to the window under the
  // pointer when it closes.
  property string moveWindowAddress: ""
  property string moveWindowFrom: ""
  property bool moveCentered: false
  // The space whose tab or window is moving, and the spaces it can go to:
  // only those on the same host (any local spaces, or the same remote host),
  // never across the local/remote boundary or between hosts.
  readonly property string moveSourceId: {
    if (root.movingWindow) return root.moveWindowFrom || root.here.space
    if (root.menuTabAt && root.menuTabAt.monitor) return root.menuTabAt.monitor.space
    return root.here.space
  }
  readonly property var moveTargets: Spaces.sendTargets(root.rows, root.moveSourceId)
  property real menuX: 0
  property real menuY: 0
  property var menuScreen: null

  // The id of the space whose icon is being picked, where the picker opens
  // (the menu's place), and the icon its badge shows meanwhile: the one under
  // the picker's cursor, or "" for the one it has.
  property string iconFor: ""
  readonly property var iconRow: iconFor ? rows.find(function(row) { return row.id === iconFor }) || null : null
  property string iconPreview: ""
  property string pickingFileFor: ""
  readonly property string pickIconScript: String(Qt.resolvedUrl("pick-icon.py")).replace(/^file:\/\//, "")

  readonly property string home: Quickshell.env("HOME") || ""
  // The colours spaces' badges take, from the theme's colors.toml.
  property var palette: Spaces.DEFAULT_PALETTE
  // The colours of agents' statuses, from it too (StatusDot.qml).
  property var statusColors: null

  // Runs a `space` command that changes the spaces, beside any still running:
  // `space new` takes until its terminal is up. `space watch` sees what it
  // changes, and prints the list again.
  function run(args) {
    Quickshell.execDetached(args)
  }

  function focusedScreen() {
    var monitor = Hyprland.focusedMonitor
    var name = monitor ? String(monitor.name || "") : ""
    for (var i = 0; i < Quickshell.screens.length; i++) {
      if (Quickshell.screens[i].name === name) return Quickshell.screens[i]
    }
    return Quickshell.screens.length > 0 ? Quickshell.screens[0] : null
  }

  function focusKeys() {
    Qt.callLater(function() { keyCatcher.forceActiveFocus() })
  }

  // Opens a space's menu at a point on `screen`. The menu takes the keyboard,
  // so a search ends, leaving the sidebar open.
  function openMenu(id, x, y, screen) {
    root.placeMenu(x, y, screen)
    root.menuFor = id
  }

  // Opens the menu of a tab of the space you are in, as it does a space's.
  function openTabMenu(id, x, y, screen) {
    root.placeMenu(x, y, screen)
    root.menuTabFor = id
  }

  // Opens a sidebar group's menu, as it does a space's.
  function openGroupMenu(id, x, y, screen) {
    root.placeMenu(x, y, screen)
    root.menuGroupFor = id
  }

  function placeMenu(x, y, screen) {
    root.closeMenu()
    root.endNaming(false)
    root.closeIconPicker()
    if (root.sidebar) root.sidebar.cancelSearch()
    root.menuX = x
    root.menuY = y
    root.menuScreen = screen || (root.sidebar ? root.sidebar.screen : null) || root.focusedScreen()
  }

  function closeMenu() {
    root.menuFor = ""
    root.menuTabFor = ""
    root.menuGroupFor = ""
    root.groupRenameFor = ""
    root.groupPickerFor = ""
    root.confirmingClose = false
    root.movingTab = false
    root.movingWindow = false
    root.moveWindowSilent = false
    root.moveWindowAddress = ""
    root.moveWindowFrom = ""
    root.moveCentered = false
  }

  // Acts on whatever the menu is open on. A tab with windows asks first.
  function pickAction(id) {
    if (id === "close-tab" && root.closeWarning !== "") root.confirmingClose = true
    else if (id === "close-tab") root.closeTab()
    else if (id === "move-tab") root.movingTab = true
    else if (id === "move-group") root.openGroupPicker(root.menuRow)
    else if (id === "rename-group") root.startGroupRename(root.menuGroupFor)
    else if (root.menuGroupFor) root.runGroupAction(id)
    else if (String(id).indexOf("custom:") === 0) root.runCustomAction(id)
    else root.act(id, root.menuTabFor ? root.menuTab : root.menuRow)
  }

  // Opens the rename editor for a local group in the menu's place. Only local
  // groups other than This computer that still exist can be renamed, and only
  // once display names have loaded; provider groups keep their provider's name
  // and actions.
  function startGroupRename(id) {
    if (!Spaces.canRenameGroup(id)
        || !Spaces.groupExists(id, root.now.spaces, root.now.groups || [])
        || !root.groupNamesReady) {
      root.closeMenu()
      return
    }
    var x = root.menuX
    var y = root.menuY
    var screen = root.menuScreen
    root.closeMenu()
    root.menuX = x
    root.menuY = y
    root.menuScreen = screen
    root.groupRenameFor = String(id).trim()
  }

  // Saves a local group's display name (and the new group's name when it
  // needed an alternate id), shared by the sidebar, picker and validation.
  function setGroupName(id, name) {
    if (!root.sidebar) return false
    return root.sidebar.setGroupName(id, name)
  }

  // Picks a group to move a space to in the menu's place.
  function openGroupPicker(row) {
    if (!row || row.id === "home" || !Spaces.isLocalSpace(row)) return
    var x = root.menuX
    var y = root.menuY
    var screen = root.menuScreen
    root.closeMenu()
    root.menuX = x
    root.menuY = y
    root.menuScreen = screen
    root.groupPickerFor = row.id
  }

  // Moves a local space into another local group ("" for This computer) by
  // changing its `meta.group` only. Shared by the menu picker and sidebar drag
  // and drop; provider-owned spaces and provider groups are refused here too.
  // With `onMoved`, runs the command in a Process and calls it only on exit 0
  // (used to save a new group's alternate display name after the move works).
  property var groupMoveQueue: []
  function moveSpaceToGroup(spaceId, groupId, onMoved) {
    var row = root.rows.find(function(r) { return r.id === spaceId })
    if (!row) return false
    var target = groupId == null ? "" : String(groupId).trim()
    var args = Spaces.groupMoveCommand(row, target)
    if (args.length === 0) return false
    root.closeMenu()
    if (typeof onMoved === "function") {
      root.groupMoveQueue.push({ argv: args, done: onMoved })
      root.runNextGroupMove()
    } else {
      root.run(args)
    }
    return true
  }

  property bool groupMoveRunning: false
  function runNextGroupMove() {
    if (root.groupMoveRunning || root.groupMoveQueue.length === 0) return
    var next = root.groupMoveQueue.shift()
    groupMoveProc.done = next.done || null
    groupMoveProc.command = next.argv
    root.groupMoveRunning = true
    groupMoveProc.running = true
  }

  Process {
    id: groupMoveProc
    property var done: null
    onExited: function(code) {
      root.groupMoveRunning = false
      var done = groupMoveProc.done
      groupMoveProc.done = null
      if (code === 0 && done) done()
      Qt.callLater(root.runNextGroupMove)
    }
  }

  // Picks a space to send the tab you are on to, from the keyboard; again,
  // it stops.
  function sendTab() {
    if (root.movingTab) {
      root.closeMenu()
      return
    }
    var here = root.here
    if (!here.tab) return
    root.placeMenu(0, 0, root.focusedScreen())
    // Before the tab, so its menu doesn't flash up first.
    root.moveCentered = true
    root.movingTab = true
    root.menuTabFor = here.tab
  }

  // Sends the tab to a space on the same host, and you with it.
  function sendTabTo(id) {
    var target = root.menuTabFor
    var sourceId = root.moveSourceId
    var from = root.rows.find(function(r) { return r.id === sourceId }) || null
    var to = root.rows.find(function(r) { return r.id === id }) || null
    root.closeMenu()
    if (!target || !Spaces.canSendBetween(from, to)) return
    root.run(["space", "tab", "send", target, id])
  }

  // Picks a space to send the focused window to, from the keyboard; again,
  // it stops. With no window focused there is nothing to send, so it doesn't
  // open.
  function sendWindow(silent) {
    if (root.movingWindow) {
      root.closeMenu()
      return
    }
    // `activeToplevel` keeps the last window that had focus when focus goes
    // to an empty workspace, so it counts only while it is on the focused one.
    var toplevel = Hyprland.activeToplevel
    var focused = Hyprland.focusedWorkspace
    var onFocused = !!toplevel && !!toplevel.workspace && !!focused && toplevel.workspace.id === focused.id
    var address = onFocused ? String(toplevel.address || "").trim() : ""
    if (!address) return
    root.placeMenu(0, 0, root.focusedScreen())
    root.moveWindowAddress = address.indexOf("0x") === 0 ? address : "0x" + address
    root.moveWindowFrom = root.here.space
    root.moveCentered = true
    root.movingWindow = true
    root.moveWindowSilent = silent === true
  }

  // Sends the window the picker opened on to a space on the same host,
  // following unless `silent`.
  function sendWindowTo(id, silent) {
    var quiet = silent === true || root.moveWindowSilent
    var address = root.moveWindowAddress
    var sourceId = root.moveWindowFrom || root.here.space
    var from = root.rows.find(function(r) { return r.id === sourceId }) || null
    var to = root.rows.find(function(r) { return r.id === id }) || null
    root.closeMenu()
    if (!id || !address || !Spaces.canSendBetween(from, to)) return
    var args = ["space", "window", "send", id, "--window", address]
    if (quiet) args.push("--silent")
    root.run(args)
  }

  // Closes the tab whose menu is open, and its windows.
  function closeTab() {
    var target = root.menuTabFor
    root.closeMenu()
    if (target) root.run(["space", "tab", "close", target])
  }

  // Runs the command of an item of a group's menu.
  function runGroupAction(id) {
    var action = root.menuActions.find(function(a) { return a.id === id })
    root.closeMenu()
    if (action && action.command && action.command.length > 0) root.run(action.command)
  }

  // Runs a custom entry from `config.toml` (`[[menu.space]]` / `[[menu.tab]]`)
  // through `space menu run`.
  function runCustomAction(id) {
    var action = root.menuActions.find(function(a) { return a.id === id })
    var kind = root.menuTabFor ? "tab" : "space"
    var target = root.menuTabFor || root.menuFor
    var index = String(id).slice("custom:".length)
    root.closeMenu()
    if (target && index !== "") {
      var args = ["space", "menu", "run", kind, index, target]
      if (action && action.label) args.push("--label=" + String(action.label))
      root.run(args)
    }
  }

  // An action from a space's menu (Spaces.rowActions), or a tab's
  // (Spaces.tabActions).
  function act(id, row) {
    root.closeMenu()
    if (id === "rename") root.startRename(row)
    else if (id === "rename-tab") root.renameTab(row.id)
    else if (id === "icon") root.openIconPicker(row)
    else if (id === "clear-icon") root.run(["space", "icon", row.id, ""])
    else if (id === "close") root.run(["space", "close", row.id])
  }

  // Opens the icon picker for a space, where its menu was.
  function openIconPicker(row) {
    root.endNaming(false)
    root.iconPreview = ""
    root.iconFor = row.id
  }

  function closeIconPicker() {
    root.iconFor = ""
    root.iconPreview = ""
  }

  // Whether the "Add a host" dialog (AddHost.qml), from the globe beside the
  // sidebar's search, is open, and the providers that offer adding hosts,
  // without which there's neither the button nor the dialog.
  property bool addHostOpen: false
  readonly property var hostProviders: Spaces.hostProviders(root.now)

  function openAddHost() {
    root.closeMenu()
    root.closeIconPicker()
    root.endNaming(false)
    if (root.sidebar) root.sidebar.cancelSearch()
    root.addHostOpen = true
  }

  function closeAddHost() {
    root.addHostOpen = false
  }

  // Gives the space the icon picked in the picker.
  function pickIcon(icon) {
    var id = root.iconFor
    root.closeIconPicker()
    if (id && icon) root.run(["space", "icon", id, icon])
  }

  // Opens the native Files dialog (via xdg-desktop-portal) to pick a PNG/SVG
  // logo for the space, closing the overlay first so the dialog takes focus.
  function pickIconFromFile() {
    var id = root.iconFor
    if (!id || filePicker.running) return
    root.closeIconPicker()
    root.pickingFileFor = id
    filePicker.command = ["python3", root.pickIconScript, id]
    filePicker.running = true
  }

  Process {
    id: filePicker
    stdout: StdioCollector {
      onStreamFinished: {
        var id = root.pickingFileFor
        root.pickingFileFor = ""
        var path = String(text || "").trim()
        if (id && path) root.run(["space", "icon", id, path])
      }
    }
    onExited: function(code) {
      if (code !== 0) root.pickingFileFor = ""
    }
  }

  // Takes the keyboard to type a name over the one a space has. A sidebar
  // shown just for a search stays, as you are now using it.
  function startRename(row) {
    root.startNaming(row.id, row.label, row.named)
  }

  function startNaming(target, label, named) {
    root.endNaming(false)
    root.closeIconPicker()
    if (root.sidebar) root.sidebar.cancelSearch()
    root.renamedAt = Date.now()
    root.renameOnly = false
    root.renaming = target
    root.nameText = label
    root.nameFrom = label
    root.nameWasSet = named
    root.nameSelected = true
    root.focusKeys()
  }

  // Names a tab of the space you are in, by its id, or ("") the one you are
  // on: the bar shows the name as you type it. A sidebar shown just for a
  // search goes.
  function renameTab(id) {
    var target = id || root.here.tab
    var found = Spaces.findTab(root.now, target)
    if (!found) return
    var tab = found.tab
    if (root.renaming === target) return
    if (root.sidebar && root.sidebar.searching && root.sidebar.searchOnly) root.sidebar.hide()
    root.closeMenu()
    root.startNaming(target, tab.label, tab.named)
  }

  // Renames the space you are in, from the keyboard. `home` has no name to
  // change. A sidebar collapsed, or expanded just for a search, is expanded
  // just for the rename.
  function renameSpace() {
    var id = root.here.space
    if (!id || id === "home" || root.renaming === id || !root.sidebar) return
    var only = !root.sidebar.opened || (root.sidebar.searching && root.sidebar.searchOnly)
    if (!root.sidebar.opened) root.sidebar.show()
    var row = root.rows.find(function(r) { return r.id === id })
    if (!row) {
      if (only) root.sidebar.hide()
      return
    }
    root.closeMenu()
    root.startRename(row)
    root.renameOnly = only
  }

  // Enter commits the name typed, Escape (`commit` false) drops it. Leaving
  // an unnamed space's folder name as it was changes nothing; an empty name
  // has a named space called after its folder again. A sidebar expanded just
  // for the rename collapses again.
  function endNaming(commit) {
    if (!root.naming) return
    var target = root.renaming
    var to = root.nameText.trim()
    var unchanged = root.nameWasSet ? to === root.nameFrom : (to === root.nameFrom || to === "")
    root.renaming = ""
    root.nameText = ""
    root.nameSelected = false
    if (commit && !unchanged) root.run(Spaces.renameCommand(target, to))
    if (root.renameOnly) {
      root.renameOnly = false
      if (root.sidebar) root.sidebar.hide()
    }
  }

  // A new theme changes current/; the watch on a file inside it fires for the
  // whole directory, as it does for the bar.
  FileView {
    path: (Quickshell.env("XDG_STATE_HOME") || (root.home + "/.local/state")) + "/omarchy/current/theme/colors.toml"
    watchChanges: true
    printErrors: false
    onFileChanged: reload()
    onLoaded: {
      root.palette = Spaces.themePalette(text())
      root.statusColors = Spaces.statusColors(text())
    }
    onLoadFailed: {
      root.palette = Spaces.DEFAULT_PALETTE
      root.statusColors = null
    }
  }

  // The window whose title just changed. Hyprland follows a new title on the
  // focused window with `activewindowv2` for it, though the keyboard hasn't
  // moved, and Codex retitles its terminal several times a second while it
  // works.
  property string retitled: ""

  // A click on a window or a switch of tab during a search or a rename moves
  // the keyboard there, which ends it.
  Connections {
    target: Hyprland
    function onRawEvent(event) {
      var retitled = root.retitled
      if (event.name === "windowtitlev2") root.retitled = event.data.split(",")[0]
      else if (event.name !== "activewindow") root.retitled = ""
      var searching = !!root.sidebar && root.sidebar.searching
      if (!searching && !root.naming) return
      if (event.name !== "activewindowv2" && event.name !== "workspacev2") return
      if (event.name === "activewindowv2" && event.data === retitled) return
      if (root.naming && Date.now() - root.renamedAt >= 300) root.endNaming(false)
      if (searching && Date.now() - root.sidebar.searchedAt >= 300) root.sidebar.endSearch()
    }
  }

  // On the screen the sidebar expands on, holding the keyboard during a search
  // or a rename, which the bottom layer can't do the way the top layers can.
  // It reserves nothing.
  PanelWindow {
    id: keys
    screen: (root.sidebar && root.sidebar.screen) || root.focusedScreen()
    anchors { left: true; top: true; bottom: true }
    implicitWidth: 1
    exclusionMode: ExclusionMode.Ignore
    mask: Region {}
    color: "transparent"
    WlrLayershell.namespace: "omarchy-spaces-sidebar-keys"
    WlrLayershell.layer: WlrLayer.Top
    WlrLayershell.keyboardFocus: root.typing ? WlrKeyboardFocus.Exclusive : WlrKeyboardFocus.None

    Item {
      id: keyCatcher
      anchors.fill: parent
      focus: true

      Keys.priority: Keys.BeforeItem
      Keys.onPressed: function(event) {
        var ctrl = event.modifiers & Qt.ControlModifier
        var printable = event.text && event.text.length === 1 && !ctrl
            && event.text.charCodeAt(0) >= 32 && event.text.charCodeAt(0) !== 127
        if (root.naming) {
          // With the whole name selected, typing replaces it and deleting
          // clears it; Right or End puts the caret after it, to add to it.
          // Ctrl+A selects it again.
          var selected = root.nameSelected
          var deletes = event.key === Qt.Key_Backspace || event.key === Qt.Key_Delete
              || (ctrl && event.key === Qt.Key_U)
          if (event.key === Qt.Key_Escape) root.endNaming(false)
          else if (event.key === Qt.Key_Return || event.key === Qt.Key_Enter) root.endNaming(true)
          else if (ctrl && event.key === Qt.Key_A) root.nameSelected = root.nameText !== ""
          else if (selected && deletes) root.nameText = ""
          else if (selected && (event.key === Qt.Key_Right || event.key === Qt.Key_End)) {}
          else if (selected && printable) root.nameText = Spaces.nameInput("", event.text)
          else if (Util.editsFilter(event, root.nameText)) root.nameText = Util.editedFilter(event, root.nameText)
          else if (printable) root.nameText = Spaces.nameInput(root.nameText, event.text)
          else return
          if (!(ctrl && event.key === Qt.Key_A)) root.nameSelected = false
          event.accepted = true
          return
        }
        if (root.sidebar && root.sidebar.searching) {
          root.sidebar.handleSearchKey(event, ctrl, printable)
        }
      }
    }
  }
}
