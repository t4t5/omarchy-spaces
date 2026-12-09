pragma ComponentBehavior: Bound

import QtQuick
import qs.Commons
import qs.Commons as Commons

// The sidebar's header (`"header"` in `sidebar.widgets`): its title, then the
// toggle. On the rail the toggle takes the icon column; as the sidebar
// expands it rides the cut to the right, where a row's highlight ends, and
// the title shows in the room it leaves, starting in line with the badges.
// It hides, taking no room, while the header is on the bar (TabsWidget.qml).
Item {
  id: root

  property var sidebar: null
  property var screen: null
  property var settings: ({})
  property color foreground: Commons.Color.bar.text
  property color accent: Commons.Color.accent
  property color hoverBackground: Commons.Color.menu.selectedBackground
  property real highlightWidth: width
  property real textShown: 1

  readonly property int slot: root.sidebar ? root.sidebar.cell : 0
  readonly property int badgeSize: root.sidebar ? root.sidebar.badgeSize : 0
  readonly property int controlSize: root.sidebar ? root.sidebar.controlSize : 0
  readonly property int badgeRadius: root.sidebar ? root.sidebar.badgeRadius : 0
  readonly property string fontFamily: Style.font.family
  readonly property string titleText: root.settings && typeof root.settings.title === "string" ? root.settings.title : "Spaces"

  visible: !!root.sidebar && !root.sidebar.headerOnBar
  implicitHeight: root.slot

  Item {
    readonly property real start: (root.slot - root.badgeSize) / 2
    x: start
    width: Math.max(0, toggle.x - start)
    height: parent.height
    clip: true

    // As wide as the room it has once expanded, so while the sidebar slides it
    // is uncovered rather than cut short.
    Text {
      width: Math.max(0, root.width - root.slot - parent.x)
      height: parent.height
      verticalAlignment: Text.AlignVCenter
      textFormat: Text.PlainText
      text: root.titleText
      color: root.foreground
      opacity: 0.5 * root.textShown
      font.family: root.fontFamily
      font.pixelSize: Style.font.subtitle
      elide: Text.ElideRight
    }
  }

  Item {
    id: toggle
    x: root.highlightWidth - root.slot
    width: root.slot
    height: parent.height

    Rectangle {
      x: (root.slot - width) / 2
      y: (root.slot - height) / 2
      width: root.controlSize
      height: root.controlSize
      radius: root.badgeRadius
      color: toggleMouse.containsMouse ? root.hoverBackground : "transparent"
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
        // The sidebar, docked on the left (nf-cod-layout_sidebar_left).
        text: "\u{ebf3}"
        color: toggleMouse.containsMouse ? root.accent : root.foreground
        opacity: toggleMouse.containsMouse ? 1 : 0.6
        font.family: root.fontFamily
        font.pixelSize: Style.font.icon
      }
    }

    MouseArea {
      id: toggleMouse
      anchors.fill: parent
      hoverEnabled: true
      cursorShape: Qt.PointingHandCursor
      onClicked: if (root.sidebar) root.sidebar.toggleSidebar(root.screen)
    }
  }
}
