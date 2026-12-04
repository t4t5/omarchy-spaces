import QtQuick
import qs.Commons as Commons

// A dot saying what an agent is doing: waiting for you, in the theme's red;
// done while you were elsewhere, in its green; working, in its yellow (or
// `workingColor` when the theme has none), breathing. Nothing when it's idle.
Rectangle {
  id: root

  // "working", "done", "waiting", or "" when idle.
  property string status: ""
  // The theme's colours for them, from Spaces.statusColors.
  property var colors: null
  property color workingColor: Commons.Color.foreground
  property real size: 6

  visible: root.status !== ""
  implicitWidth: root.size
  implicitHeight: root.size
  width: root.size
  height: root.size
  radius: root.size / 2
  color: {
    var colors = root.colors || {}
    if (root.status === "waiting") return colors.waiting || Commons.Color.urgent
    if (root.status === "done") return colors.done || Commons.Color.accent
    return colors.working || root.workingColor
  }
  opacity: root.status === "working" ? root.breath : 1

  // The breath, from 1 down to 0.25 and back every 1.8s, in 27 steps of a
  // timer rather than an animation. An animation repaints the bar on every
  // frame for as long as an agent works, which costs several times the CPU
  // and slows other windows on weaker graphics; 15 steps a second still
  // looks smooth on a dot this small.
  property real breath: 1
  property int step: 0
  readonly property int steps: 27
  Timer {
    interval: 1800 / root.steps
    repeat: true
    running: root.visible && root.status === "working"
    onRunningChanged: if (!running) { root.step = 0; root.breath = 1 }
    onTriggered: {
      root.step = (root.step + 1) % root.steps
      root.breath = 0.625 + 0.375 * Math.cos(root.step / root.steps * 2 * Math.PI)
    }
  }
}
