pragma ComponentBehavior: Bound

import QtQuick
import Quickshell
import Quickshell.Io
import qs.Commons
import qs.Commons as Commons
import qs.Ui
import "Spaces.mjs" as Spaces

// The "Add a machine" dialog, from the button at the sidebar's foot. It lists
// the hosts your ssh config names (`space ssh-hosts`), or takes one typed as
// ssh reaches it, and adds each through the companion that offers adding
// machines (`add_machine` in its `companions/<id>.json`), with its name and
// ssh target appended. Spaces knows nothing of what that does: a host shows
// as added once the command succeeds, or a sidebar group of its name is
// there. The command can't prompt, so when it fails, its message says what
// to do in a terminal instead, with a Copy button for the command it names.
// It's a floating window rather than a layer above the windows, so whatever
// its ssh asks you meanwhile, such as a password manager approving the key,
// opens on top of it (`hypr/omarchy-spaces.lua` floats and centres it, by its
// title). Escape closes it.
FloatingWindow {
  id: root

  property var controller: null

  readonly property var adder: controller ? controller.machineAdder : null
  readonly property var groups: controller ? (controller.now.groups || []) : []
  property var hosts: []
  property bool hostsRead: false
  // What adding each machine came to, by its name: `{ state: "adding" |
  // "failed" | "added", message }`. Replaced whole, so bindings see a change.
  property var progress: ({})
  readonly property string typedName: Spaces.machineName(field.text)

  readonly property color foreground: Commons.Color.popups.text
  readonly property color accent: Commons.Color.accent
  readonly property color addedColor: (controller && controller.statusColors && controller.statusColors.done) ? controller.statusColors.done : "#4ade80"
  readonly property int rowHeight: Math.max(Style.space(40), Style.font.body + Style.spacing.controlPaddingY * 4)
  readonly property int pad: Style.spacing.popupPadding + Style.spacing.lg
  readonly property real screenHeight: root.screen ? root.screen.height : 900

  title: "Add a machine"
  color: Commons.Color.popups.background
  // Fixed once Hyprland maps it, which doesn't follow a window asking to
  // grow, so it starts as tall as the list may need.
  implicitWidth: Style.space(560)
  implicitHeight: Math.min(Style.space(680), root.screenHeight - Style.space(120))

  // Shown while the controller says so. Closed from Hyprland (Super+W), it
  // tells the controller, rather than being bound to it, which would then
  // stop it showing again.
  readonly property bool wanted: !!adder && !!controller && controller.addMachineOpen
  onWantedChanged: root.visible = root.wanted
  visible: false

  onVisibleChanged: {
    if (!visible) {
      if (root.wanted) root.controller.closeAddMachine()
      return
    }
    field.text = ""
    root.hostsRead = false
    // Failures are for the time they happened; what's added stays added.
    var kept = {}
    for (var name in root.progress) if (root.progress[name].state !== "failed") kept[name] = root.progress[name]
    root.progress = kept
    hostsProc.running = true
    Qt.callLater(function() { field.forceActiveFocus() })
  }

  function close() {
    if (root.controller) root.controller.closeAddMachine()
  }

  function isAdded(name) {
    if (root.progress[name] && root.progress[name].state === "added") return true
    return root.groups.some(function(g) { return g.id === name })
  }

  function setProgress(name, value) {
    var next = Object.assign({}, root.progress)
    next[name] = value
    root.progress = next
  }

  // Adds `name`, reached over ssh as `target`, through the companion.
  function add(name, target) {
    if (!root.adder || !name || !target) return
    var current = root.progress[name]
    if (current && current.state === "adding") return
    var command = root.adder.addMachine.concat([name, target])
    root.setProgress(name, { state: "adding", message: "" })
    adding.createObject(root, { name: name, command: command })
  }

  function addTyped() {
    var target = field.text.trim()
    if (target && root.typedName) root.add(root.typedName, target)
  }

  function copy(text) {
    Quickshell.execDetached(["wl-copy", "--", text])
  }

  Process {
    id: hostsProc
    command: ["space", "ssh-hosts"]
    stdout: StdioCollector {
      onStreamFinished: {
        root.hosts = Spaces.parseSshHosts(text, Quickshell.env("USER") || "")
        root.hostsRead = true
      }
    }
  }

  // One add, running beside any others. It's done once it has both exited
  // and finished saying why.
  Component {
    id: adding

    Process {
      id: proc
      property string name: ""
      property int code: -1
      property bool told: false
      running: true
      stdout: StdioCollector {}
      stderr: StdioCollector {
        id: why
        onStreamFinished: { proc.told = true; proc.finish() }
      }
      onExited: function(exitCode) { proc.code = exitCode; proc.finish() }

      function finish() {
        if (proc.code < 0 || !proc.told) return
        root.setProgress(proc.name, proc.code === 0
          ? { state: "added", message: "" }
          : { state: "failed", message: Spaces.addFailure(why.text, proc.command) })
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
          text: "Add a machine"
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

      Text {
        width: parent.width
        wrapMode: Text.Wrap
        textFormat: Text.PlainText
        text: "A VPS, a Mac mini, a box at home: " + (root.adder ? root.adder.label : "") + " reaches it over ssh, and what runs there keeps going while your laptop sleeps."
        color: root.foreground
        opacity: 0.7
        font.family: Style.font.family
        font.pixelSize: Style.font.body
        lineHeight: 1.2
      }

      Item { width: 1; height: Style.spacing.xs }

      Text {
        textFormat: Text.PlainText
        text: "From your ssh config"
        color: root.foreground
        opacity: 0.5
        font.family: Style.font.family
        font.pixelSize: Style.font.bodySmall
      }

      Text {
        visible: root.hostsRead && root.hosts.length === 0
        width: parent.width
        wrapMode: Text.Wrap
        textFormat: Text.PlainText
        text: "~/.ssh/config names no hosts yet."
        color: root.foreground
        opacity: 0.7
        font.family: Style.font.family
        font.pixelSize: Style.font.body
      }
    }

    ListView {
      id: list
      // What's left between the rest; a longer list scrolls.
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
        readonly property var entry: root.progress[modelData.name] || null
        readonly property bool added: root.isAdded(modelData.name)
        readonly property bool failed: !added && !!entry && entry.state === "failed"
        readonly property string suggested: failed ? Spaces.suggestedCommand(entry.message) : ""

        width: ListView.view.width
        spacing: Style.spacing.xs

        MachineRow {
          width: parent.width
          name: host.modelData.name
          detail: host.modelData.detail
          added: host.added
          busy: !host.added && !!host.entry && host.entry.state === "adding"
          onAdd: root.add(host.modelData.name, host.modelData.name)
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
        text: "Or type how ssh reaches it"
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
          placeholderText: "user@host"
          foreground: root.foreground
          font.family: Style.font.family
          font.pixelSize: Style.font.body
          onAccepted: root.addTyped()
          Keys.onEscapePressed: root.close()
        }

        Button {
          id: typedAdd
          readonly property var entry: root.typedName ? root.progress[root.typedName] || null : null
          readonly property bool busy: !!entry && entry.state === "adding"
          anchors.right: parent.right
          anchors.verticalCenter: parent.verticalCenter
          height: field.height
          text: busy ? "Adding…" : root.typedName && root.isAdded(root.typedName) ? "Added" : "Add"
          bordered: true
          foreground: root.foreground
          opacity: root.typedName && !busy ? 1 : 0.4
          onClicked: if (!busy) root.addTyped()
        }
      }

      Failure {
        readonly property var entry: root.typedName ? root.progress[root.typedName] || null : null
        visible: !!entry && entry.state === "failed" && !root.hosts.some(function(h) { return h.name === root.typedName })
        width: parent.width
        leftPadding: 0
        message: visible ? entry.message : ""
        suggested: visible ? Spaces.suggestedCommand(entry.message) : ""
      }
    }
  }

  // A host: its server icon, name and where it reaches, then Add, Adding…
  // or Added.
  component MachineRow: Item {
    id: machine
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
        text: machine.name
        color: root.foreground
        font.family: Style.font.family
        font.pixelSize: Style.font.subtitle
        elide: Text.ElideRight
      }

      Text {
        width: Math.max(0, parent.width - nameText.width - parent.spacing)
        anchors.baseline: nameText.baseline
        visible: machine.detail !== "" && machine.detail !== machine.name
        textFormat: Text.PlainText
        text: machine.detail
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
      width: machine.added ? addedRow.implicitWidth : addButton.implicitWidth
      height: addButton.implicitHeight

      Button {
        id: addButton
        visible: !machine.added
        anchors.right: parent.right
        text: machine.busy ? "Adding…" : "Add"
        bordered: true
        foreground: root.foreground
        opacity: machine.busy ? 0.5 : 1
        onClicked: if (!machine.busy) machine.add()
      }

      Row {
        id: addedRow
        visible: machine.added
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

  // Why adding a machine failed, set in under its name, and a Copy button for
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
