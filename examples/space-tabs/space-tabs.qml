import QtQuick
import qs.Commons
import qs.Commons as Commons

// How many tabs a space has, under its name in the sidebar, when it has more
// than one. Nothing for a space with one tab or none.
Item {
  id: root

  property var space: null
  property color foreground: Commons.Color.bar.text

  readonly property int tabs: root.space && typeof root.space.tabs === "number" ? Math.floor(root.space.tabs) : 0

  visible: root.tabs > 1
  implicitWidth: visible ? label.implicitWidth : 0

  Text {
    id: label
    width: root.width
    anchors.verticalCenter: parent.verticalCenter
    textFormat: Text.PlainText
    text: root.tabs + " tabs"
    color: root.foreground
    opacity: 0.55
    font.family: Style.font.family
    font.pixelSize: Style.font.bodySmall
    elide: Text.ElideRight
  }
}
