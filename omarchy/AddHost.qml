pragma ComponentBehavior: Bound

import QtQuick
import Quickshell
import Quickshell.Io
import qs.Commons
import qs.Commons as Commons
import qs.Ui
import "Spaces.mjs" as Spaces

// The "Add a host" dialog, from the button at the sidebar's foot. It lists
// candidate hosts from the chosen provider's `hosts.discover` command (if
// offered) and takes one typed manually, adding each through the provider's
// `hosts.add` command (`providers/<id>.json`), with its target appended. The
// provider names the host, and Spaces knows nothing of SSH or any specific
// transport: a host shows as added once the command succeeds (printing the
// name it's under) or the provider's sidebar group of that name is there
// (`<provider>.<name>`, Spaces.groupId). The command can't
// prompt, so when it fails, its message says what to do in a terminal
// instead, with a Copy button for the command it names.
// It's a floating window rather than a layer above the windows, so whatever
// the provider brings up meanwhile, such as a password manager approving a
// key, opens on top of it (`hypr/omarchy-spaces.lua` floats and centres it,
// by its title). Escape closes it.
FloatingWindow {
  id: root

  property var controller: null

  readonly property var providers: controller ? controller.hostProviders : []
  property string selectedProviderId: ""
  readonly property var provider: {
    if (!providers || providers.length === 0) return null
    if (selectedProviderId) {
      var found = providers.find(function(p) { return p.id === selectedProviderId })
      if (found) return found
    }
    return providers[0]
  }
  readonly property var hostSpec: provider ? provider.hosts : null
  readonly property bool hasDiscover: !!hostSpec && hostSpec.discover.length > 0
  readonly property var groups: controller ? (controller.now.groups || []) : []
  property var hosts: []
  property bool hostsRead: false
  // What adding each host came to, by `<providerId>:<target>`: `{ state:
  // "adding" | "failed" | "added", message, group, grouped }`, `group` being
  // the id of its sidebar group once added, from the name the provider gave
  // it, and `grouped` whether that group has come since. Replaced whole, so bindings see a change.
  property var progress: ({})
  readonly property string typedTarget: field.text.trim()

  readonly property color foreground: Commons.Color.popups.text
  readonly property color accent: Commons.Color.accent
  readonly property color addedColor: (controller && controller.statusColors && controller.statusColors.done) ? controller.statusColors.done : "#4ade80"
  readonly property int rowHeight: Math.max(Style.space(40), Style.font.body + Style.spacing.controlPaddingY * 4)
  readonly property int pad: Style.spacing.popupPadding + Style.spacing.lg
  readonly property real screenHeight: root.screen ? root.screen.height : 900

  title: "Add a host"
  color: Commons.Color.popups.background
  // Fixed once Hyprland maps it, which doesn't follow a window asking to
  // grow, so it starts as tall as the list may need.
  implicitWidth: Style.space(560)
  implicitHeight: Math.min(Style.space(680), root.screenHeight - Style.space(120))

  // Shown while the controller says so. Closed from Hyprland (Super+W), it
  // tells the controller, rather than being bound to it, which would then
  // stop it showing again.
  readonly property bool wanted: !!provider && !!controller && controller.addHostOpen
  onWantedChanged: root.visible = root.wanted
  visible: false

  onVisibleChanged: {
    if (!visible) {
      if (root.wanted) root.controller.closeAddHost()
      return
    }
    field.text = ""
    // Keep only in-flight adds; live `groups` is the source of truth for
    // what's currently added, so removed hosts can be added again cleanly.
    var kept = {}
    for (var key in root.progress) if (root.progress[key].state === "adding") kept[key] = root.progress[key]
    root.progress = kept
    root.refreshHosts()
    Qt.callLater(function() { field.forceActiveFocus() })
  }

  onGroupsChanged: {
    // Once a sidebar group reports an added host, let `groups` be the source
    // of truth (`grouped`), so removing it later flips it back to "Add".
    var next = null
    for (var key in root.progress) {
      var entry = root.progress[key]
      if (entry.state !== "added" || !entry.group || entry.grouped) continue
      if (root.hasGroup(entry.group)) {
        if (!next) next = Object.assign({}, root.progress)
        next[key] = Object.assign({}, entry, { grouped: true })
      }
    }
    if (next) root.progress = next
  }

  function progressKey(target) {
    return (root.provider ? root.provider.id : "") + ":" + target
  }

  function entryFor(target) {
    return target ? (root.progress[root.progressKey(target)] || null) : null
  }

  function selectProvider(id) {
    if (root.selectedProviderId === id) return
    root.selectedProviderId = id
    root.refreshHosts()
  }

  function refreshHosts() {
    if (hostsProc.running) hostsProc.running = false
    root.hosts = []
    root.hostsRead = false
    if (!root.hasDiscover) {
      root.hostsRead = true
      return
    }
    hostsProc.command = root.hostSpec.discover.slice()
    hostsProc.running = true
  }

  function close() {
    if (root.controller) root.controller.closeAddHost()
  }

  function hasGroup(id) {
    return !!id && root.groups.some(function(g) { return g.id === id })
  }

  // Whether the host at `target` is added: adding it here succeeded (and its
  // group, once it came, is still there), or the provider has a sidebar group
  // of its `name`, when the provider said it in advance (a discovered host's).
  function isAdded(target, name) {
    var entry = root.entryFor(target)
    if (entry && entry.state === "added") return entry.grouped ? root.hasGroup(entry.group) : true
    return root.hasGroup(Spaces.groupId(root.provider ? root.provider.id : "", name))
  }

  function setProgress(key, value) {
    var next = Object.assign({}, root.progress)
    next[key] = value
    root.progress = next
  }

  // Adds the host at `target` through the selected provider, which names
  // it. `name`, for a discovered host, is the name it will have.
  function add(target, name) {
    if (!root.provider || !root.hostSpec || !target) return
    if (root.isAdded(target, name)) return
    var key = root.progressKey(target)
    var current = root.progress[key]
    if (current && current.state === "adding") return
    var command = root.hostSpec.add.concat([target])
    root.setProgress(key, { state: "adding", message: "", group: "" })
    adding.createObject(root, { progressKey: key, providerId: root.provider.id, command: command })
  }

  function addTyped() {
    root.add(root.typedTarget, "")
  }

  function copy(text) {
    Quickshell.execDetached(["wl-copy", "--", text])
  }

  Process {
    id: hostsProc
    command: []
    stdout: StdioCollector {
      onStreamFinished: {
        root.hosts = Spaces.parseDiscoveredHosts(text)
        root.hostsRead = true
      }
    }
  }

  // One add, running beside any others. It's done once it has exited and
  // finished saying both the name it's under and why it failed.
  Component {
    id: adding

    Process {
      id: proc
      property string progressKey: ""
      property string providerId: ""
      property int code: -1
      property int streamsDone: 0
      running: true
      stdout: StdioCollector {
        id: said
        onStreamFinished: { proc.streamsDone += 1; proc.finish() }
      }
      stderr: StdioCollector {
        id: why
        onStreamFinished: { proc.streamsDone += 1; proc.finish() }
      }
      onExited: function(exitCode) { proc.code = exitCode; proc.finish() }

      function finish() {
        if (proc.code < 0 || proc.streamsDone < 2) return
        var group = Spaces.groupId(proc.providerId, Spaces.addedName(said.text))
        root.setProgress(proc.progressKey, proc.code === 0
          ? { state: "added", message: "", group: group, grouped: root.hasGroup(group) }
          : { state: "failed", message: Spaces.addFailure(why.text, proc.command), group: "" })
        proc.destroy()
      }
    }
  }

  Item {
    id: card
    anchors.fill: parent

    // A click anywhere gives the field the keyboard back, for Escape.
    MouseArea {
      anchors.fill: parent
      acceptedButtons: Qt.AllButtons
      onPressed: field.forceActiveFocus()
    }

    Column {
      id: content
      x: root.pad
      y: root.pad
      width: card.width - root.pad * 2
      spacing: Style.spacing.lg

      Item {
        width: parent.width
        height: title.implicitHeight

        Text {
          id: title
          textFormat: Text.PlainText
          text: "Add a host"
          color: root.foreground
          font.family: Style.font.family
          font.pixelSize: Style.font.heading
        }

        Text {
          anchors.right: parent.right
          anchors.verticalCenter: title.verticalCenter
          textFormat: Text.PlainText
          text: "Esc"
          color: root.foreground
          opacity: 0.45
          font.family: Style.font.family
          font.pixelSize: Style.font.bodySmall
        }
      }

      // Shown only when multiple running providers offer adding hosts.
      Row {
        visible: root.providers.length > 1
        spacing: Style.spacing.sm

        Repeater {
          model: root.providers

          delegate: Button {
            required property var modelData
            readonly property bool active: !!root.provider && root.provider.id === modelData.id
            text: modelData.label
            bordered: true
            background: active ? Commons.Color.menu.selectedBackground : "transparent"
            foreground: active ? root.accent : root.foreground
            onClicked: root.selectProvider(modelData.id)
          }
        }
      }

      Text {
        width: parent.width
        wrapMode: Text.Wrap
        textFormat: Text.PlainText
        text: root.hostSpec && root.hostSpec.description
          ? root.hostSpec.description
          : "Add another host through " + (root.provider ? root.provider.label : "your session provider") + "."
        color: root.foreground
        opacity: 0.7
        font.family: Style.font.family
        font.pixelSize: Style.font.body
        lineHeight: 1.2
      }

      Item { visible: root.hasDiscover; width: 1; height: Style.spacing.xs }

      Text {
        visible: root.hasDiscover
        textFormat: Text.PlainText
        text: root.hostSpec && root.hostSpec.sourceLabel ? root.hostSpec.sourceLabel : "Available hosts"
        color: root.foreground
        opacity: 0.5
        font.family: Style.font.family
        font.pixelSize: Style.font.bodySmall
      }

      Text {
        visible: root.hasDiscover && root.hostsRead && root.hosts.length === 0
        width: parent.width
        wrapMode: Text.Wrap
        textFormat: Text.PlainText
        text: root.hostSpec && root.hostSpec.emptyLabel ? root.hostSpec.emptyLabel : "No hosts found."
        color: root.foreground
        opacity: 0.7
        font.family: Style.font.family
        font.pixelSize: Style.font.body
      }
    }

    ListView {
      id: list
      // What's left between the rest; a longer list scrolls.
      visible: root.hasDiscover
      x: root.pad
      width: card.width - root.pad * 2
      anchors.top: content.bottom
      anchors.topMargin: Style.spacing.lg
      anchors.bottom: typed.top
      clip: true
      boundsBehavior: Flickable.StopAtBounds
      spacing: Style.spacing.xxs
      model: root.hosts

      delegate: Column {
        id: host
        required property var modelData
        readonly property var entry: root.entryFor(modelData.target)
        readonly property bool added: root.isAdded(modelData.target, modelData.name)
        readonly property bool failed: !added && !!entry && entry.state === "failed"
        readonly property string suggested: failed ? Spaces.suggestedCommand(entry.message) : ""

        width: ListView.view.width
        spacing: Style.spacing.xs

        HostRow {
          width: parent.width
          name: host.modelData.name
          detail: host.modelData.detail
          added: host.added
          busy: !host.added && !!host.entry && host.entry.state === "adding"
          onAdd: root.add(host.modelData.target, host.modelData.name)
        }

        Failure {
          visible: host.failed
          width: parent.width
          message: host.failed ? host.entry.message : ""
          suggested: host.suggested
        }
      }
    }

    Column {
      id: typed
      x: root.pad
      width: card.width - root.pad * 2
      anchors.bottom: parent.bottom
      anchors.bottomMargin: root.pad
      spacing: Style.spacing.lg

      Item { width: 1; height: Style.spacing.xs }

      Text {
        textFormat: Text.PlainText
        text: root.hostSpec && root.hostSpec.inputLabel ? root.hostSpec.inputLabel : "Or enter a host"
        color: root.foreground
        opacity: 0.5
        font.family: Style.font.family
        font.pixelSize: Style.font.bodySmall
      }

      Item {
        width: parent.width
        height: Math.max(field.implicitHeight, typedAdd.implicitHeight)

        TextField {
          id: field
          anchors.left: parent.left
          anchors.right: typedAdd.left
          anchors.rightMargin: Style.spacing.controlGap
          anchors.verticalCenter: parent.verticalCenter
          placeholderText: root.hostSpec && root.hostSpec.placeholder ? root.hostSpec.placeholder : "host"
          foreground: root.foreground
          font.family: Style.font.family
          font.pixelSize: Style.font.body
          onAccepted: root.addTyped()
          Keys.onEscapePressed: root.close()
        }

        Button {
          id: typedAdd
          readonly property var entry: root.entryFor(root.typedTarget)
          readonly property bool added: root.isAdded(root.typedTarget, "")
          readonly property bool busy: !added && !!entry && entry.state === "adding"
          readonly property bool ready: !!root.typedTarget && !busy && !added
          anchors.right: parent.right
          anchors.verticalCenter: parent.verticalCenter
          height: field.height
          text: busy ? "Adding…" : added ? "Added" : "Add"
          bordered: true
          foreground: added ? root.addedColor : root.foreground
          opacity: ready || added ? 1 : 0.4
          onClicked: if (ready) root.addTyped()
        }
      }

      Failure {
        readonly property var entry: root.entryFor(root.typedTarget)
        visible: !!entry && entry.state === "failed" && !root.hosts.some(function(h) { return h.target === root.typedTarget })
        width: parent.width
        leftPadding: 0
        message: visible ? entry.message : ""
        suggested: visible ? Spaces.suggestedCommand(entry.message) : ""
      }
    }
  }

  // A host: its server icon, name and detail, then Add, Adding… or Added.
  component HostRow: Item {
    id: hostRow
    property string name: ""
    property string detail: ""
    property bool added: false
    property bool busy: false
    signal add()

    height: root.rowHeight

    Rectangle {
      anchors.fill: parent
      radius: Style.cornerRadius
      color: rowMouse.containsMouse ? Commons.Color.menu.selectedBackground : "transparent"
    }

    MouseArea {
      id: rowMouse
      anchors.fill: parent
      hoverEnabled: true
    }

    Text {
      id: serverIcon
      x: Style.spacing.rowPaddingX
      anchors.verticalCenter: parent.verticalCenter
      textFormat: Text.PlainText
      // nf-md-server.
      text: "\u{f048b}"
      color: root.foreground
      opacity: 0.6
      font.family: Style.font.family
      font.pixelSize: Style.font.icon
    }

    Row {
      anchors.left: serverIcon.right
      anchors.leftMargin: Style.spacing.controlGap + Style.spacing.xs
      anchors.right: action.left
      anchors.rightMargin: Style.spacing.controlGap
      anchors.verticalCenter: parent.verticalCenter
      spacing: Style.spacing.controlGap
      clip: true

      Text {
        id: nameText
        width: Math.min(implicitWidth, parent.width)
        textFormat: Text.PlainText
        text: hostRow.name
        color: root.foreground
        font.family: Style.font.family
        font.pixelSize: Style.font.subtitle
        elide: Text.ElideRight
      }

      Text {
        width: Math.max(0, parent.width - nameText.width - parent.spacing)
        anchors.baseline: nameText.baseline
        visible: hostRow.detail !== "" && hostRow.detail !== hostRow.name
        textFormat: Text.PlainText
        text: hostRow.detail
        color: root.foreground
        opacity: 0.45
        font.family: Style.font.family
        font.pixelSize: Style.font.body
        elide: Text.ElideRight
      }
    }

    Item {
      id: action
      anchors.right: parent.right
      anchors.rightMargin: Style.spacing.lg
      anchors.verticalCenter: parent.verticalCenter
      width: hostRow.added ? addedRow.implicitWidth : addButton.implicitWidth
      height: addButton.implicitHeight

      Button {
        id: addButton
        visible: !hostRow.added
        anchors.right: parent.right
        text: hostRow.busy ? "Adding…" : "Add"
        bordered: true
        foreground: root.foreground
        opacity: hostRow.busy ? 0.5 : 1
        onClicked: if (!hostRow.busy) hostRow.add()
      }

      Row {
        id: addedRow
        visible: hostRow.added
        anchors.right: parent.right
        anchors.verticalCenter: parent.verticalCenter
        spacing: Style.spacing.md

        Text {
          anchors.verticalCenter: parent.verticalCenter
          textFormat: Text.PlainText
          // nf-md-check_circle_outline.
          text: "\u{f05e1}"
          color: root.addedColor
          font.family: Style.font.family
          font.pixelSize: Style.font.icon
        }

        Text {
          anchors.verticalCenter: parent.verticalCenter
          textFormat: Text.PlainText
          text: "Added"
          color: root.addedColor
          font.family: Style.font.family
          font.pixelSize: Style.font.body
        }
      }
    }
  }

  // Why adding a host failed, set in under its name, and a Copy button for
  // the command it says to run.
  component Failure: Column {
    id: failure
    property string message: ""
    property string suggested: ""

    leftPadding: Style.spacing.rowPaddingX + Style.font.icon + Style.spacing.controlGap + Style.spacing.xs
    rightPadding: Style.spacing.lg
    bottomPadding: Style.spacing.md
    spacing: Style.spacing.md

    Text {
      width: failure.width - failure.leftPadding - failure.rightPadding
      wrapMode: Text.Wrap
      textFormat: Text.PlainText
      text: failure.message
      color: root.foreground
      font.family: Style.font.family
      font.pixelSize: Style.font.body
      lineHeight: 1.2
    }

    Button {
      id: copyButton
      visible: failure.suggested !== ""
      property bool copied: false
      text: copied ? "Copied" : "Copy"
      background: Commons.Color.menu.selectedBackground
      foreground: root.foreground
      onClicked: {
        root.copy(failure.suggested)
        copied = true
        copiedReset.restart()
      }

      Timer {
        id: copiedReset
        interval: 1500
        onTriggered: copyButton.copied = false
      }
    }
  }
}
