import QtQuick
import qs.Commons
import qs.Commons as Commons

// A space's git branch, under its name in the sidebar, from the `git` key the
// space-git script keeps in its metadata. A dot when it has changes. Nothing
// for a space that isn't in a repo.
Item {
  id: root

  property var space: null
  property color foreground: Commons.Color.bar.text
  property color accent: Commons.Color.accent

  readonly property var git: root.space && root.space.meta ? root.space.meta.git : null
  readonly property string branchName: root.git && root.git.branch ? String(root.git.branch) : ""
  readonly property string spaceLabel: root.space && root.space.label ? String(root.space.label) : ""
  readonly property bool sameAsLabel: root.branchName !== "" && (root.branchName === root.spaceLabel || root.branchName.replace(/\//g, "-") === root.spaceLabel)
  readonly property bool showBranch: root.branchName !== "" && !root.sameAsLabel
  readonly property bool dirty: !!root.git && root.git.dirty === true

  visible: root.showBranch || root.dirty
  implicitWidth: visible ? label.implicitWidth : 0

  Text {
    id: label
    width: root.width
    anchors.verticalCenter: parent.verticalCenter
    textFormat: Text.PlainText
    // A branch (nf-dev-git_branch); omit repeating it when the space is already named after it.
    text: root.showBranch
      ? "\u{e725} " + root.branchName + (root.dirty ? " ●" : "")
      : (root.dirty ? "●" : "")
    color: root.dirty ? root.accent : root.foreground
    opacity: root.dirty ? 0.9 : 0.55
    font.family: Style.font.family
    font.pixelSize: Style.font.bodySmall
    elide: Text.ElideRight
  }
}
