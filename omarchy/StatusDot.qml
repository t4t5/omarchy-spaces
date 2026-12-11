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

  // The breath, from 1 down to 0.25 and back every 1.8s, in 18 steps of a
  // timer rather than an animation. Every change repaints the whole bar:
  // animated on every frame, the breath cost about 15% of a core for as long
  // as an agent worked; 10 steps a second costs a fraction of that.
  //
  // The step comes from the clock, not from when the dot started, so every
  // dot breathes in step, and one remade with its row (the sidebar's are, on
  // each state line) carries on rather than starting again from the top. A
  // new dot takes its step from the clock as it's made, too: the timer's
  // first tick lands a frame after the dot is drawn, so starting at 1 would
  // flash it at full strength each time its row is remade.
  property real breath: root.breathNow()
  readonly property int period: 1800
  readonly property int steps: 18

  function breathNow() {
    var step = Math.round(Date.now() / (root.period / root.steps)) % root.steps
    return 0.625 + 0.375 * Math.cos(step / root.steps * 2 * Math.PI)
  }

  Timer {
    id: stepper
    interval: root.period / root.steps
    repeat: true
    triggeredOnStart: true
    running: root.visible && root.status === "working"
    onRunningChanged: if (!running) root.breath = 1
    onTriggered: root.breath = root.breathNow()
  }
}
