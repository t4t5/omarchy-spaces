pragma ComponentBehavior: Bound

import QtQuick
import Quickshell
import Quickshell.Wayland
import qs.Commons
import qs.Commons as Commons

// A window dragged over the sidebar shows as its app's icon under the
// pointer, shrinking in from the window's size as the window fades
// (hypr/omarchy-spaces.lua), so it reads as the window turning into the icon
// you drop on a space. It takes no input: Hyprland is still dragging.
PanelWindow {
  id: root

  property var controller: null

  readonly property string screenName: controller ? controller.dragScreen : ""
  readonly property string appClass: controller ? controller.dragClass : ""
  readonly property int size: Style.space(44)

  function screenNamed(name) {
    for (var i = 0; i < Quickshell.screens.length; i++)
      if (Quickshell.screens[i].name === name) return Quickshell.screens[i]
    return null
  }

  // The app's icon: the theme's, by its class or the last part of it
  // (org.gnome.Nautilus), or its desktop entry's. "" for none, which shows
  // its first letter instead.
  function iconFor(name) {
    if (!name) return ""
    var appsRevision = DesktopEntries.applications.values.length
    var tries = [name, name.toLowerCase(), name.split(".").pop(), name.split(".").pop().toLowerCase()]
    for (var i = 0; i < tries.length; i++) {
      var found = Quickshell.iconPath(tries[i], true)
      if (found) return found
    }
    var entry = DesktopEntries.heuristicLookup(name)
    if (entry && entry.icon) {
      if (entry.icon.charAt(0) === "/") return "file://" + entry.icon
      return Quickshell.iconPath(entry.icon, true) || ""
    }
    return ""
  }

  readonly property string iconSource: iconFor(appClass)

  visible: screenName !== "" && !!screen
  screen: screenNamed(screenName)
  anchors { top: true; bottom: true; left: true; right: true }
  exclusionMode: ExclusionMode.Ignore
  color: "transparent"
  mask: Region {}
  WlrLayershell.namespace: "omarchy-spaces-drag"
  WlrLayershell.layer: WlrLayer.Overlay
  WlrLayershell.keyboardFocus: WlrKeyboardFocus.None

  Item {
    id: token
    width: root.size
    height: root.size
    x: (root.controller ? root.controller.dragX : 0) - width / 2
    y: (root.controller ? root.controller.dragY : 0) - height / 2
    // Large and clear as it appears, then down to icon size.
    scale: root.visible ? 1 : 3
    opacity: root.visible ? 1 : 0
    Behavior on scale { NumberAnimation { duration: Style.duration(180); easing.type: Easing.OutCubic } }
    Behavior on opacity { NumberAnimation { duration: Style.duration(120) } }

    Rectangle {
      anchors.fill: parent
      radius: Math.round(width / 4)
      color: Commons.Color.popups.background
      border.width: 1
      border.color: Commons.Color.accent
    }

    Image {
      anchors.centerIn: parent
      width: Math.round(root.size * 0.7)
      height: width
      sourceSize: Qt.size(width * 2, height * 2)
      source: root.iconSource
      visible: root.iconSource !== ""
      smooth: true
    }

    Text {
      anchors.centerIn: parent
      visible: root.iconSource === ""
      text: root.appClass ? root.appClass.split(".").pop().charAt(0).toUpperCase() : "?"
      color: Commons.Color.popups.text
      font.family: Style.font.family
      font.pixelSize: Math.round(root.size * 0.45)
      font.bold: true
    }
  }
}
