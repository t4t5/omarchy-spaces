pragma ComponentBehavior: Bound

import QtQuick
import Quickshell
import qs.Commons
import qs.Commons as Commons
import qs.Ui

// The built-in sidebar search block (`"search"` in `sidebar.widgets`). Click
// it, or press the key for it, to search the spaces list. Its magnifier alone
// until you point at it or search; then it is one input stretching to just
// short of the sidebar's cut, or of the button at its right end: while the
// sidebar is expanded and a provider offers adding machines, a globe opens
// the "Add a host" dialog (AddHost.qml).
Item {
  id: root

  property var sidebar: null
  property var controller: null
  // The screen it is drawn on, and how far the sidebar's text has faded in.
  property var screen: null
  property real textShown: 1
  property var settings: ({})
  property color foreground: Commons.Color.bar.text
  property color accent: Commons.Color.accent
  property color hoverBackground: Commons.Color.menu.selectedBackground
  property color selectedBackground: Commons.Color.menu.selectedBackground
  property real highlightWidth: width

  readonly property int slot: root.sidebar ? root.sidebar.cell : 0
  readonly property int controlSize: root.sidebar ? root.sidebar.controlSize : 0
  readonly property int badgeRadius: root.sidebar ? root.sidebar.badgeRadius : 0
  readonly property int searchIconSize: root.sidebar ? root.sidebar.searchIconSize : Style.font.icon
  readonly property bool searching: !!root.sidebar && root.sidebar.searching
  readonly property string filterText: root.sidebar ? root.sidebar.filterText : ""
  readonly property bool open: searchMouse.containsMouse || root.searching
  readonly property real boxInset: (root.slot - root.controlSize) / 2
  readonly property string fontFamily: Style.font.family
  readonly property bool canAddHost: !!root.controller && root.controller.hostProviders.length > 0 && root.textShown > 0
  // The search stops short of the button by a gap.
  readonly property real addRoom: root.canAddHost ? root.controlSize + Style.spacing.sm : 0
  readonly property string placeholderText: root.settings && typeof root.settings.placeholder === "string"
    ? root.settings.placeholder : "Search"

  implicitHeight: root.slot

  Rectangle {
    id: searchField
    x: root.boxInset
    y: root.boxInset
    width: Math.max(0, Math.min(parent.width, root.highlightWidth) - root.boxInset * 2 - root.addRoom)
    height: root.controlSize
    radius: root.badgeRadius
    color: root.searching ? root.selectedBackground
      : searchMouse.containsMouse ? root.hoverBackground : "transparent"
  }

  Item {
    width: root.slot
    height: parent.height

    TextMetrics {
      id: ink
      font: iconLabel.font
      text: iconLabel.text
    }

    Text {
      id: iconLabel
      x: Math.round((parent.width - ink.tightBoundingRect.width) / 2 - ink.tightBoundingRect.x)
      y: Math.round((parent.height - ink.tightBoundingRect.height) / 2 - (iconLabel.baselineOffset + ink.tightBoundingRect.y))
      textFormat: Text.PlainText
      // A magnifying glass (nf-md-magnify).
      text: "\u{f0349}"
      color: root.open ? root.accent : root.foreground
      opacity: root.open ? 1 : 0.6
      font.family: root.fontFamily
      font.pixelSize: root.searchIconSize
    }
  }

  // What you type follows the magnifier as in any input, rather than lining up
  // with the spaces' names above.
  Item {
    x: Math.round(root.slot / 2 + root.searchIconSize / 2 + Style.spacing.md)
    width: Math.max(0, searchField.x + searchField.width - x - Style.spacing.rowPaddingX)
    height: parent.height
    clip: true
    opacity: root.open ? 1 : 0
    Behavior on opacity { NumberAnimation { duration: Style.duration(120) } }

    Row {
      anchors.left: parent.left
      anchors.right: parent.right
      anchors.verticalCenter: parent.verticalCenter
      spacing: 0
      clip: true

      Text {
        id: query
        visible: root.filterText !== ""
        width: Math.min(implicitWidth, Math.max(0, parent.width - caret.width))
        textFormat: Text.PlainText
        text: root.filterText
        color: root.foreground
        font.family: root.fontFamily
        font.pixelSize: Style.font.body
        elide: Text.ElideLeft
      }

      Rectangle {
        id: caret
        visible: root.searching
        width: Math.max(1, Style.space(2))
        height: Style.font.body + Style.spacing.xxs
        anchors.verticalCenter: parent.verticalCenter
        color: root.accent

        SequentialAnimation on opacity {
          running: caret.visible
          loops: Animation.Infinite
          alwaysRunToEnd: false
          NumberAnimation { to: 1; duration: 0 }
          PauseAnimation { duration: 530 }
          NumberAnimation { to: 0; duration: 0 }
          PauseAnimation { duration: 530 }
        }
      }
    }

    // The placeholder lies under the caret, as in any input, so it stays put
    // when the search starts rather than stepping aside for it.
    Text {
      z: -1
      visible: root.filterText === ""
      anchors.left: parent.left
      anchors.verticalCenter: parent.verticalCenter
      textFormat: Text.PlainText
      text: root.placeholderText
      color: root.foreground
      opacity: 0.4
      font.family: root.fontFamily
      font.pixelSize: Style.font.body
    }
  }

  MouseArea {
    id: searchMouse
    x: 0
    width: searchField.x + searchField.width
    height: parent.height
    hoverEnabled: true
    cursorShape: Qt.IBeamCursor
    onClicked: if (root.sidebar) root.sidebar.search()
  }

  Rectangle {
    id: addBox
    visible: root.canAddHost
    x: searchField.x + searchField.width + Style.spacing.sm
    y: root.boxInset
    width: root.controlSize
    height: root.controlSize
    radius: root.badgeRadius
    opacity: root.textShown
    color: addMouse.containsMouse ? root.hoverBackground : "transparent"

    Text {
      anchors.centerIn: parent
      textFormat: Text.PlainText
      // A globe with a plus (nf-md-earth_plus).
      text: "\u{f1403}"
      color: addMouse.containsMouse ? root.accent : root.foreground
      opacity: addMouse.containsMouse ? 1 : 0.6
      font.family: root.fontFamily
      font.pixelSize: root.searchIconSize
    }

    MouseArea {
      id: addMouse
      anchors.fill: parent
      hoverEnabled: true
      cursorShape: Qt.PointingHandCursor
      onClicked: root.controller.openAddHost()
    }
  }

  // Its name, above it. A popup of the sidebar's window, as the rail's
  // tooltips are (SidebarList.qml), so the windows don't cover it.
  PopupWindow {
    visible: addMouse.containsMouse && root.canAddHost && !!root.QsWindow.window
    color: "transparent"
    implicitWidth: Math.ceil(addTip.implicitWidth)
    implicitHeight: Math.ceil(addTip.implicitHeight)
    anchor {
      item: addBox
      rect.x: addBox.width
      rect.y: -6
      rect.width: 1
      rect.height: 1
      edges: Edges.Top | Edges.Right
      gravity: Edges.Top | Edges.Left
      adjustment: PopupAdjustment.Slide
    }

    BorderSurface {
      id: addTip
      anchors.fill: parent
      implicitWidth: addTipLabel.implicitWidth + 20
      implicitHeight: addTipLabel.implicitHeight + 14
      color: Commons.Color.tooltip.background
      borderSpec: Border.surfaceSpec("tooltip", "border", Commons.Color.tooltip.border, 1)
      radius: Style.cornerRadius

      Text {
        id: addTipLabel
        anchors.centerIn: parent
        textFormat: Text.PlainText
        text: "Add a host"
        color: Commons.Color.tooltip.text
        font.family: root.fontFamily
        font.pixelSize: Style.font.body
      }
    }
  }
}
