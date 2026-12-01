pragma ComponentBehavior: Bound

import QtQuick
import qs.Commons

// The built-in sidebar search block (`"search"` in `sidebar.widgets`). Click
// it, or press the key for it, to search the spaces list. Its magnifier alone
// until you point at it or search; then it is one input stretching to just
// short of the sidebar's cut.
Item {
  id: root

  property var sidebar: null
  property var settings: ({})
  property color foreground: Color.bar.text
  property color accent: Color.accent
  property color hoverBackground: Color.menu.selectedBackground
  property color selectedBackground: Color.menu.selectedBackground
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
  readonly property string placeholderText: root.settings && typeof root.settings.placeholder === "string"
    ? root.settings.placeholder : "Search"

  implicitHeight: root.slot

  Rectangle {
    id: searchField
    x: root.boxInset
    y: root.boxInset
    width: Math.max(0, Math.min(parent.width, root.highlightWidth) - root.boxInset * 2)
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
    anchors.fill: parent
    hoverEnabled: true
    cursorShape: Qt.IBeamCursor
    onClicked: if (root.sidebar) root.sidebar.search()
  }
}
