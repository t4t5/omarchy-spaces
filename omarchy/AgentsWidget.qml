pragma ComponentBehavior: Bound

import QtQuick
import Quickshell
import qs.Commons
import qs.Commons as Commons
import qs.Ui
import "Spaces.mjs" as Spaces

// Built-in sticky Agents sidebar block (`"agents"` in `sidebar.widgets`),
// built exclusively on the public sidebar widget API (`spaces`, `sidebar`,
// `settings`, theme colours, and `maxHeight`).
//
// Shows active agents across all spaces (waiting, done, working). Hides itself
// when none are active (unless `showEmpty: true`). Collapsed on the rail, it
// renders a single icon cell with the most urgent status dot and a summary
// tooltip; expanded, it renders a scrollable priority-sorted list with click-
// to-focus via `spaces.goToWindow`.
Item {
  id: root

  // Public sidebar widget contract (all injected by SidebarHost).
  property var spaces: null
  property var sidebar: null
  property var settings: ({})
  property color foreground: Commons.Color.bar.text
  property color accent: Commons.Color.accent
  property color hoverBackground: Commons.Color.menu.selectedBackground
  property color selectedBackground: Commons.Color.menu.selectedBackground
  property var statusColors: null
  property var palette: Spaces.DEFAULT_PALETTE
  property real maxHeight: 0

  // Sizing hint read by SidebarHost (overridable via `maxHeight` in settings).
  readonly property real sidebarMaxHeight: 0.4

  readonly property string sortMode: root.settings && root.settings.sort === "space" ? "space" : "priority"
  readonly property bool showHeader: !(root.settings && root.settings.showHeader === false)
  readonly property bool showEmpty: !!(root.settings && root.settings.showEmpty === true)
  readonly property bool showDivider: !(root.settings && root.settings.divider === false)
  readonly property string titleText: root.settings && typeof root.settings.title === "string" ? root.settings.title : "Agents"
  readonly property string railGlyph: root.settings && typeof root.settings.icon === "string" && root.settings.icon
    ? root.settings.icon : "\u{f06a9}"

  readonly property var rawAgents: root.spaces && Array.isArray(root.spaces.agents) ? root.spaces.agents : []
  readonly property var agents: Spaces.sortAgents(root.rawAgents, root.sortMode)
  readonly property bool hasAgents: root.agents.length > 0
  readonly property string urgent: Spaces.urgentStatus(root.agents)

  readonly property int slot: root.sidebar ? root.sidebar.slot : Style.space(32)
  readonly property int badgeSize: root.sidebar ? root.sidebar.badgeSize : Style.space(22)
  readonly property int badgeRadius: root.sidebar ? root.sidebar.badgeRadius : Style.cornerRadius
  readonly property int controlSize: root.sidebar ? root.sidebar.controlSize : Style.space(28)
  readonly property real highlightWidth: root.sidebar ? root.sidebar.highlightWidth : root.width
  readonly property int textX: root.sidebar ? root.sidebar.textX : root.slot
  readonly property real expansion: root.sidebar ? root.sidebar.expansion : 1
  readonly property real textShown: root.sidebar ? root.sidebar.textShown : 1
  readonly property bool expanded: !!root.sidebar && root.sidebar.opened
  readonly property string fontFamily: Style.font.family

  // Tick every 30s while expanded with active agents so durations stay fresh.
  property double nowMs: Date.now()
  Timer {
    running: root.visible && root.expanded && root.hasAgents
    interval: 30000
    repeat: true
    onTriggered: root.nowMs = Date.now()
  }
  onAgentsChanged: root.nowMs = Date.now()

  FontMetrics {
    id: titleMetrics
    font.family: root.fontFamily
    font.pixelSize: Style.font.bodySmall
  }

  FontMetrics {
    id: subMetrics
    font.family: root.fontFamily
    font.pixelSize: Math.max(10, Style.font.bodySmall - 1)
  }

  readonly property int dividerHeight: root.showDivider ? Style.spacing.sm : 0
  readonly property int headerHeight: root.showHeader ? Math.ceil(titleMetrics.height) + Style.spacing.xs : 0
  readonly property int rowHeight: Math.max(root.slot, Math.ceil(titleMetrics.height) + Math.ceil(subMetrics.height) + Style.spacing.xxs * 3)
  readonly property int rowSpacing: Style.spacing.xxs
  readonly property int emptyHeight: Math.ceil(titleMetrics.height) + Style.spacing.sm
  readonly property int listContentHeight: root.hasAgents
    ? root.agents.length * root.rowHeight + Math.max(0, root.agents.length - 1) * root.rowSpacing
    : root.emptyHeight
  readonly property int expandedTargetHeight: root.dividerHeight + root.headerHeight
    + (root.showHeader ? Style.spacing.xs : 0) + root.listContentHeight

  visible: root.hasAgents || root.showEmpty
  implicitHeight: !root.visible ? 0 : (root.expanded ? root.expandedTargetHeight : root.slot)

  // Rail summary tooltip when collapsed.
  readonly property string railTipText: {
    if (!root.hasAgents) return root.titleText + ": none active"
    if (root.agents.length === 1) {
      var only = root.agents[0]
      return Spaces.agentTitle(only) + " · " + only.spaceLabel
    }
    var waiting = 0, done = 0, working = 0
    for (var i = 0; i < root.agents.length; i++) {
      var s = root.agents[i].status
      if (s === "waiting") waiting++
      else if (s === "done") done++
      else if (s === "working") working++
    }
    var parts = []
    if (waiting > 0) parts.push(waiting + " waiting")
    if (done > 0) parts.push(done + " done")
    if (working > 0) parts.push(working + " working")
    return root.agents.length + " agents (" + parts.join(", ") + ")"
  }

  property bool tipUp: false
  readonly property bool tipShown: root.tipUp && (!root.sidebar || root.sidebar.tooltips) && root.expansion < 0.05

  Timer {
    id: tipDelay
    interval: 400
    onTriggered: root.tipUp = railMouse.containsMouse
  }

  PopupWindow {
    visible: root.tipShown && !!root.QsWindow.window
    color: "transparent"
    implicitWidth: Math.ceil(tipBox.implicitWidth)
    implicitHeight: Math.ceil(tipBox.implicitHeight)
    anchor {
      window: root.QsWindow.window
      rect.x: (root.sidebar ? root.sidebar.railWidth : root.slot) + 6
      rect.y: Math.max(0, Math.round(railView.mapToItem(null, 0, railView.height / 2).y - tipBox.implicitHeight / 2))
      rect.width: 1
      rect.height: 1
      edges: Edges.Top | Edges.Left
      gravity: Edges.Bottom | Edges.Right
      adjustment: PopupAdjustment.Slide
    }

    BorderSurface {
      id: tipBox
      anchors.fill: parent
      implicitWidth: tipLabel.implicitWidth + 20
      implicitHeight: tipLabel.implicitHeight + 14
      color: Commons.Color.tooltip.background
      borderSpec: Border.surfaceSpec("tooltip", "border", Commons.Color.tooltip.border, 1)
      radius: Style.cornerRadius

      Text {
        id: tipLabel
        textFormat: Text.PlainText
        anchors.centerIn: parent
        text: root.railTipText
        color: Commons.Color.tooltip.text
        font.family: root.fontFamily
        font.pixelSize: Style.font.body
      }
    }
  }

  // Collapsed rail view: one icon cell aligned with the rail column, showing
  // the most urgent agent's status dot. Clicking jumps directly when there's
  // one agent, or expands the sidebar to show the full list.
  Item {
    id: railView
    anchors.left: parent.left
    anchors.right: parent.right
    height: root.slot
    visible: root.expansion < 0.25
    opacity: Math.max(0, 1 - root.expansion * 4)

    Rectangle {
      id: railBox
      x: (root.slot - width) / 2
      y: (root.slot - height) / 2
      width: root.controlSize
      height: root.controlSize
      radius: root.badgeRadius
      color: railMouse.containsMouse ? root.hoverBackground
        : Qt.rgba(root.foreground.r, root.foreground.g, root.foreground.b, 0.08)
    }

    Item {
      width: root.slot
      height: parent.height

      TextMetrics {
        id: railInk
        font: railIcon.font
        text: railIcon.text
      }

      Text {
        id: railIcon
        x: Math.round((parent.width - railInk.tightBoundingRect.width) / 2 - railInk.tightBoundingRect.x)
        y: Math.round((parent.height - railInk.tightBoundingRect.height) / 2 - (railIcon.baselineOffset + railInk.tightBoundingRect.y))
        textFormat: Text.PlainText
        text: root.railGlyph
        color: railMouse.containsMouse ? root.accent : root.foreground
        opacity: railMouse.containsMouse ? 1 : 0.78
        font.family: root.fontFamily
        font.pixelSize: Style.font.icon
      }
    }

    StatusDot {
      status: root.urgent
      colors: root.statusColors
      workingColor: root.foreground
      size: Math.max(6, Math.round(root.badgeSize * 0.3))
      x: railBox.x + railBox.width - width * 0.7
      y: railBox.y - height * 0.3
    }

    MouseArea {
      id: railMouse
      anchors.fill: parent
      hoverEnabled: true
      cursorShape: Qt.PointingHandCursor
      onContainsMouseChanged: {
        if (containsMouse) tipDelay.restart()
        else {
          tipDelay.stop()
          root.tipUp = false
        }
      }
      onClicked: {
        tipDelay.stop()
        root.tipUp = false
        if (!root.spaces) return
        if (root.agents.length === 1) root.spaces.goToWindow(root.agents[0].address)
        else root.spaces.toggleSidebar()
      }
    }
  }

  // Expanded view: subtle divider, section header with active count, and a
  // scrollable list of active agents that jump straight to their window.
  Item {
    id: expandedView
    anchors.fill: parent
    visible: root.expansion > 0.05
    opacity: root.textShown

    Rectangle {
      id: divider
      visible: root.showDivider
      x: (root.slot - root.badgeSize) / 2
      y: Math.floor(root.dividerHeight / 2)
      width: Math.max(0, Math.min(parent.width, root.highlightWidth) - x * 2)
      height: 1
      color: Qt.rgba(root.foreground.r, root.foreground.g, root.foreground.b, 0.12)
    }

    Item {
      id: header
      visible: root.showHeader
      y: root.dividerHeight
      width: Math.min(parent.width, root.highlightWidth)
      height: root.headerHeight

      Text {
        x: (root.slot - root.badgeSize) / 2
        anchors.verticalCenter: parent.verticalCenter
        textFormat: Text.PlainText
        text: root.titleText
        color: root.foreground
        opacity: 0.55
        font.family: root.fontFamily
        font.pixelSize: Style.font.bodySmall
        font.weight: Font.Medium
      }

      Rectangle {
        visible: root.hasAgents
        anchors.right: parent.right
        anchors.rightMargin: Style.spacing.xs
        anchors.verticalCenter: parent.verticalCenter
        width: Math.max(countText.implicitWidth + Style.spacing.sm * 1.5, countText.implicitHeight + 2)
        height: countText.implicitHeight + 2
        radius: height / 2
        color: Qt.rgba(root.foreground.r, root.foreground.g, root.foreground.b, 0.1)

        Text {
          id: countText
          anchors.centerIn: parent
          textFormat: Text.PlainText
          text: String(root.agents.length)
          color: root.foreground
          opacity: 0.75
          font.family: root.fontFamily
          font.pixelSize: Math.max(10, Style.font.bodySmall - 1)
          font.weight: Font.Medium
        }
      }
    }

    Item {
      y: root.dividerHeight + root.headerHeight + (root.showHeader ? Style.spacing.xs : 0)
      width: parent.width
      height: Math.max(0, parent.height - y)

      ListView {
        id: agentList
        anchors.fill: parent
        visible: root.hasAgents
        model: root.agents
        clip: true
        spacing: root.rowSpacing
        boundsBehavior: Flickable.StopAtBounds

        delegate: Item {
          id: agentRow
          required property var modelData
          required property int index
          readonly property string displayTitle: Spaces.agentTitle(modelData)
          readonly property string durationText: modelData.statusChangedAt > 0
            ? Spaces.formatDuration(Math.max(0, root.nowMs - modelData.statusChangedAt)) : ""
          readonly property string subtitleText: {
            var parts = []
            if (modelData.spaceLabel) parts.push(modelData.spaceLabel)
            if (modelData.program && modelData.program.toLowerCase() !== agentRow.displayTitle.toLowerCase())
              parts.push(modelData.program)
            return parts.join(" · ")
          }

          width: ListView.view.width
          height: root.rowHeight

          Rectangle {
            width: Math.min(parent.width, root.highlightWidth)
            height: parent.height
            radius: Style.cornerRadius
            color: modelData.focused ? root.selectedBackground
              : rowMouse.containsMouse ? root.hoverBackground : "transparent"
          }

          // Status dot centred in the rail icon column so rows align cleanly
          // with the spaces list above.
          Item {
            width: root.slot
            height: parent.height

            StatusDot {
              anchors.centerIn: parent
              status: agentRow.modelData.status
              colors: root.statusColors
              workingColor: root.foreground
              size: 8
            }
          }

          Item {
            x: root.textX
            width: Math.max(0, Math.min(parent.width, root.highlightWidth) - x - Style.spacing.rowPaddingX)
            height: parent.height

            Column {
              anchors.verticalCenter: parent.verticalCenter
              width: parent.width
              spacing: 1

              Item {
                width: parent.width
                height: Math.ceil(titleMetrics.height)

                Text {
                  anchors.left: parent.left
                  anchors.right: durationLabel.visible ? durationLabel.left : parent.right
                  anchors.rightMargin: durationLabel.visible ? Style.spacing.xs : 0
                  anchors.verticalCenter: parent.verticalCenter
                  textFormat: Text.PlainText
                  text: agentRow.displayTitle
                  color: root.foreground
                  font.family: root.fontFamily
                  font.pixelSize: Style.font.bodySmall
                  font.bold: agentRow.modelData.focused
                  elide: Text.ElideRight
                }

                Text {
                  id: durationLabel
                  visible: agentRow.durationText !== ""
                  anchors.right: parent.right
                  anchors.verticalCenter: parent.verticalCenter
                  textFormat: Text.PlainText
                  text: agentRow.durationText
                  color: root.foreground
                  opacity: 0.45
                  font.family: root.fontFamily
                  font.pixelSize: Math.max(10, Style.font.bodySmall - 1)
                }
              }

              Row {
                width: parent.width
                spacing: Style.spacing.xs

                Rectangle {
                  visible: agentRow.modelData.spaceColor !== ""
                  anchors.verticalCenter: parent.verticalCenter
                  width: 5
                  height: 5
                  radius: 2.5
                  color: agentRow.modelData.spaceColor || root.foreground
                  opacity: 0.85
                }

                Text {
                  width: Math.max(0, parent.width - (agentRow.modelData.spaceColor !== "" ? 5 + parent.spacing : 0))
                  textFormat: Text.PlainText
                  text: agentRow.subtitleText
                  color: root.foreground
                  opacity: 0.52
                  font.family: root.fontFamily
                  font.pixelSize: Math.max(10, Style.font.bodySmall - 1)
                  elide: Text.ElideRight
                }
              }
            }
          }

          MouseArea {
            id: rowMouse
            anchors.fill: parent
            hoverEnabled: true
            cursorShape: Qt.PointingHandCursor
            onClicked: {
              if (root.spaces && agentRow.modelData.address)
                root.spaces.goToWindow(agentRow.modelData.address)
            }
          }
        }
      }

      Text {
        visible: !root.hasAgents && root.showEmpty
        x: (root.slot - root.badgeSize) / 2
        anchors.verticalCenter: parent.verticalCenter
        textFormat: Text.PlainText
        text: "No active agents"
        color: root.foreground
        opacity: 0.4
        font.family: root.fontFamily
        font.pixelSize: Style.font.bodySmall
      }
    }
  }
}
