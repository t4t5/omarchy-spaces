pragma ComponentBehavior: Bound

import QtQuick
import Quickshell
import Quickshell.Wayland
import qs.Commons
import qs.Commons as Commons
import qs.Ui
import "Spaces.mjs" as Spaces

// The group to move a space to, opened from its menu (SpaceMenu.qml) in the
// menu's place. It lists This computer, every existing group, and New group…;
// picking New group… turns the card into a one-line name field, where Enter
// creates and moves after trimming and checking for duplicates
// (Spaces.validateNewGroup). Escape or a click outside changes nothing.
PanelWindow {
  id: root

  property var controller: null
  property bool editingNew: false
  property string newName: ""
  property string error: ""
  property int current: -1

  readonly property var row: root.controller ? root.controller.groupPickerRow : null
  readonly property var groupNames: root.controller && root.controller.sidebar
    ? (root.controller.sidebar.groupNames || {}) : ({})
  readonly property var choices: {
    if (!root.controller || !root.row) return []
    var now = root.controller.now
    return Spaces.groupChoices(now.spaces, now.groups || [], Spaces.spaceGroup(root.row), root.groupNames)
  }
  readonly property var existingGroups: {
    if (!root.controller) return []
    var now = root.controller.now
    return Spaces.existingGroups(now.spaces, now.groups || [], root.groupNames)
  }
  readonly property string spaceLabel: root.row ? String(root.row.label || root.row.id) : ""

  readonly property color foreground: Commons.Color.popups.text
  readonly property color accent: Commons.Color.accent
  readonly property var borderSpec: Border.localOrSurfaceSpec("popups", "border", Commons.Color.popups.border, Commons.Color.popups.border, Style.normalBorderWidth)
  readonly property int edge: Style.spacing.md
  readonly property int rowHeight: Math.max(Style.spacing.popupRowHeight, Style.font.body + Style.spacing.controlPaddingY * 2)
  readonly property int listHeight: Math.min(root.choices.length * root.rowHeight, root.rowHeight * 8)

  visible: !!root.controller && root.controller.groupPickerFor !== "" && !!root.row && !!root.controller.menuScreen
  screen: controller ? controller.menuScreen : null
  anchors { top: true; bottom: true; left: true; right: true }
  exclusionMode: ExclusionMode.Ignore
  color: "transparent"
  WlrLayershell.namespace: "omarchy-spaces-group"
  WlrLayershell.layer: WlrLayer.Overlay
  WlrLayershell.keyboardFocus: WlrKeyboardFocus.Exclusive

  function firstEnabled() {
    for (var i = 0; i < root.choices.length; i++) {
      if (root.choices[i].enabled) return i
    }
    return -1
  }

  onVisibleChanged: {
    if (!visible) return
    root.editingNew = false
    root.newName = ""
    root.error = ""
    root.current = root.firstEnabled()
    Qt.callLater(function() { keys.forceActiveFocus() })
  }

  onChoicesChanged: {
    if (!root.editingNew && (root.current < 0 || root.current >= root.choices.length || !root.choices[root.current].enabled)) {
      root.current = root.firstEnabled()
    }
  }

  function move(by) {
    root.current = Spaces.stepAction(root.choices, root.current, by)
  }

  function activate(index) {
    var choice = root.choices[index]
    if (!choice || !choice.enabled) return
    if (choice.kind === "new") {
      root.editingNew = true
      root.newName = ""
      root.error = ""
      return
    }
    if (root.row) root.controller.moveSpaceToGroup(root.row.id, choice.id)
  }

  function commitNew() {
    if (!root.row) return
    if (!root.controller.groupNamesReady) {
      root.error = "Group names are still loading"
      return
    }
    var checked = Spaces.validateNewGroup(root.newName, root.choices, root.existingGroups, root.groupNames)
    if (!checked.ok) {
      root.error = checked.error
      return
    }
    // A reused old name can need a fresh id (`local.Name-2`). Save its typed
    // display name only after the space move succeeds, so a failed move never
    // leaves a name for a group that was never created.
    var moved = root.controller.moveSpaceToGroup(root.row.id, checked.id, function() {
      if (!root.controller.setGroupName(checked.id, checked.name))
        console.warn("omarchy-spaces: couldn't save the new group's name")
    })
    if (!moved) root.error = "Couldn't move the space into that group"
  }

  // Anywhere outside the card closes it.
  MouseArea {
    anchors.fill: parent
    acceptedButtons: Qt.AllButtons
    onPressed: root.controller.closeMenu()
  }

  Item {
    id: keys
    anchors.fill: parent
    focus: true
    Keys.priority: Keys.BeforeItem
    Keys.onPressed: function(event) {
      var ctrl = event.modifiers & Qt.ControlModifier
      var printable = event.text && event.text.length === 1 && !ctrl
          && event.text.charCodeAt(0) >= 32 && event.text.charCodeAt(0) !== 127
      if (root.editingNew) {
        if (event.key === Qt.Key_Escape) root.controller.closeMenu()
        else if (event.key === Qt.Key_Return || event.key === Qt.Key_Enter) {
          if (!event.isAutoRepeat) root.commitNew()
        } else if (Util.editsFilter(event, root.newName)) {
          root.newName = Util.editedFilter(event, root.newName)
          root.error = ""
        } else if (printable) {
          root.newName = Spaces.nameInput(root.newName, event.text)
          root.error = ""
        } else {
          return
        }
        event.accepted = true
        return
      }
      if (event.key === Qt.Key_Escape) root.controller.closeMenu()
      else if (event.key === Qt.Key_Up || event.text === "k" || event.key === Qt.Key_Backtab || (ctrl && event.key === Qt.Key_P)) root.move(-1)
      else if (event.key === Qt.Key_Down || event.text === "j" || event.key === Qt.Key_Tab || (ctrl && event.key === Qt.Key_N)) root.move(1)
      else if (event.key === Qt.Key_Return || event.key === Qt.Key_Enter) {
        if (!event.isAutoRepeat) root.activate(root.current)
      } else return
      event.accepted = true
    }
  }

  BorderSurface {
    id: card
    // Where the menu was, kept on the screen: above the pointer when there
    // isn't room below it.
    x: Math.max(root.edge, Math.min(root.controller ? root.controller.menuX : 0, root.width - width - root.edge))
    y: {
      var at = root.controller ? root.controller.menuY : 0
      return at + height + root.edge <= root.height ? at : Math.max(root.edge, at - height)
    }
    width: Math.min(Style.space(280), root.width - root.edge * 2)
    height: content.implicitHeight + contentTopInset + contentBottomInset
    color: Commons.Color.popups.background
    borderSpec: root.borderSpec
    radius: Style.cornerRadius
    padding: Style.spacing.xs

    // Clicks inside stay in the card.
    MouseArea {
      anchors.fill: parent
      acceptedButtons: Qt.AllButtons
    }

    Column {
      id: content
      x: card.contentLeftInset
      y: card.contentTopInset
      width: card.width - card.contentLeftInset - card.contentRightInset
      spacing: Style.spacing.xxs

      Item {
        width: parent.width
        height: root.rowHeight

        Text {
          anchors.left: parent.left
          anchors.right: parent.right
          anchors.leftMargin: Style.spacing.controlPaddingX
          anchors.rightMargin: Style.spacing.controlPaddingX
          anchors.verticalCenter: parent.verticalCenter
          textFormat: Text.PlainText
          text: root.editingNew ? "New group"
            : (root.spaceLabel !== "" ? "Move " + root.spaceLabel + " to group" : "Move to group")
          color: root.foreground
          opacity: root.editingNew ? 1 : 0.5
          font.family: Style.font.family
          font.pixelSize: Style.font.body
          elide: Text.ElideRight
        }
      }

      Rectangle {
        width: parent.width - Style.spacing.controlPaddingX * 2
        x: Style.spacing.controlPaddingX
        height: Math.max(1, Style.spacing.hairline)
        color: root.foreground
        opacity: 0.15
      }

      Item {
        width: parent.width
        height: root.editingNew ? editColumn.implicitHeight : root.listHeight

        ListView {
          id: list
          visible: !root.editingNew
          width: parent.width
          height: root.listHeight
          model: root.choices
          clip: true
          boundsBehavior: Flickable.StopAtBounds
          currentIndex: -1

          delegate: Rectangle {
            id: choiceItem
            required property var modelData
            required property int index
            readonly property bool hot: index === root.current && modelData.enabled

            width: list.width
            height: root.rowHeight
            radius: Style.cornerRadius
            color: choiceItem.hot ? Style.hoverFillFor(root.foreground, root.accent) : "transparent"
            opacity: modelData.enabled ? 1 : 0.45

            Text {
              id: choiceIcon
              anchors.left: parent.left
              anchors.leftMargin: Style.spacing.controlPaddingX
              anchors.verticalCenter: parent.verticalCenter
              width: Style.font.icon
              horizontalAlignment: Text.AlignHCenter
              textFormat: Text.PlainText
              text: choiceItem.modelData.icon || ""
              color: choiceItem.hot ? Style.hoverStateColor(root.foreground, root.accent) : root.foreground
              font.family: Style.font.family
              font.pixelSize: Style.font.icon
            }

            Text {
              anchors.left: choiceIcon.right
              anchors.right: choiceHint.left
              anchors.leftMargin: Style.spacing.controlGap
              anchors.rightMargin: Style.spacing.controlGap
              anchors.verticalCenter: parent.verticalCenter
              textFormat: Text.PlainText
              text: choiceItem.modelData.label
              color: choiceItem.hot ? Style.hoverStateColor(root.foreground, root.accent) : root.foreground
              font.family: Style.font.family
              font.pixelSize: Style.font.body
              elide: Text.ElideRight
            }

            Text {
              id: choiceHint
              anchors.right: parent.right
              anchors.rightMargin: Style.spacing.controlPaddingX
              anchors.verticalCenter: parent.verticalCenter
              textFormat: Text.PlainText
              text: choiceItem.modelData.current ? "Current" : ""
              color: root.foreground
              opacity: 0.5
              font.family: Style.font.family
              font.pixelSize: Style.font.bodySmall
            }

            MouseArea {
              anchors.fill: parent
              hoverEnabled: true
              cursorShape: choiceItem.modelData.enabled ? Qt.PointingHandCursor : Qt.ArrowCursor
              onPositionChanged: if (choiceItem.modelData.enabled) root.current = choiceItem.index
              onClicked: root.activate(choiceItem.index)
            }
          }
        }

        Column {
          id: editColumn
          visible: root.editingNew
          width: parent.width
          spacing: Style.spacing.xxs

          Item {
            width: parent.width
            height: root.rowHeight

            Row {
              anchors.left: parent.left
              anchors.right: parent.right
              anchors.leftMargin: Style.spacing.controlPaddingX
              anchors.rightMargin: Style.spacing.controlPaddingX
              anchors.verticalCenter: parent.verticalCenter
              clip: true

              Text {
                visible: root.newName !== ""
                width: Math.min(implicitWidth, parent.width - caret.width)
                textFormat: Text.PlainText
                text: root.newName
                color: root.foreground
                font.family: Style.font.family
                font.pixelSize: Style.font.body
                elide: Text.ElideLeft
              }

              Rectangle {
                id: caret
                width: Math.max(1, Style.space(2))
                height: Style.font.body + Style.spacing.xxs
                anchors.verticalCenter: parent.verticalCenter
                color: root.accent

                SequentialAnimation on opacity {
                  running: root.visible && root.editingNew
                  loops: Animation.Infinite
                  alwaysRunToEnd: false
                  NumberAnimation { to: 1; duration: 0 }
                  PauseAnimation { duration: 530 }
                  NumberAnimation { to: 0; duration: 0 }
                  PauseAnimation { duration: 530 }
                }
              }

              Text {
                visible: root.newName === ""
                leftPadding: Style.spacing.xxs
                textFormat: Text.PlainText
                text: "Group name"
                color: root.foreground
                opacity: 0.4
                font.family: Style.font.family
                font.pixelSize: Style.font.body
              }
            }
          }

          Text {
            visible: root.error !== ""
            width: parent.width
            leftPadding: Style.spacing.controlPaddingX
            rightPadding: Style.spacing.controlPaddingX
            wrapMode: Text.Wrap
            textFormat: Text.PlainText
            text: root.error
            color: root.foreground
            opacity: 0.85
            font.family: Style.font.family
            font.pixelSize: Style.font.bodySmall
          }

          Text {
            width: parent.width
            leftPadding: Style.spacing.controlPaddingX
            rightPadding: Style.spacing.controlPaddingX
            bottomPadding: Style.spacing.controlPaddingY
            textFormat: Text.PlainText
            text: "Enter to create · Esc to cancel"
            color: root.foreground
            opacity: 0.45
            font.family: Style.font.family
            font.pixelSize: Style.font.bodySmall
          }
        }
      }
    }
  }
}
