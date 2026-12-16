pragma ComponentBehavior: Bound

import QtQuick
import Quickshell
import Quickshell.Wayland
import qs.Commons
import qs.Commons as Commons
import qs.Ui
import "Spaces.mjs" as Spaces

// Renames a local sidebar group, opened from its header's menu in the menu's
// place. The field starts with the current display name selected, so typing
// replaces it and Right/End moves past it (as renaming a space or tab does).
// Enter saves after trimming and checking for duplicates (including hidden
// provider groups: Spaces.validateRenameGroup); Escape or a click outside
// cancels without changing anything. Only the group's display name changes,
// keyed by its stable id; membership, order, folding and provider commands
// stay as they are.
PanelWindow {
  id: root

  property var controller: null
  property string name: ""
  property bool selected: false
  property string error: ""

  readonly property string groupId: root.controller ? root.controller.groupRenameFor : ""
  readonly property var now: root.controller ? root.controller.now : Spaces.EMPTY
  readonly property var groupNames: root.controller && root.controller.sidebar
    ? (root.controller.sidebar.groupNames || {}) : ({})
  readonly property bool targetExists: root.groupId !== ""
    && Spaces.groupExists(root.groupId, root.now.spaces, root.now.groups || [])

  readonly property color foreground: Commons.Color.popups.text
  readonly property color accent: Commons.Color.accent
  readonly property var borderSpec: Border.localOrSurfaceSpec("popups", "border", Commons.Color.popups.border, Commons.Color.popups.border, Style.normalBorderWidth)
  readonly property int edge: Style.spacing.md
  readonly property int rowHeight: Math.max(Style.spacing.popupRowHeight, Style.font.body + Style.spacing.controlPaddingY * 2)

  visible: !!root.controller && root.groupId !== "" && !!root.controller.menuScreen
  screen: controller ? controller.menuScreen : null
  anchors { top: true; bottom: true; left: true; right: true }
  exclusionMode: ExclusionMode.Ignore
  color: "transparent"
  WlrLayershell.namespace: "omarchy-spaces-group-rename"
  WlrLayershell.layer: WlrLayer.Overlay
  WlrLayershell.keyboardFocus: WlrKeyboardFocus.Exclusive

  function resetEditing() {
    root.name = Spaces.groupLabel(root.groupId, root.now.groups || [], root.groupNames)
    root.error = ""
    root.selected = root.name !== ""
    Qt.callLater(function() { keys.forceActiveFocus() })
  }

  onVisibleChanged: if (visible) root.resetEditing()
  onGroupIdChanged: if (visible) root.resetEditing()
  // The group disappeared while its rename editor was open: close the editor.
  onTargetExistsChanged: if (root.groupId !== "" && !root.targetExists && root.controller) root.controller.closeMenu()

  function commit() {
    if (!root.controller) return
    if (!root.controller.groupNamesReady) {
      root.error = "Group names are still loading"
      return
    }
    var checked = Spaces.validateRenameGroup(root.groupId, root.name, root.now.spaces, root.now.groups || [], root.groupNames)
    if (!checked.ok) {
      if (!Spaces.groupExists(root.groupId, root.now.spaces, root.now.groups || [])) {
        root.controller.closeMenu()
        return
      }
      root.error = checked.error
      return
    }
    if (!checked.unchanged && !root.controller.setGroupName(checked.id, checked.name)) {
      root.error = "Couldn't rename that group"
      return
    }
    root.controller.closeMenu()
  }

  // Anywhere outside the card cancels.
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
      var deletes = event.key === Qt.Key_Backspace || event.key === Qt.Key_Delete
          || (ctrl && event.key === Qt.Key_U)
      if (event.key === Qt.Key_Escape) {
        root.controller.closeMenu()
      } else if (event.key === Qt.Key_Return || event.key === Qt.Key_Enter) {
        if (!event.isAutoRepeat) root.commit()
      } else if (ctrl && event.key === Qt.Key_A) {
        root.selected = root.name !== ""
      } else if (root.selected && deletes) {
        root.name = ""
        root.error = ""
      } else if (root.selected && (event.key === Qt.Key_Right || event.key === Qt.Key_End)) {
        // Move past the selected name to append to it.
      } else if (root.selected && printable) {
        root.name = Spaces.nameInput("", event.text)
        root.error = ""
      } else if (Util.editsFilter(event, root.name)) {
        root.name = Util.editedFilter(event, root.name)
        root.error = ""
      } else if (printable) {
        root.name = Spaces.nameInput(root.name, event.text)
        root.error = ""
      } else {
        return
      }
      if (!(ctrl && event.key === Qt.Key_A)) root.selected = false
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
          text: "Rename group"
          color: root.foreground
          opacity: 0.5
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
        height: root.rowHeight

        Row {
          anchors.left: parent.left
          anchors.right: parent.right
          anchors.leftMargin: Style.spacing.controlPaddingX
          anchors.rightMargin: Style.spacing.controlPaddingX
          anchors.verticalCenter: parent.verticalCenter
          spacing: 0
          clip: true

          Text {
            id: nameText
            visible: root.name !== ""
            width: visible ? Math.min(implicitWidth, parent.width - (root.selected ? 0 : caret.width)) : 0
            textFormat: Text.PlainText
            text: root.name
            color: root.foreground
            font.family: Style.font.family
            font.pixelSize: Style.font.body
            elide: root.selected ? Text.ElideRight : Text.ElideLeft

            Rectangle {
              visible: root.selected
              z: -1
              width: Math.min(nameText.contentWidth, nameText.width)
              height: Style.font.subtitle + Style.spacing.xxs
              anchors.verticalCenter: parent.verticalCenter
              radius: Math.max(1, Style.space(2))
              color: Qt.rgba(root.accent.r, root.accent.g, root.accent.b, 0.3)
            }
          }

          Rectangle {
            id: caret
            visible: !root.selected
            width: Math.max(1, Style.space(2))
            height: Style.font.body + Style.spacing.xxs
            anchors.verticalCenter: parent.verticalCenter
            color: root.accent

            SequentialAnimation on opacity {
              running: root.visible && caret.visible
              loops: Animation.Infinite
              alwaysRunToEnd: false
              NumberAnimation { to: 1; duration: 0 }
              PauseAnimation { duration: 530 }
              NumberAnimation { to: 0; duration: 0 }
              PauseAnimation { duration: 530 }
            }
          }

          Text {
            visible: root.name === ""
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
        text: "Enter to save · Esc to cancel"
        color: root.foreground
        opacity: 0.45
        font.family: Style.font.family
        font.pixelSize: Style.font.bodySmall
      }
    }
  }
}
