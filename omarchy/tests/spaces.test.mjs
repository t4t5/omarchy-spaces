import { test } from "node:test"
import assert from "node:assert/strict"
import { execFileSync } from "node:child_process"
import { existsSync, mkdtempSync, readdirSync, readFileSync, rmSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"

import { cursorIndex, EMPTY, fileUrl, filterIcons, gridMove, isGlyph, isImageIcon, isVersionError, matchesWhen, needsUpdate, parseEmojis, parseGlyphs, parseManifestVersion, groupId, groupName, groupProvider, isLocalGroup, canRenameGroup, groupExists, groupDefaultLabel, groupLabel, spaceProvider, spaceHost, isLocalSpace, canSendBetween, sendTargets, newGroupId, uniqueNewGroupId, validateNewGroup, validateRenameGroup, parseGroupNames, formatGroupNames, groupNamesWriteCommand, existingGroups, groupChoices, canMoveSpaceToGroup, groupMoveCommand, canCreateInGroup, groupCreatePlan, createdSpaceId, badgeColor, parseBarEntry, pluginSettings, sidebarSlot, isBuiltinSidebarBlock, sidebarBlockHeights, widgetWidths, sumWidths, tabsSlot, expandPath, customModuleUrl, headerOnBar, numeralFor, publicSpace, publicSpaceRow, publicTab, publicTerminal, closeTabWarning, fairCap, tabLayout, scrollIntoView, barLook, DEFAULT_PALETTE, monogram, themePalette, ease, filterRows, gapLeft, findTab, focusedMonitor, initialIndex, monitorNamed, nameInput, ordered, orderSettled, parseState, recessAlpha, renameCommand, rowActions, groupActions, groupMenuActions, score, stepAction, statusColors, tabActions, windowMotion, startsDrag, dropIndex, dragShift, moveRow, tabDragOffset, tabDropIndex, reorderTabs, sameTabs, tabCells, tabGaps, tabShifts, spaceGroup, hasGroups, sidebarItems, sidebarSpaces, itemKeys, syncModel, itemIndexOfSpace, groupDragBounds, groupDropTarget, snapDrop, moveSpace, dropIndexInBounds, parseCollapsedGroups, formatCollapsedGroups, hostProviders, parseDiscoveredHosts, addedName, addFailure, suggestedCommand, parseDragCommand, parseCursorPos, screenAtPoint } from "../Spaces.mjs"

// A line of `space watch`, with a tab on each of two monitors.
const line = (spaces, more) => JSON.stringify({ version: 2, space: "0.1.0", focused: "eDP-1", monitors: [
  { name: "eDP-1", space: "s1", tab: "s1:2", refresh: 120, tiled: true, tabs: [
    { id: "s1:1", slot: 1, label: "server", named: true, status: "waiting", windows: 2, active: false },
    { id: "s1:2", slot: 2, label: "claude", named: false, status: null, windows: 1, apps: [{ class: "kitty", program: "nvim" }, 7, { class: "firefox" }], active: true },
  ] },
  { name: "DP-1", space: "s1", tab: "s1:11", refresh: 60, tiled: false, tabs: [
    { id: "s1:11", slot: 1, label: "", named: false, status: null, windows: 0, active: true },
  ] },
], spaces, ...more })
const rowsOf = (spaces) => parseState(line(spaces)).spaces

const json = JSON.stringify([
  { id: "home", label: "home", named: false, active: false, windows: 4, left_at: 1000 },
  { id: "s1", label: "ren", named: false, active: true, windows: 3, left_at: 3000 },
  { id: "s2", label: "renspace", named: false, active: false, windows: 0, left_at: 2000 },
  { id: "s3", label: "Tax 2026", named: true, active: false, windows: null, left_at: 0 },
])

test("parses a line of space watch", () => {
  const state = parseState(line(JSON.parse(json)))
  assert.equal(state.space, "0.1.0")
  assert.equal(state.focused, "eDP-1")
  assert.deepEqual(state.monitors[0].tabs[1], { id: "s1:2", slot: 2, label: "claude", named: false, status: "", windows: 1, apps: [{ class: "kitty", program: "nvim" }, { class: "firefox", program: "" }], active: true })
  assert.deepEqual(state.monitors.map((m) => [m.name, m.space, m.tab, m.refresh, m.tiled]), [["eDP-1", "s1", "s1:2", 120, true], ["DP-1", "s1", "s1:11", 60, false]])
  const rows = state.spaces
  assert.equal(rows.length, 4)
  assert.deepEqual(rows[0], { id: "home", label: "home", named: false, icon: "", folder: "", meta: {}, parent: "", active: false, windows: 4, leftAt: 1000, status: "", terminals: [] })
  assert.equal(rows[3].windows, -1, "no count without Hyprland")
  assert.equal(rows[3].named, true)
  assert.deepEqual(rowsOf([{ label: "x" }]), [], "rows without an id are dropped")
  assert.equal(rowsOf([{ id: "s9" }])[0].label, "s9", "no label: the id")
  assert.deepEqual(rowsOf([{ id: "s1", status: "waiting" }, { id: "s2", status: "asleep" }]).map((r) => r.status), ["waiting", ""], "an unknown status is idle")
})

test("says when space watch isn't one it can read", () => {
  assert.throws(() => parseState("space: error"), (e) => /unexpected/.test(e.message) && !isVersionError(e))
  assert.throws(() => parseState("{}"), (e) => /unexpected/.test(e.message) && !isVersionError(e))
  assert.throws(() => parseState("null"), (e) => /unexpected/.test(e.message) && !isVersionError(e))
  assert.throws(() => parseState(json), (e) => /older than the plugin/.test(e.message) && isVersionError(e))
  assert.throws(() => parseState(line([], { version: 1 })), (e) => /different versions/.test(e.message) && isVersionError(e))
})

test("tells when the plugin and space are on different versions", () => {
  assert.equal(parseManifestVersion('{"version":"0.2.0"}'), "0.2.0")
  assert.equal(parseManifestVersion("nope"), "")
  assert.equal(needsUpdate("0.2.0", "0.1.0"), true)
  assert.equal(needsUpdate("0.2.0", "0.2.0"), false)
  assert.equal(needsUpdate("0.2.0", ""), false)
  assert.equal(needsUpdate("", "0.1.0"), false)
})

test("finds monitors and their tabs", () => {
  const state = parseState(line([]))
  assert.equal(focusedMonitor(state).name, "eDP-1")
  assert.equal(monitorNamed(state, "DP-1").tab, "s1:11")
  assert.deepEqual(monitorNamed(state, "HDMI-1").tabs, [], "unknown yet: no tabs")
  assert.equal(focusedMonitor(EMPTY).space, "")
  assert.equal(findTab(state, "s1:1").tab.label, "server")
  assert.equal(findTab(state, "s1:11").monitor.name, "DP-1", "on whichever monitor it is")
  assert.equal(findTab(state, "s2:1"), null)
})

test("the cursor stays on the space it was moved to, else where it starts", () => {
  const rows = rowsOf(JSON.parse(json))
  assert.equal(cursorIndex(rows, "", ""), 2, "the one left last")
  assert.equal(cursorIndex(rows, "", "s3"), 3)
  assert.equal(cursorIndex(rows.slice().reverse(), "", "s3"), 0, "wherever it goes")
  assert.equal(cursorIndex(rows, "", "gone"), 2)
  assert.equal(cursorIndex(rows, "ren", ""), 0, "searching, on the best")
  assert.equal(cursorIndex([], "", "s1"), 0)
})

test("shows spaces where they were dropped until space watch agrees or can't", () => {
  const rows = rowsOf([{ id: "home" }, { id: "s1" }, { id: "s2" }])
  const ids = (list) => list.map((row) => row.id)
  const order = ["home", "s2", "s1"]
  assert.deepEqual(ids(ordered(rows, order)), order)
  assert.deepEqual(ids(ordered(rows, null)), ["home", "s1", "s2"])
  assert.equal(orderSettled(rows, order), false)
  // What else changed meanwhile shows, as only the order is laid over.
  const busy = rowsOf([{ id: "home" }, { id: "s1", active: true }, { id: "s2" }])
  assert.equal(ordered(busy, order)[2].active, true)
  assert.equal(orderSettled(rowsOf([{ id: "home" }, { id: "s2" }, { id: "s1" }]), order), true)
  // A space came or went: the order is of other spaces.
  const more = rowsOf([{ id: "home" }, { id: "s1" }, { id: "s2" }, { id: "s3" }])
  assert.deepEqual(ids(ordered(more, order)), ["home", "s1", "s2", "s3"])
  assert.equal(orderSettled(more, order), true)
  assert.equal(orderSettled(rowsOf([{ id: "home" }, { id: "s1" }, { id: "s9" }]), order), true)
})

test("scores prefix over word start over substring over letters in order", () => {
  assert.ok(score("ren", "ren") > score("ren", "renspace"))
  assert.ok(score("ren", "renspace") > score("tax", "my-taxes"))
  assert.ok(score("tax", "my-tax") > score("tax", "mytax"))
  assert.ok(score("tax", "mytax") > score("tx", "tax-2026"))
  assert.equal(score("rsp", "renspace") > 0, true)
  assert.equal(score("zz", "renspace"), -1)
  assert.equal(score("REN", "ren") > 0, true, "case-insensitive")
})

test("filters and ranks, keeping the list order with no query", () => {
  const rows = rowsOf(JSON.parse(json))
  const names = (query) => filterRows(rows, query).map((row) => row.label)
  assert.deepEqual(names(""), ["home", "ren", "renspace", "Tax 2026"])
  assert.deepEqual(names("  "), ["home", "ren", "renspace", "Tax 2026"])
  assert.deepEqual(names("ren"), ["ren", "renspace"])
  assert.deepEqual(names("spc"), ["renspace"])
  assert.deepEqual(names("2026"), ["Tax 2026"])
  assert.deepEqual(names("tax"), ["Tax 2026"], "ignoring case")
  assert.deepEqual(names("qq"), [])
})

test("starts on the space left most recently", () => {
  const rows = rowsOf(JSON.parse(json))
  assert.equal(rows[initialIndex(rows)].label, "renspace", "ren is active, so not it")
  const fresh = rows.map((row) => ({ ...row, leftAt: 0 }))
  assert.equal(fresh[initialIndex(fresh)].label, "ren", "nothing left yet: the active one")
  assert.equal(initialIndex([]), 0)
})

test("reads the statuses' colours from the theme", () => {
  assert.deepEqual(statusColors('red = "#F7768E"\ngreen = "#9ece6a"\nyellow = "#e0af68"\n'), { waiting: "#f7768e", done: "#9ece6a", working: "#e0af68" })
  assert.deepEqual(statusColors(""), { waiting: "", done: "", working: "" })
})

test("reads Hyprland's window motion", () => {
  const curves = [{ name: "easeOutQuint", X0: 0.23, Y0: 1, X1: 0.32, Y1: 1 }]
  const animations = (overrides) => JSON.stringify([
    [
      { name: "global", overridden: true, bezier: "default", enabled: true, speed: 10 },
      { name: "windows", overridden: true, bezier: "easeOutQuint", enabled: true, speed: 3.79 },
      { name: "windowsMove", overridden: false, bezier: "", enabled: true, speed: 0 },
      ...overrides,
    ],
    curves,
  ])
  assert.deepEqual(windowMotion(animations([])), { duration: 379, bezier: [0.23, 1, 0.32, 1] })

  const moveOverride = animations([{ name: "windowsMove", overridden: true, bezier: "default", enabled: true, speed: 2 }])
  // A later entry wins in the Map, as Hyprland lists each leaf once.
  assert.deepEqual(windowMotion(moveOverride), { duration: 200, bezier: [0, 0.75, 0.15, 1] })

  const off = JSON.stringify([[{ name: "global", overridden: true, bezier: "default", enabled: false, speed: 10 }], []])
  assert.equal(windowMotion(off).duration, 0)
  assert.equal(windowMotion("hyprctl: error"), null)
})

test("reads the left of Hyprland's outer gaps", () => {
  assert.equal(gapLeft('{"option": "general:gaps_out", "css": "10 20 30 40", "set": true}'), 40)
  assert.equal(gapLeft('{"option": "general:gaps_out", "css": "0 0 0 0", "set": true}'), 0)
  assert.equal(gapLeft('{"option": "general:gaps_out", "custom": "5 6 7 8"}'), 8)
  assert.equal(gapLeft('{"css": "10 20"}'), 20, "two values: vertical, then horizontal")
  assert.equal(gapLeft('{"css": "12"}'), 12)
  assert.equal(gapLeft('{"int": 7}'), 7)
  assert.equal(gapLeft('{"css": "a b c d"}'), null)
  assert.equal(gapLeft("hyprctl: no such option"), null)
})

test("marks a space with two letters, as T3 Code marks a project", () => {
  assert.equal(monogram("rencal"), "RL")
  assert.equal(monogram("caldir"), "CR")
  assert.equal(monogram("Tax 2026"), "T2")
  assert.equal(monogram("omarchy-caldir-widget"), "OW")
  assert.equal(monogram("v2ray"), "V2")
  assert.equal(monogram("my notes"), "MN")
  assert.equal(monogram("x"), "X")
  assert.equal(monogram("ångström"), "ÅM")
  assert.equal(monogram("~"), "?")
  assert.equal(monogram(""), "?")
})

test("colours a badge by its space's name", () => {
  const palette = ["#111111", "#222222", "#333333"]
  assert.equal(badgeColor("rencal", palette), badgeColor("rencal", palette), "the same each time")
  assert.equal(badgeColor("Rencal", palette), badgeColor("rencal", palette), "whatever its case")
  assert.ok(palette.includes(badgeColor("caldir", palette)))
  assert.equal(badgeColor("caldir", []), "")
})

test("takes badge colours from the theme", () => {
  const toml = [
    'mode = "dark"',
    'accent = "#faa968"',
    'red = "#F85525"',
    'yellow = "#e97b3c"',
    'orange = "#faa968"',
    'green = "#028391"',
    'blue = "#3f8f8a"',
    'magenta = "#3f8f8a"',
    'bright_red = "#ff0000"',
  ].join("\n")
  assert.deepEqual(themePalette(toml), ["#f85525", "#faa968", "#e97b3c", "#028391", "#3f8f8a"])
  assert.deepEqual(themePalette('red = "#ff0000"'), DEFAULT_PALETTE, "too few of its own")
  assert.deepEqual(themePalette(""), DEFAULT_PALETTE)
})

test("shares the bar's room between tabs, short ones whole", () => {
  assert.equal(fairCap([50, 60], 200), Infinity, "they fit")
  assert.equal(fairCap([40, 100, 100], 200), 80, "the short one keeps its width")
  assert.equal(fairCap([100, 100], 100), 50)
  assert.equal(fairCap([], 10), Infinity)
})

test("progressively compresses tabs before overflowing into scroll", () => {
  const opts = { normalPadding: 12, compactPadding: 6, minLabelRoom: 30 }
  const tabs = [
    { natural: 70, compact: 30, canDropLabel: true, active: false, editing: false },
    { natural: 110, compact: 30, canDropLabel: true, active: false, editing: false },
    { natural: 110, compact: 30, canDropLabel: true, active: true, editing: false },
  ]
  // Stage 0: fits at normalPadding (290 + 3*24 = 362).
  assert.deepEqual(tabLayout(tabs, 400, opts), {
    padding: 12,
    widths: [94, 134, 134],
    showLabels: [true, true, true],
    overflow: false,
  })
  assert.deepEqual(tabLayout(tabs, Infinity, opts), {
    padding: 12,
    widths: [94, 134, 134],
    showLabels: [true, true, true],
    overflow: false,
  })

  // Stage 1a: tighter padding alone keeps all titles whole (290 + 3*12 = 326 <= 344 < 362).
  const tightPad = tabLayout(tabs, 344, opts)
  assert.equal(tightPad.padding, 9)
  assert.deepEqual(tightPad.widths, [88, 128, 128])
  assert.deepEqual(tightPad.showLabels, [true, true, true])
  assert.equal(tightPad.overflow, false)

  // Stage 1b: fair eliding over label room while every label stays >= minLabelRoom.
  // contentRoom = 276 - 36 = 240; compacts = 90; extraRoom = 150.
  // extras = [40, 80, 80] -> fairCap([40, 80, 80], 150) = 55 (>= 30).
  const elided = tabLayout(tabs, 276, opts)
  assert.equal(elided.padding, 6)
  assert.deepEqual(elided.widths, [82, 97, 97])
  assert.deepEqual(elided.showLabels, [true, true, true])
  assert.equal(elided.overflow, false)

  // Stage 2 (active keeps title): contentRoom = 216 - 36 = 180; compacts = 90; extraRoom = 90.
  // Stage 1b would give [30, 30, 30] — still >= 30! Push tighter: room = 200 -> contentRoom = 164 -> extraRoom = 74 -> extraCap = 24.67 < 30.
  // Inactive tabs drop labels to compact (30), active gets 30 + 74 = 104 (full natural is 110).
  const activeKept = tabLayout(tabs, 200, opts)
  assert.equal(activeKept.padding, 6)
  assert.deepEqual(activeKept.widths, [42, 42, 116])
  assert.deepEqual(activeKept.showLabels, [false, false, true])
  assert.equal(activeKept.overflow, false)

  // Stage 2 (even active drops title): room = 140 -> contentRoom = 104 -> spare = 14 < 30.
  const allCompact = tabLayout(tabs, 140, opts)
  assert.equal(allCompact.padding, 6)
  assert.deepEqual(allCompact.widths, [42, 42, 42])
  assert.deepEqual(allCompact.showLabels, [false, false, false])
  assert.equal(allCompact.overflow, false)

  // Stage 3 (overflow): room = 100 < 3 * 42 = 126 -> keep compact widths, flag overflow.
  const overflowed = tabLayout(tabs, 100, opts)
  assert.equal(overflowed.padding, 6)
  assert.deepEqual(overflowed.widths, [42, 42, 42])
  assert.deepEqual(overflowed.showLabels, [false, false, false])
  assert.equal(overflowed.overflow, true)

  // Short labels below minLabelRoom that aren't truncated stay in Stage 1b.
  const withShort = [
    { natural: 45, compact: 30, canDropLabel: true, active: false, editing: false }, // 15px full label ("go")
    { natural: 110, compact: 30, canDropLabel: true, active: true, editing: false },
  ]
  const shortKept = tabLayout(withShort, 150, opts)
  // contentRoom = 126, compacts = 60, extraRoom = 66, extras = [15, 80] -> extraCap = 51 (>= 30).
  assert.deepEqual(shortKept.showLabels, [true, true])
  assert.equal(shortKept.widths[0], 57, "short full label stays intact")
  assert.equal(shortKept.widths[1], 93, "long label elides cleanly")

  // Editing tab always keeps its full width even under extreme crowding.
  const withEdit = [
    { natural: 90, compact: 30, canDropLabel: true, active: false, editing: false },
    { natural: 140, compact: 30, canDropLabel: true, active: true, editing: true },
  ]
  const edited = tabLayout(withEdit, 120, opts)
  assert.equal(edited.widths[1], 152, "editing tab keeps natural + 2*compactPadding")
  assert.equal(edited.overflow, true)
})

test("scrolls the tab strip just enough to keep the active tab in view", () => {
  assert.equal(scrollIntoView(40, 200, 180, 100, 40, 16), 0, "no scroll when content fits")
  assert.equal(scrollIntoView(50, 200, 400, 100, 40, 16), 50, "already visible with margin")
  assert.equal(scrollIntoView(0, 200, 400, 220, 40, 16), 76, "scrolls right to reveal tab plus fade margin")
  assert.equal(scrollIntoView(150, 200, 400, 100, 40, 16), 84, "scrolls left to reveal tab plus fade margin")
  assert.equal(scrollIntoView(0, 200, 400, 360, 40, 16), 200, "clamps at max scroll")
  assert.equal(scrollIntoView(100, 200, 400, 0, 40, 16), 0, "clamps at zero")
})

test("eases along a cubic Bézier as Hyprland does", () => {
  const linear = [0, 0, 1, 1]
  assert.ok(Math.abs(ease(linear, 0.25) - 0.25) < 1e-9)
  assert.equal(ease(linear, -1), 0)
  assert.equal(ease(linear, 2), 1)
  // easeOutQuint, as Omarchy sets it: most of the way there early on.
  const quint = [0.23, 1, 0.32, 1]
  assert.ok(Math.abs(ease(quint, 0.5) - 0.9660) < 1e-3, String(ease(quint, 0.5)))
  // CSS's ease at its midpoint.
  assert.ok(Math.abs(ease([0.25, 0.1, 0.25, 1], 0.5) - 0.8024) < 1e-3, String(ease([0.25, 0.1, 0.25, 1], 0.5)))
  let last = 0
  for (let x = 0; x <= 1; x += 0.01) {
    const y = ease(quint, x)
    assert.ok(y >= last - 1e-9, "never goes back")
    last = y
  }
})

test("sets the background back more on a dark bar than a light one", () => {
  assert.equal(recessAlpha(0.03, 0.08, 0.15), 0.3)
  assert.equal(recessAlpha(0.95, 0.93, 0.9), 0.07)
})

test("reads the bar's background look", () => {
  assert.equal(barLook({ background: "glassy" }), "glassy")
  assert.equal(barLook({ background: "none" }), "none")
  assert.equal(barLook({ transparent: true }), "none", "the older on/off form")
  assert.equal(barLook({ background: "opaque", transparent: true }), "opaque")
  assert.equal(barLook({ background: "neon" }), "opaque")
  assert.equal(barLook(null), "opaque")
})

test("reads whether the sidebar's header is on the bar", () => {
  const id = "com.t4t5.spaces"
  assert.equal(headerOnBar({ layout: { left: [{ id }] } }, id), true)
  assert.equal(headerOnBar({ layout: { left: [id] } }, id), true)
  assert.equal(headerOnBar({ layout: { left: [{ id }, { id: "omarchy.menu" }] } }, id), true)
  assert.equal(headerOnBar({ position: "bottom", layout: { left: [{ id }] } }, id), true)
  assert.equal(headerOnBar({ layout: { left: [{ id: "omarchy.menu" }, { id }] } }, id), false, "the menu has the corner")
  assert.equal(headerOnBar({ position: "left", layout: { left: [{ id }] } }, id), false, "a vertical bar")
  assert.equal(headerOnBar({ position: "right", layout: { left: [{ id }] } }, id), false, "a vertical bar")
  assert.equal(headerOnBar({ layout: { right: [{ id }] } }, id), false, "only the left section lines up")
  assert.equal(headerOnBar({ layout: { left: [null, { id }] } }, id), false)
  assert.equal(headerOnBar({ layout: { left: [] } }, id), false)
  assert.equal(headerOnBar(null, id), false)
})

test("reads a bar widget entry", () => {
  assert.deepEqual(parseBarEntry("io.github.someone.tabs"), { id: "io.github.someone.tabs", settings: {} })
  assert.deepEqual(parseBarEntry({ id: "io.github.someone.tabs", compact: true }), { id: "io.github.someone.tabs", settings: { compact: true } })
  assert.equal(parseBarEntry(""), null)
  assert.equal(parseBarEntry({}), null)
  assert.deepEqual(parseBarEntry({ source: "~/Tabs.qml" }), { id: "", settings: { source: "~/Tabs.qml" } }, "source alone names a custom module")
  assert.deepEqual(parseBarEntry({ type: "qml" }), { id: "", settings: { type: "qml" } }, "type alone names an incomplete module entry")
  assert.equal(parseBarEntry(["io.github.someone.tabs"]), null)
})

test("reads the tabs slot from its two keys", () => {
  const own = { shown: true, settings: {}, tabWidgets: [], widget: null, misplaced: false }
  assert.deepEqual(tabsSlot(null), own)
  assert.deepEqual(tabsSlot({}), own)
  assert.deepEqual(tabsSlot({ tabs: null }), own, "null is unset")
  assert.deepEqual(tabsSlot({ tabs: false }), { ...own, shown: false })
  assert.deepEqual(tabsSlot({ tabs: false, tabsWidget: "io.github.someone.tabs" }),
    { ...own, shown: false, widget: { id: "io.github.someone.tabs", settings: {} } }, "tabsWidget wins over tabs: false")
  assert.deepEqual(tabsSlot({ tabs: { numerals: ["一"], labels: false } }), { ...own, settings: { numerals: ["一"], labels: false } })
  assert.deepEqual(
    tabsSlot({ tabs: { widgets: [{ id: "tab-icons", type: "qml", max: 3 }, "io.github.someone.badge", { source: "~/Icons.qml" }, "com.t4t5.spaces", { nothing: true }] } }, "com.t4t5.spaces").tabWidgets,
    [
      { id: "tab-icons", settings: { type: "qml", max: 3 } },
      { id: "io.github.someone.badge", settings: {} },
      { id: "", settings: { source: "~/Icons.qml" } },
    ]
  )
  assert.deepEqual(tabsSlot({ tabs: { widgets: "tab-icons" } }).tabWidgets, [], "widgets is a list")
  assert.deepEqual(tabsSlot({ tabsWidget: "io.github.someone.tabs" }), { ...own, widget: { id: "io.github.someone.tabs", settings: {} } })
  assert.deepEqual(tabsSlot({ tabsWidget: { source: "~/Tabs.qml", compact: true } }),
    { ...own, widget: { id: "", settings: { source: "~/Tabs.qml", compact: true } } })
  assert.deepEqual(tabsSlot({ tabs: { numerals: false }, tabsWidget: "x" }),
    { ...own, settings: { numerals: false }, widget: { id: "x", settings: {} } }, "each key keeps to its own")

  assert.equal(tabsSlot({ tabs: "io.github.someone.tabs" }).misplaced, true, "a widget id in tabs")
  assert.equal(tabsSlot({ tabs: { id: "io.github.someone.tabs" } }).misplaced, true)
  assert.equal(tabsSlot({ tabs: { source: "~/Tabs.qml" } }).misplaced, true)
  assert.deepEqual(tabsSlot({ tabs: { id: "x", labels: false } }).widget, null, "never read as a widget")
})

test("finds a custom QML module as the bar does", () => {
  assert.equal(expandPath("~/bar/Tabs.qml", "/home/u"), "/home/u/bar/Tabs.qml")
  assert.equal(expandPath("$HOME/bar/Tabs.qml", "/home/u/"), "/home/u/bar/Tabs.qml")
  assert.equal(expandPath("/abs/Tabs.qml", "/home/u"), "/abs/Tabs.qml")
  const url = (entry) => customModuleUrl(parseBarEntry(entry), "/home/u")
  assert.equal(url({ id: "kanji", source: "~/bar/Kanji.qml" }), "file:///home/u/bar/Kanji.qml")
  assert.equal(url({ source: "~/bar/Kanji.qml" }), "file:///home/u/bar/Kanji.qml")
  assert.equal(url({ id: "kanji", type: "qml" }), "file:///home/u/.config/omarchy/bar/modules/kanji.qml")
  assert.equal(url({ type: "qml" }), "", "qml without id or source")
  assert.equal(url({ id: "../evil", type: "qml" }), "")
  assert.equal(url({ id: "kanji", source: "relative.qml" }), "", "a path from nowhere")
  assert.equal(url({ id: "kanji", type: "command", source: "~/x.qml" }), "")
  assert.equal(url("io.github.someone.tabs"), "", "a registered widget")
})

test("numbers tabs with custom numerals", () => {
  const kanji = ["一", "二", "三", "四", "五"]
  assert.equal(numeralFor(2), "2")
  assert.equal(numeralFor(2, kanji), "二")
  assert.equal(numeralFor(6, kanji), "6", "past the list")
  assert.equal(numeralFor(1, false), "", "no numerals")
  assert.equal(numeralFor(0, kanji), "")
})

test("hands widgets in a slot a space and tabs of their own", () => {
  const rawTerm = { address: "0x1a", tab: "s1:2", folder: "/home/u/tax", program: "claude", label: "claude", title: "✳ Fix tax", status: "waiting", status_changed_at: 5000 }
  const term = { address: "0x1a", tab: "s1:2", folder: "/home/u/tax", program: "claude", label: "claude", title: "✳ Fix tax", status: "waiting", statusChangedAt: 5000 }
  const state = parseState(line([
    { id: "s1", label: "Tax 2026", named: true, icon: "🚀", folder: "/home/u/tax", meta: { git: { branch: "main" } }, status: "waiting", windows: 3, active: true, left_at: 1000, terminals: [rawTerm] },
    { id: "s2", status: "bogus" },
  ]))
  assert.deepEqual(publicSpace(state, "s1"), { id: "s1", label: "Tax 2026", named: true, icon: "🚀", folder: "/home/u/tax", meta: { git: { branch: "main" } }, status: "waiting", terminals: [term] })
  assert.deepEqual(publicSpace(state, "s2"), { id: "s2", label: "s2", named: false, icon: "", folder: "", meta: {}, status: "", terminals: [] })
  assert.deepEqual(publicSpace(EMPTY, "s9"), { id: "s9", label: "s9", named: false, icon: "", folder: "", meta: {}, status: "", terminals: [] }, "before it's in spaces")
  assert.deepEqual(publicSpace(EMPTY, ""), { id: "", label: "", named: false, icon: "", folder: "", meta: {}, status: "", terminals: [] }, "before space watch")
  assert.deepEqual(publicSpaceRow(state.spaces[0]), { id: "s1", label: "Tax 2026", named: true, icon: "🚀", folder: "/home/u/tax", meta: { git: { branch: "main" } }, parent: "", status: "waiting", active: true, windows: 3, leftAt: 1000, terminals: [term] })
  assert.deepEqual(publicTerminal({ address: "0x1a", status: "bogus" }), { address: "0x1a", tab: "", folder: "", program: "", label: "", title: "", status: "", statusChangedAt: 0 })

  const tab = publicTab({ id: "s1:2", slot: 2, label: "claude", named: false, status: "working", windows: 1, apps: [{ class: "kitty" }], active: true, pid: 99 })
  assert.deepEqual(tab, { id: "s1:2", slot: 2, label: "claude", named: false, status: "working", apps: [{ class: "kitty", program: "" }], active: true })
  assert.deepEqual(publicTab({ id: "s1:1", status: "bogus" }), { id: "s1:1", slot: 0, label: "", named: false, status: "", apps: [], active: false })
  // QML Repeater passes arrays as Qt sequence objects where Array.isArray is false.
  const qtApps = { 0: { class: "kitty", program: "nvim" }, 1: { class: "firefox" }, length: 2 }
  assert.deepEqual(publicTab({ id: "s1:3", apps: qtApps }).apps, [
    { class: "kitty", program: "nvim" },
    { class: "firefox", program: "" },
  ])
  assert.equal(sumWidths([16, 0, 20, 12], 4), 56)
  assert.equal(sumWidths([0, 0], 4), 0)
})

test("reads the sidebar's settings, blocks and space widgets from barConfig", () => {
  const barConfig = {
    layout: {
      left: [{ id: "com.t4t5.spaces", sidebar: { width: 260, widgets: ["spaces", { id: "my-agents", type: "qml", maxHeight: 200 }, "search", "com.t4t5.spaces"], space: { widgets: [
        { id: "space-git", type: "qml" },
        "io.github.someone.pr",
        { source: "~/Widget.qml", compact: true },
        "com.t4t5.spaces",
        { nothing: true },
      ] } } }],
    },
  }
  const settings = pluginSettings(barConfig, "com.t4t5.spaces")
  assert.deepEqual(sidebarSlot(settings, "com.t4t5.spaces"), {
    width: 260,
    blocks: [
      { id: "spaces", settings: {} },
      { id: "my-agents", settings: { type: "qml", maxHeight: 200 } },
      { id: "search", settings: {} },
    ],
    spaceWidgets: [
      { id: "space-git", settings: { type: "qml" } },
      { id: "io.github.someone.pr", settings: {} },
      { id: "", settings: { source: "~/Widget.qml", compact: true } },
    ],
    tooltips: true,
    misplaced: false,
  })
  assert.deepEqual(sidebarSlot(pluginSettings({ layout: { left: ["com.t4t5.spaces"] } }, "com.t4t5.spaces"), "com.t4t5.spaces"),
    { width: 0, blocks: [{ id: "header", settings: {} }, { id: "spaces", settings: {} }, { id: "search", settings: {} }], spaceWidgets: [], tooltips: true, misplaced: false })
  assert.deepEqual(sidebarSlot({ sidebar: { space: { widgets: "space-git" } } }).spaceWidgets, [], "widgets is a list")
  assert.deepEqual(sidebarSlot({ sidebar: { widgets: [] } }).blocks, [], "explicit empty block list")
  assert.equal(sidebarSlot({ sidebar: "io.github.someone.sidebar" }).misplaced, true)
  assert.equal(sidebarSlot({ sidebar: { source: "~/Sidebar.qml" } }).misplaced, true)
  assert.equal(sidebarSlot({ sidebar: { width: -10 } }).width, 0)
  assert.equal(sidebarSlot({ sidebar: { tooltips: false } }).tooltips, false)
  assert.equal(sidebarSlot({ sidebar: { tooltips: "no" } }).tooltips, true, "only false turns them off")

  assert.equal(isBuiltinSidebarBlock({ id: "search", settings: {} }), true)
  assert.equal(isBuiltinSidebarBlock({ id: "search", settings: { type: "qml" } }), false, "a module of yours by the same id")
  assert.equal(isBuiltinSidebarBlock({ id: "search", settings: { source: "~/Search.qml" } }), false)
  assert.equal(isBuiltinSidebarBlock({ id: "my-nav", settings: {} }), false)
})

test("lays out vertical sidebar blocks with fixed, intrinsic, hidden and weighted sizes", () => {
  // The spaces (weight 1), a widget (intrinsic 120) and the search (fixed 36), in 500, 8 apart
  assert.deepEqual(
    sidebarBlockHeights([
      { shown: true, weight: 1, natural: 0, height: 0 },
      { shown: true, weight: 0, natural: 120, height: 0 },
      { shown: true, weight: 0, natural: 0, height: 36 },
    ], 500, 8),
    [328, 120, 36],
  )
  // A hidden widget takes no height and no gap
  assert.deepEqual(
    sidebarBlockHeights([
      { shown: true, weight: 1, natural: 0, height: 0 },
      { shown: false, weight: 0, natural: 120, height: 0 },
      { shown: true, weight: 0, natural: 0, height: 36 },
    ], 500, 8),
    [456, 0, 36],
  )
  // Fractional maxHeight caps a tall intrinsic block
  assert.deepEqual(
    sidebarBlockHeights([
      { shown: true, weight: 1, natural: 0, height: 0 },
      { shown: true, weight: 0, natural: 400, height: 0, maxHeight: 0.4 },
      { shown: true, weight: 0, natural: 0, height: 40 },
    ], 516, 8),
    [260, 200, 40],
  )
  // Two weighted blocks share remaining room proportionally
  assert.deepEqual(
    sidebarBlockHeights([
      { shown: true, weight: 2, natural: 0, height: 0 },
      { shown: true, weight: 1, natural: 0, height: 0 },
    ], 308, 8),
    [200, 100],
  )
})

test("shares a line between a space's widgets", () => {
  assert.deepEqual(widgetWidths([40, 30], 200, 6), [40, 30], "room for both")
  assert.deepEqual(widgetWidths([150, 30], 106, 6), [70, 30], "the wide one gives way")
  assert.deepEqual(widgetWidths([150, 0, 150], 106, 6), [50, 0, 50], "no gap for one that's hidden")
  assert.deepEqual(widgetWidths([], 100, 6), [])
})

test("offers rename, an icon and close, saying why close doesn't apply", () => {
  const rows = rowsOf(JSON.parse(json))
  const actions = (row) => rowActions(row).map((a) => [a.id, a.enabled, a.hint])
  const close = (row) => actions(row).find((a) => a[0] === "close")
  assert.deepEqual(rowActions(rows[0]), [], "home has none")
  assert.deepEqual(actions(rows[1]), [["rename", true, ""], ["icon", true, ""], ["move-group", true, ""], ["close", true, "3 windows"]])
  assert.deepEqual(close(rows[2]), ["close", true, "No windows"], "an empty space stays until closed")
  assert.equal(close({ id: "s4", windows: 1 })[2], "1 window")
  assert.equal(close(rows[3])[1], false, "no count without Hyprland")
  assert.deepEqual(rowActions(rows[1]).map((a) => a.separatorBefore), [false, false, false, true])
  assert.equal(rowActions(rows[1]).find((a) => a.id === "move-group").label, "Move to group…")
})

test("renames a space or a tab with its own command", () => {
  assert.deepEqual(renameCommand("s1", "work: 2"), ["space", "rename", "s1", "work: 2"])
  assert.deepEqual(renameCommand("s1:2", ""), ["space", "tab", "rename", "s1:2", ""])
})

test("offers to rename, move or close a tab", () => {
  const tab = (slot, windows, active) => ({ id: "s1:" + slot, slot, label: "", windows, active })
  const closes = (space, tabs) => tabActions(tabs[0], { space, tabs }).map((a) => [a.id, a.enabled]).at(-1)
  const moves = (tab, elsewhere) => tabActions(tab, { space: "s1", tabs: [] }, elsewhere).find((a) => a.id === "move-tab").enabled
  assert.deepEqual(tabActions(tab(2, 1, true), { space: "s1", tabs: [] }).map((a) => a.id), ["rename-tab", "move-tab", "close-tab"])
  assert.equal(moves(tab(1, 1, true), true), true)
  assert.equal(moves(tab(1, 0, true), true), false, "nothing to move")
  assert.equal(moves(tab(1, 1, true), false), false, "nowhere to move it")
  assert.deepEqual(closes("home", [tab(1, 2, true)]), ["close-tab", true], "its windows")
  assert.deepEqual(closes("home", [tab(1, 0, true), tab(2, 1, false)]), ["close-tab", true], "another to go to")
  assert.deepEqual(closes("home", [tab(1, 0, true)]), ["close-tab", false], "nowhere to go")
  assert.deepEqual(closes("s1", [tab(1, 0, true)]), ["close-tab", false], "nor does a space end")
  assert.deepEqual(closes("s1", [tab(1, 0, true), tab(2, 1, false)]), ["close-tab", true], "another to go to")
  assert.deepEqual(closes("s1", [tab(1, 0, false)]), ["close-tab", false], "empty, shown on another monitor")
  assert.deepEqual(tabActions(null, { space: "s1", tabs: [] }), [], "the tab has gone")
})

test("warns before closing a tab with windows", () => {
  assert.equal(closeTabWarning({ slot: 2, label: "server", windows: 3 }), "Close tab 2 (server)? Its 3 windows close too.")
  assert.equal(closeTabWarning({ slot: 1, label: "", windows: 1 }), "Close tab 1? Its window closes too.")
  assert.equal(closeTabWarning({ slot: 1, label: "", windows: 0 }), "")
  assert.equal(closeTabWarning(null), "")
})

test("steps through the enabled actions", () => {
  const actions = [{ enabled: true }, { enabled: true }, { enabled: false }]
  assert.equal(stepAction(actions, -1, 1), 0, "down from nothing: the first")
  assert.equal(stepAction(actions, -1, -1), 1, "up from nothing: the last enabled")
  assert.equal(stepAction(actions, 1, 1), 0, "skips the disabled one and wraps")
  assert.equal(stepAction(actions, 0, -1), 1)
  assert.equal(stepAction([{ enabled: false }], -1, 1), -1)
  assert.equal(stepAction([], -1, 1), -1)
})

test("takes any name up to 64 characters", () => {
  assert.equal(nameInput("Japan", "ese"), "Japanese")
  assert.equal(nameInput("", "Tax 2026"), "Tax 2026")
  assert.equal(nameInput("日本", "語"), "日本語")
  assert.equal(nameInput("x".repeat(64), "y"), "x".repeat(64))
})

test("tells glyphs from emojis and image files", () => {
  assert.equal(isGlyph("\u{f0415}"), true)
  assert.equal(isGlyph("\ue7a8"), true)
  assert.equal(isGlyph("🚀"), false)
  assert.equal(isGlyph("👩‍💻"), false)
  assert.equal(isGlyph("/home/u/logo.png"), false)
  assert.equal(isGlyph(""), false)

  assert.equal(isImageIcon("/home/u/logo.png"), true)
  assert.equal(isImageIcon("🚀"), false)
  assert.equal(isImageIcon(""), false)

  assert.equal(fileUrl("/home/u/My Logo #1.png"), "file:///home/u/My%20Logo%20%231.png")
  assert.equal(fileUrl("relative.png"), "")
  assert.equal(fileUrl(""), "")
})

test("reads glyphs and emojis", () => {
  assert.deepEqual(parseGlyphs('[["\u{f0415}","Plus md"],["",""],"x"]'), [{ icon: "\u{f0415}", keywords: "plus md", glyph: true }])
  assert.deepEqual(parseEmojis('[{"e":"🚀","k":"rocket space"},{"k":"none"}]'), [{ icon: "🚀", keywords: "rocket space", glyph: false }])
  assert.deepEqual(parseGlyphs("nope"), [])
  assert.deepEqual(parseEmojis(""), [])
})

test("filters icons by every word, whole words first", () => {
  const icons = [
    { icon: "a", keywords: "homeassistant md" },
    { icon: "b", keywords: "home md" },
    { icon: "c", keywords: "smart home outline md" },
    { icon: "d", keywords: "folder md" },
  ]
  assert.deepEqual(filterIcons(icons, "").map((i) => i.icon), ["a", "b", "c", "d"])
  assert.deepEqual(filterIcons(icons, "home").map((i) => i.icon), ["b", "c", "a"])
  assert.deepEqual(filterIcons(icons, "md").map((i) => i.icon), ["a", "b", "d", "c"], "fewer keywords first")
  assert.deepEqual(filterIcons(icons, "Home  OUT").map((i) => i.icon), ["c"])
  assert.deepEqual(filterIcons(icons, "older").map((i) => i.icon), ["d"])
  assert.deepEqual(filterIcons(icons, "nothing"), [])
})

test("searches emojis and glyphs together, the closest name first", () => {
  const emojis = [{ icon: "🔥", keywords: "fire burn" }, { icon: "🚒", keywords: "fire_engine fire engine" }]
  const glyphs = [{ icon: "g1", keywords: "fire alert md" }, { icon: "g2", keywords: "fire md" }]
  assert.deepEqual(filterIcons(emojis.concat(glyphs), "fire").map((i) => i.icon), ["🔥", "g2", "🚒", "g1"])
})

test("moves through a grid", () => {
  assert.equal(gridMove(-1, 10, 4, 1, 0), 0)
  assert.equal(gridMove(3, 10, 4, 1, 0), 4, "across wraps to the next row")
  assert.equal(gridMove(9, 10, 4, 1, 0), 0)
  assert.equal(gridMove(0, 10, 4, -1, 0), 9)
  assert.equal(gridMove(1, 10, 4, 0, 1), 5)
  assert.equal(gridMove(7, 10, 4, 0, 1), 9, "down stops at the last")
  assert.equal(gridMove(2, 10, 4, 0, -1), 0)
  assert.equal(gridMove(0, 0, 4, 1, 0), -1)
})

test("offers an icon, and its removal once there is one", () => {
  const ids = (row) => rowActions(row).map((a) => a.id)
  assert.deepEqual(ids({ id: "s1", icon: "", windows: 1 }), ["rename", "icon", "move-group", "close"])
  assert.deepEqual(ids({ id: "s1", icon: "🚀", windows: 1 }), ["rename", "icon", "clear-icon", "move-group", "close"])
  assert.equal(rowActions({ id: "s1", icon: "🚀" })[1].label, "Change icon")
})

test("drags tabs, which aren't equally wide", () => {
  const widths = [40, 100, 60]
  assert.equal(tabDropIndex(widths, 0, 0, 4), 0)
  assert.equal(tabDropIndex(widths, 0, 54, 4), 0, "up to the next one's middle")
  assert.equal(tabDropIndex(widths, 0, 55, 4), 1)
  assert.equal(tabDropIndex(widths, 0, 139, 4), 2)
  assert.equal(tabDropIndex(widths, 2, -55, 4), 1)
  assert.equal(tabDropIndex(widths, 2, -129, 4), 0)
  assert.equal(tabDropIndex(widths, 1, -25, 4), 0)
  assert.equal(tabDragOffset(widths, 1, -500, 4), -44, "no further than the first")
  assert.equal(tabDragOffset(widths, 1, 500, 4), 64, "nor than the last")
  assert.equal(tabDragOffset(widths, 1, 12, 4), 12)
})

test("shows the empty numbers among home's tabs, faded", () => {
  const tab = (slot) => ({ id: "s1:" + slot, slot })
  const shown = (tabs, withGaps = true) => tabCells(tabs, withGaps).map((cell) => cell.tab ? cell.tab.slot + "@" + cell.index : "(" + cell.gap + (cell.run ? "…" : "") + ")@" + cell.before)
  assert.deepEqual(shown([tab(1), tab(3), tab(4)]), ["1@0", "(2)@1", "3@1", "4@2"])
  assert.deepEqual(shown([tab(3), tab(5)]), ["(1…)@0", "3@0", "(4)@1", "5@1"], "from 1, two or more as one")
  assert.deepEqual(shown([tab(1), tab(2), tab(6)]), ["1@0", "2@1", "(3…)@2", "6@2"])
  assert.deepEqual(shown([tab(1), tab(2)]), ["1@0", "2@1"], "none after the last")
  assert.deepEqual(shown([tab(2), tab(0)]), ["(1)@0", "2@0", "0@1"], "none for a tab without a number")
  assert.deepEqual(shown([]), [])
  assert.deepEqual(shown([tab(1), tab(3)], false), ["1@0", "3@1"], "a space's, numbered again in a moment")
})

test("drags tabs past the empty numbers, which stay in their places", () => {
  // 1 (2) 3 4: tabs 40, 100 and 60 wide, the 2 20 wide.
  const cells = tabCells([1, 3, 4].map((slot) => ({ id: "s1:" + slot, slot })), true)
  const gaps = tabGaps(cells, [40, 20, 100, 60], 4)
  assert.deepEqual(gaps, [0, 24, 0])
  assert.equal(tabDropIndex([40, 100, 60], 0, 78, 4, gaps), 0, "up to the next one's middle, past the 2")
  assert.equal(tabDropIndex([40, 100, 60], 0, 79, 4, gaps), 1)
  assert.equal(tabDropIndex([40, 100, 60], 2, -153, 4, gaps), 0)
  assert.equal(tabDragOffset([40, 100, 60], 2, -500, 4, gaps), -172, "no further than the first")
  assert.equal(tabDragOffset([40, 100, 60], 0, 500, 4, gaps), 192, "nor than the last")
  // The last to the front, 60 wide: 1 0 → 64 and the 2 after it, 44 → 64;
  // the first tab moves past the 2 to the second place, 0 → 88.
  const front = tabShifts([40, 100, 60], 2, 0, 4, gaps)
  assert.deepEqual(front, { tabs: [88, 64, 0], gaps: [0, 20, 0] })
  // The first past the 3: the 3 takes the first place, 68 → 0, before the 2,
  // which moves along by how much wider the 3 is.
  const past = tabShifts([40, 100, 60], 0, 1, 4, gaps)
  assert.deepEqual(past, { tabs: [0, -68, 0], gaps: [0, 60, 0] })
  assert.deepEqual(tabShifts([40, 100, 60], -1, -1, 4, gaps), { tabs: [0, 0, 0], gaps: [0, 0, 0] }, "no drag")
  assert.deepEqual(tabShifts([40, 100, 60], 0, 2, 4), { tabs: [0, -44, -44], gaps: [0, 0, 0] }, "as dragShift with no gaps")
})

test("a moved tab takes its place's number", () => {
  const tab = (slot, label, active) => ({ id: "s1:" + slot, slot, label, named: false, status: "", windows: 1, active })
  const model = { space: "s1", tabs: [tab(1, "a", true), tab(2, "b", false), tab(4, "c", false)] }
  const moved = reorderTabs(model, 2, 0)
  assert.deepEqual(moved, { space: "s1", tabs: [tab(1, "c", false), tab(2, "a", true), tab(4, "b", false)] })
  assert.equal(sameTabs(model, moved), false)
  assert.equal(sameTabs(moved, { space: "s1", tabs: moved.tabs.map((t) => Object.assign({}, t, { status: "done" })) }), true)
  assert.equal(sameTabs(model, { space: "s2", tabs: model.tabs }), false)
})

test("drags spaces, never home, only past the threshold", () => {
  assert.equal(startsDrag({ id: "s1" }, 3, 12), false, "a wobble is a click")
  assert.equal(startsDrag({ id: "s1" }, -12, 12), true)
  assert.equal(startsDrag({ id: "home" }, 40, 12), false)
  assert.equal(dropIndex(1, 0, 30, 4), 1)
  assert.equal(dropIndex(1, 44, 30, 4), 2, "past half a row")
  assert.equal(dropIndex(1, 500, 30, 4), 3, "no further than last")
  assert.equal(dropIndex(3, -500, 30, 4), 1, "never above home")
  assert.deepEqual([0, 1, 2, 3].map((i) => dragShift(i, 1, 3, 30)), [0, 0, -30, -30])
  assert.deepEqual([0, 1, 2, 3].map((i) => dragShift(i, 3, 1, 30)), [0, 30, 30, 0])
  assert.deepEqual([0, 1, 2].map((i) => dragShift(i, -1, 1, 30)), [0, 0, 0], "no drag")
  assert.deepEqual(moveRow(["h", "a", "b", "c"], 1, 3), ["h", "b", "c", "a"])
  assert.deepEqual(moveRow(["h", "a", "b", "c"], 3, 1), ["h", "c", "a", "b"])
})

test("parses window drag commands, Hyprland cursorpos, and screen coordinates", () => {
  assert.deepEqual(parseDragCommand("start 1-1 0x55a4 org.gnome.Nautilus"), {
    action: "start", id: "1-1", address: "0x55a4", appClass: "org.gnome.Nautilus",
  })
  assert.deepEqual(parseDragCommand("start 1-2 abc My App"), {
    action: "start", id: "1-2", address: "0xabc", appClass: "My App",
  })
  assert.deepEqual(parseDragCommand("start 1-3 0x1"), {
    action: "start", id: "1-3", address: "0x1", appClass: "",
  })
  assert.deepEqual(parseDragCommand("end 1-1 0x55a4 eDP-1 24 180"), {
    action: "end", id: "1-1", address: "0x55a4", monitor: "eDP-1", x: 24, y: 180,
  })
  assert.deepEqual(parseDragCommand("cancel 1-1 0x55a4"), {
    action: "cancel", id: "1-1", address: "0x55a4",
  })
  assert.equal(parseDragCommand("start 1-1 not-hex kitty"), null)
  assert.equal(parseDragCommand("end 1-1 0x1 eDP-1 10"), null)
  assert.equal(parseDragCommand("end 1-1 0x1 eDP-1 nan 10"), null)
  assert.equal(parseDragCommand("bogus 1-1 0x1"), null)
  assert.equal(parseDragCommand(""), null)

  assert.deepEqual(parseCursorPos("393, 387"), { x: 393, y: 387 })
  assert.deepEqual(parseCursorPos("-12, 48.5\n"), { x: -12, y: 48.5 })
  assert.deepEqual(parseCursorPos('\n{\n    "x": 422,\n    "y": 410\n'), { x: 422, y: 410 })
  assert.equal(parseCursorPos("bad"), null)

  const screens = [
    { name: "DP-1", x: -1920, y: 0, width: 1920, height: 1080 },
    { name: "eDP-1", x: 0, y: 0, width: 1440, height: 960 },
  ]
  assert.deepEqual(screenAtPoint(screens, 20, 100), { name: "eDP-1", x: 20, y: 100 })
  assert.deepEqual(screenAtPoint(screens, -1900, 50), { name: "DP-1", x: 20, y: 50 })
  assert.equal(screenAtPoint(screens, 2000, 50), null)
})

test("parses sidebar groups, collapses sections, flattens search, and bounds drag within a group", () => {
  const state = parseState(line([
    { id: "home", label: "home" },
    { id: "s1", label: "app" },
    { id: "s2", label: "api", meta: { group: "rex.hal-1" } },
    { id: "s3", label: "worker", meta: { group: "rex.hal-1" } },
    { id: "s4", label: "orphan", meta: { group: "rex.old-box" } },
  ], {
    groups: [
      {
        id: "rex.hal-1", label: "HAL-1", icon: "\u{f048b}", online: true, new_command: ["/bin/space-rex", "new", "hal-1"],
        actions: [
          { label: "Remove host", icon: "\u{f01b4}", command: ["/bin/space-rex", "host", "rm", "hal-1"] },
          { label: "No command", command: [] },
          { command: ["true"] },
        ],
      },
      { id: "rex.vps", label: "VPS", online: true, new_command: ["/bin/space-rex", "new", "vps"] },
      { id: "rex.sleepy", label: "Sleepy", online: false, status: "offline", new_command: ["/bin/space-rex", "new", "sleepy"] },
    ],
  }))
  assert.equal(state.groups.length, 3)
  assert.equal(hasGroups(state.spaces, state.groups), true)
  assert.equal(hasGroups([{ id: "home", meta: {} }], []), false)
  assert.equal(spaceGroup({ id: "home", meta: { group: "rex.hal-1" } }), "")
  assert.equal(hasGroups([{ id: "home", meta: { group: "rex.hal-1" } }], []), false)
  assert.equal(spaceGroup(state.spaces[2]), "rex.hal-1")
  // A group's label defaults to the name in its id, without its provider's.
  assert.equal(groupId("rex", "nas.local"), "rex.nas.local")
  assert.equal(groupId("rex", ""), "")
  assert.equal(groupName("rex.nas.local"), "nas.local")
  assert.equal(groupName("work"), "work")
  assert.equal(parseState(line([], { groups: [{ id: "rex.vps" }] })).groups[0].label, "vps")

  // A group's menu: its valid reported items, run by index; none when it
  // reports none, or no provider reports it.
  assert.deepEqual(groupActions(state.groups[0]).map((a) => [a.id, a.label, a.icon, a.command]), [
    ["group:0", "Remove host", "\u{f01b4}", ["/bin/space-rex", "host", "rm", "hal-1"]],
  ])
  assert.deepEqual(groupActions(state.groups[1]), [])
  assert.deepEqual(groupActions(null), [])

  // Ungrouped mode produces plain space items only.
  const flat = sidebarItems([{ id: "home", label: "home", meta: {} }, { id: "s1", label: "app", meta: {} }], [], [], "")
  assert.deepEqual(flat.map((x) => [x.kind, x.row.id]), [["space", "home"], ["space", "s1"]])

  // Grouped mode adds headers, empty "+ New space there" for online empty groups, and fallback header for orphan group.
  const items = sidebarItems(state.spaces, state.groups, [], "")
  assert.deepEqual(items.map((x) => x.key), [
    "group:local",
    "space:home",
    "space:s1",
    "group:rex.hal-1",
    "space:s2",
    "space:s3",
    "group:rex.vps",
    "empty:rex.vps",
    "group:rex.sleepy",
    "group:rex.old-box",
    "space:s4",
  ])
  assert.deepEqual(sidebarSpaces(items).map((r) => r.id), ["home", "s1", "s2", "s3", "s4"])
  assert.equal(items.find((x) => x.key === "group:local").id, "", "local header id is empty")
  assert.equal(items.find((x) => x.key === "group:rex.hal-1").id, "rex.hal-1")
  assert.equal(items.find((x) => x.key === "group:rex.old-box").id, "rex.old-box")
  assert.equal(items.find((x) => x.key === "group:rex.old-box").label, "old-box")
  assert.equal(itemIndexOfSpace(items, "s2"), 4)

  // Drag bounds stay within each group and never include `home`.
  assert.equal(groupDragBounds(items, 0), null, "header not draggable")
  assert.equal(groupDragBounds(items, 1), null, "home not draggable")
  assert.deepEqual(groupDragBounds(items, 2), { min: 2, max: 2 }, "only one non-home local space")
  assert.deepEqual(groupDragBounds(items, 4), { min: 4, max: 5 }, "hal-1 spaces stay in hal-1")
  assert.equal(dropIndexInBounds(4, -500, 30, 4, 5), 4)
  assert.equal(dropIndexInBounds(4, 500, 30, 4, 5), 5)

  // Collapsing a group hides its spaces; searching finds them anyway.
  const folded = sidebarItems(state.spaces, state.groups, ["rex.hal-1"], "")
  assert.deepEqual(sidebarSpaces(folded).map((r) => r.id), ["home", "s1", "s4"])
  const searched = sidebarItems(state.spaces, state.groups, ["rex.hal-1"], "api")
  assert.deepEqual(searched.map((x) => [x.kind, x.row.id]), [["space", "s2"]])

  // Collapsed groups file round-trip handles local ("") via __local__.
  const encoded = formatCollapsedGroups(["", "rex.hal-1"])
  assert.deepEqual(parseCollapsedGroups(encoded), ["", "rex.hal-1"])
})

test("sidebar groups follow the spaces' order rather than reordering them", () => {
  const row = (id, group, active) => ({ id, label: id, active: !!active, meta: group ? { group } : {} })
  const groups = [
    { id: "rex.vps", label: "VPS", online: true, newCommand: ["space-rex", "new", "vps"] },
    { id: "rex.hal-1", label: "HAL-1", online: true, newCommand: ["space-rex", "new", "hal-1"] },
  ]

  // As Spaces lists them: this computer's, then hal-1's (vps has none yet).
  const rows = [row("home"), row("a"), row("r1", "rex.hal-1"), row("r2", "rex.hal-1", true)]
  const items = sidebarItems(rows, groups, [], "")
  assert.deepEqual(items.map((x) => x.key), [
    "group:local", "space:home", "space:a",
    "group:rex.vps", "empty:rex.vps",
    "group:rex.hal-1", "space:r1", "space:r2",
  ])
  // The spaces shown are exactly the spaces' own order, which keys follow.
  assert.deepEqual(sidebarSpaces(items).map((r) => r.id), rows.map((r) => r.id))

  // Should a list ever not keep a group together, the sidebar still shows it
  // in its order, with a header each time the group changes.
  const split = sidebarItems([row("home"), row("r1", "rex.hal-1"), row("a")], [groups[1]], [], "")
  assert.deepEqual(split.map((x) => x.key), [
    "group:local", "space:home", "group:rex.hal-1", "space:r1", "group:local#1", "space:a",
  ])
  assert.deepEqual(sidebarSpaces(split).map((r) => r.id), ["home", "r1", "a"])

  // A folded group hides all its spaces, even the one you're in.
  const folded = sidebarItems(rows, groups, ["rex.hal-1"], "")
  assert.deepEqual(folded.slice(-1).map((x) => x.key), ["group:rex.hal-1"])
  assert.equal(folded[folded.length - 1].count, 2)
})

test("tells local groups from provider groups, even missing or offline", () => {
  for (const id of ["", "Presales", "local.tokenization", "local.IDV", "local.A.B"]) {
    assert.equal(isLocalGroup(id), true, id + " is local")
    assert.equal(groupProvider(id), "", id + " has no provider")
  }
  assert.equal(isLocalGroup("rex.digitalocean"), false)
  assert.equal(groupProvider("rex.digitalocean"), "rex")
  assert.equal(groupProvider("herdr.vps"), "herdr")
  assert.equal(groupProvider("unknown.foo"), "unknown", "unknown dotted ids are isolated too")
  assert.equal(groupProvider("local.A.B"), "", "the local namespace is reserved")

  const local = (meta) => ({ id: "s1", label: "s1", meta })
  assert.equal(spaceProvider(local({})), "")
  assert.equal(spaceProvider(local({ group: "Presales" })), "")
  assert.equal(spaceProvider(local({ group: "local.tokenization" })), "")
  assert.equal(spaceProvider(local({ "rex.session": "local" })), "", "a local Rex session isn't remote")
  assert.equal(spaceProvider(local({ group: "rex.digitalocean" })), "rex")
  assert.equal(spaceProvider(local({ "rex.host": "digitalocean" })), "rex", "host metadata without a group")
  assert.equal(spaceProvider(local({ "herdr.machine": "vps" })), "herdr")
  assert.equal(spaceProvider(local({ exec: ["space", "herdr", "exec", "vps"] })), "herdr")
  assert.equal(spaceProvider(local({ exec: ["/usr/bin/space", "rex", "exec", "hal-1"] })), "rex")

  assert.equal(spaceHost(local({})), "")
  assert.equal(spaceHost(local({ group: "Presales" })), "")
  assert.equal(spaceHost(local({ group: "local.A.B" })), "")
  assert.equal(spaceHost(local({ group: "rex.digitalocean" })), "rex.digitalocean")
  assert.equal(spaceHost(local({ "rex.host": "digitalocean" })), "rex.digitalocean", "missing group still detected")
  assert.equal(spaceHost(local({ group: "Presales", "herdr.machine": "vps" })), "herdr.vps", "misplaced provider space still detected")
  assert.equal(spaceHost(local({ exec: ["space", "herdr", "exec", "vps"] })), "herdr.vps")
  assert.equal(isLocalSpace(local({ "rex.session": "local" })), true)
  assert.equal(isLocalSpace(local({ group: "rex.digitalocean" })), false)
})

test("moves only local spaces between local groups and guards the command", () => {
  const state = parseState(line([
    { id: "home", label: "home" },
    { id: "s1", label: "app" },
    { id: "s4", label: "token", meta: { group: "local.tokenization", "rex.session": "local-session" } },
    { id: "s5", label: "presales", meta: { group: "Presales" } },
    { id: "s6", label: "idv", meta: { group: "local.IDV" } },
    { id: "s2", label: "api", meta: { group: "rex.hal-1", "rex.session": "keep-me", "rex.host": "hal-1" } },
    { id: "s3", label: "worker", meta: { group: "rex.hal-1" } },
    { id: "s7", label: "root", meta: { group: "rex.digitalocean", "rex.host": "digitalocean", "rex.session": "remote-session", exec: ["space", "rex", "exec", "digitalocean"] } },
    { id: "s8", label: "other-root", meta: { group: "rex.digitalocean" } },
    { id: "s9", label: "unreported", meta: { group: "herdr.vps" } },
  ], {
    groups: [
      { id: "rex.hal-1", label: "HAL-1", icon: "\u{f048b}", online: true, new_command: ["/bin/space-rex", "new", "hal-1"] },
      { id: "local.tokenization", label: "tokenization", online: null, new_command: ["bash", "-eo", "pipefail", "-c", "space new --silent --json"] },
      { id: "rex.offline", label: "Offline", online: false, new_command: ["/bin/space-rex", "new", "offline"] },
      { id: "herdr.vps", label: "VPS", online: false, new_command: [] },
    ],
  }))
  const row = (id) => state.spaces.find((r) => r.id === id)

  // Local Move to group destinations: This computer, reported local groups
  // (local.tokenization), metadata-only local groups (unprefixed Presales,
  // local.IDV), and New group…; never provider groups, even offline/missing.
  const choices = groupChoices(state.spaces, state.groups, "")
  assert.deepEqual(choices.map((c) => [c.id, c.kind, c.enabled, c.current]), [
    ["", "local", false, true],
    ["local.tokenization", "group", true, false],
    ["Presales", "group", true, false],
    ["local.IDV", "group", true, false],
    ["new", "new", true, false],
  ])
  assert.equal(choices[1].label, "tokenization")
  assert.equal(choices[1].icon, choices[0].icon, "local groups use the local icon")
  assert.equal(choices[2].label, "Presales")
  assert.equal(choices[4].label, "New group…")
  const elsewhere = groupChoices(state.spaces, state.groups, "Presales")
  assert.equal(elsewhere[0].enabled, true)
  assert.equal(elsewhere.find((c) => c.id === "Presales").enabled, false, "already there")
  assert.equal(elsewhere.find((c) => c.id === "Presales").current, true)
  assert.equal(groupChoices(state.spaces, state.groups, "missing")[0].enabled, true)

  // A provider-owned space has no picker choices to leave its host/group.
  assert.deepEqual(groupChoices(state.spaces, state.groups, "rex.digitalocean"), [
    { id: "rex.digitalocean", label: "digitalocean", icon: "\u{f048b}", kind: "group", current: true, enabled: false },
  ])
  assert.deepEqual(groupChoices(state.spaces, state.groups, "herdr.vps"), [
    { id: "herdr.vps", label: "VPS", icon: "\u{f048b}", kind: "group", current: true, enabled: false },
  ])
  assert.deepEqual(groupChoices(state.spaces, state.groups, "rex.unreported").map((c) => [c.id, c.enabled]), [
    ["rex.unreported", false],
  ])

  // Move to group only on local spaces (including local groups and local Rex
  // sessions); provider-owned spaces, even misplaced ones, don't get it.
  const actionIds = (r) => rowActions(r).map((a) => a.id)
  assert.ok(actionIds(row("s1")).includes("move-group"))
  assert.ok(actionIds(row("s4")).includes("move-group"))
  assert.ok(actionIds(row("s5")).includes("move-group"))
  assert.ok(actionIds({ id: "s10", label: "local-session", meta: { "rex.session": "local" } }).includes("move-group"))
  for (const id of ["s2", "s3", "s7", "s8", "s9"]) {
    assert.equal(actionIds(row(id)).includes("move-group"), false, id + " is provider-owned")
  }
  assert.equal(actionIds({ id: "s11", label: "misplaced", meta: { "rex.host": "digitalocean" } }).includes("move-group"), false)
  assert.equal(actionIds({ id: "s12", label: "misplaced", meta: { group: "Presales", "herdr.machine": "vps" } }).includes("move-group"), false)

  // New names still trim, and reject duplicates against all existing groups
  // (including provider groups not offered as destinations).
  assert.equal(newGroupId("  My Group  "), "local.My Group")
  assert.equal(newGroupId("A.B"), "local.A.B")
  assert.equal(groupName(newGroupId("A.B")), "A.B")
  assert.equal(newGroupId("   "), "")
  assert.deepEqual(validateNewGroup("  Focus  ", choices), { ok: true, id: "local.Focus", name: "Focus", error: "" })
  assert.equal(validateNewGroup("   ", choices).ok, false)
  assert.match(validateNewGroup("", choices).error, /name/i)
  assert.match(validateNewGroup("hal-1", choices).error, /already exists/)
  assert.match(validateNewGroup("TOKENIZATION", choices).error, /already exists/)
  assert.match(validateNewGroup("this computer", choices).error, /already exists/)
  assert.match(validateNewGroup("a\nb", choices).error, /one line/)
  assert.equal(validateNewGroup("x".repeat(65), choices).ok, false)
  assert.equal(validateNewGroup("x".repeat(64), choices).ok, true)
  assert.match(validateNewGroup("digitalocean", choices).error, /already exists/, "metadata provider group")
  assert.match(validateNewGroup("vps", choices).error, /already exists/, "offline provider group")
  assert.ok(existingGroups(state.spaces, state.groups).some((g) => g.id === "rex.offline" && g.label === "Offline"))
  const idConflict = [{ id: "local.A.B", label: "Something else", kind: "group" }]
  assert.deepEqual(validateNewGroup("A.B", idConflict), { ok: true, id: "local.A.B-2", name: "A.B", error: "" })

  // The shared mutation guard allows local -> local only, and needs the row to
  // know a space is provider-owned (string-only calls still refuse remote
  // destinations).
  assert.equal(canMoveSpaceToGroup(row("s1"), "local.tokenization"), true)
  assert.equal(canMoveSpaceToGroup(row("s1"), "Presales"), true)
  assert.equal(canMoveSpaceToGroup(row("s1"), "local.New"), true)
  assert.equal(canMoveSpaceToGroup(row("s1"), ""), false, "no-op in the same group")
  assert.equal(canMoveSpaceToGroup(row("s1"), "rex.digitalocean"), false)
  assert.equal(canMoveSpaceToGroup(row("s2"), "Presales"), false)
  assert.equal(canMoveSpaceToGroup({ id: "s12", label: "misplaced", meta: { group: "Presales", "herdr.machine": "vps" } }, "local.IDV"), false)
  assert.equal(canMoveSpaceToGroup(row("home"), "Presales"), false)

  assert.deepEqual(groupMoveCommand("s1", "local.tokenization"), ["space", "meta", "set", "-s", "s1", "group", "local.tokenization"])
  assert.deepEqual(groupMoveCommand("s1", "  Presales  "), ["space", "meta", "set", "-s", "s1", "group", "Presales"])
  assert.deepEqual(groupMoveCommand("s1", ""), ["space", "meta", "rm", "-s", "s1", "group"])
  assert.deepEqual(groupMoveCommand("s1", "rex.digitalocean"), [], "no provider destination")
  assert.deepEqual(groupMoveCommand("s1", "herdr.vps"), [], "no missing-provider destination")
  assert.deepEqual(groupMoveCommand(row("s1"), "Presales"), ["space", "meta", "set", "-s", "s1", "group", "Presales"])
  assert.deepEqual(groupMoveCommand(row("s5"), ""), ["space", "meta", "rm", "-s", "s5", "group"])
  assert.deepEqual(groupMoveCommand(row("s1"), ""), [], "no-op already in This computer")
  assert.deepEqual(groupMoveCommand(row("s4"), "local.tokenization"), [], "no-op in the same group")
  assert.deepEqual(groupMoveCommand(row("s2"), ""), [], "provider space can't leave its host")
  assert.deepEqual(groupMoveCommand(row("s2"), "rex.digitalocean"), [], "nor move to another host")
  assert.deepEqual(groupMoveCommand(row("s2"), "local.New"), [], "nor enter a local group")
  assert.deepEqual(groupMoveCommand({ id: "s12", label: "misplaced", meta: { group: "Presales", "herdr.machine": "vps" } }, "local.IDV"), [])
  assert.deepEqual(groupMoveCommand("home", "Presales"), [])
  assert.deepEqual(groupMoveCommand("", "Presales"), [])
})

test("renames local groups with persistent display names without touching membership", () => {
  const state = parseState(line([
    { id: "home", label: "home" },
    { id: "s1", label: "idv", meta: { group: "local.IDV" } },
    { id: "s2", label: "presales", meta: { group: "Presales" } },
    { id: "s3", label: "token", meta: { group: "local.tokenization", "rex.session": "local" } },
    { id: "s4", label: "api", meta: { group: "rex.hal-1" } },
    { id: "s5", label: "orphan", meta: { group: "rex.old-box" } },
  ], {
    groups: [
      { id: "local.tokenization", label: "Tokenization", online: null, new_command: ["bash", "-eo", "pipefail", "-c", "space new --silent --json"], actions: [{ label: "Token settings", command: ["token", "settings"] }] },
      { id: "rex.hal-1", label: "HAL-1", online: true, new_command: ["/bin/space-rex", "new", "hal-1"], actions: [{ label: "Remove host", command: ["/bin/space-rex", "host", "rm", "hal-1"] }] },
      { id: "rex.offline", label: "Offline", online: false, new_command: [] },
    ],
  }))
  const row = (id) => state.spaces.find((r) => r.id === id)
  const names = parseGroupNames(JSON.stringify({
    "Presales": "Sales",
    "local.IDV": "Identity",
    "local.tokenization": "Tokens",
    "rex.hal-1": "Should be ignored",
    "": "This computer renamed",
    "  ": "blank",
  }))
  assert.deepEqual(names, { "Presales": "Sales", "local.IDV": "Identity", "local.tokenization": "Tokens" }, "only local nonempty groups persist")
  assert.deepEqual(parseGroupNames("not json"), {})
  assert.deepEqual(parseGroupNames("[]"), {})
  assert.deepEqual(parseGroupNames('{"local.X":3,"local.Y":""}'), {})
  assert.deepEqual(parseGroupNames(formatGroupNames(names)), names)
  assert.equal(formatGroupNames({ "rex.hal-1": "Nope", "": "No" }), "")
  assert.equal(formatGroupNames(names), JSON.stringify({ "Presales": "Sales", "local.IDV": "Identity", "local.tokenization": "Tokens" }), "sorted by id")

  // Labels are keyed by stable id; This computer and provider labels stay as they are.
  assert.equal(canRenameGroup("Presales"), true)
  assert.equal(canRenameGroup("local.IDV"), true)
  assert.equal(canRenameGroup("local.tokenization"), true)
  assert.equal(canRenameGroup(""), false)
  assert.equal(canRenameGroup("rex.hal-1"), false)
  assert.equal(canRenameGroup("herdr.vps"), false)
  assert.equal(groupDefaultLabel("local.tokenization", state.groups), "Tokenization")
  assert.equal(groupDefaultLabel("Presales", state.groups), "Presales")
  assert.equal(groupDefaultLabel("local.tokenization", []), "tokenization")
  assert.equal(groupLabel("Presales", state.groups, names), "Sales")
  assert.equal(groupLabel("local.IDV", state.groups, names), "Identity")
  assert.equal(groupLabel("local.tokenization", state.groups, names), "Tokens")
  assert.equal(groupLabel("", state.groups, { "": "Nope" }), "This computer")
  assert.equal(groupLabel("rex.hal-1", state.groups, { "rex.hal-1": "Nope" }), "HAL-1")

  // Sidebar headers, membership, order, folding and `+` commands are unchanged apart from the label.
  const before = sidebarItems(state.spaces, state.groups, [], "", {})
  const after = sidebarItems(state.spaces, state.groups, [], "", names)
  assert.deepEqual(after.map((item) => item.key), before.map((item) => item.key))
  assert.deepEqual(sidebarSpaces(after).map((r) => r.id), ["home", "s1", "s2", "s3", "s4", "s5"])
  assert.equal(after.find((x) => x.id === "local.IDV").label, "Identity")
  assert.equal(after.find((x) => x.id === "Presales").label, "Sales")
  assert.equal(after.find((x) => x.id === "local.tokenization").label, "Tokens")
  assert.equal(after.find((x) => x.id === "rex.hal-1").label, "HAL-1", "remote labels aren't overridden")
  const foldedBefore = sidebarItems(state.spaces, state.groups, ["local.IDV", "rex.hal-1"], "", {})
  const foldedAfter = sidebarItems(state.spaces, state.groups, ["local.IDV", "rex.hal-1"], "", names)
  assert.deepEqual(foldedAfter.map((item) => item.key), foldedBefore.map((item) => item.key))
  assert.equal(foldedAfter.some((x) => x.kind === "space" && x.row.id === "s1"), false, "still folded")
  const tokenGroup = after.find((x) => x.id === "local.tokenization")
  assert.deepEqual(canCreateInGroup(tokenGroup), true)
  assert.deepEqual(groupCreatePlan(tokenGroup), {
    kind: "command",
    argv: ["bash", "-eo", "pipefail", "-c", "space new --silent --json"],
    group: "local.tokenization",
  })
  assert.deepEqual(groupCreatePlan(after.find((x) => x.id === "Presales")), {
    kind: "compose",
    argv: ["space", "new", "--silent", "--json"],
    group: "Presales",
  }, "an unreported renamed group still creates a space in its own id")

  // Picker destinations and duplicate candidates use the display names; provider groups still stay out of local destinations.
  const choices = groupChoices(state.spaces, state.groups, "", names)
  assert.deepEqual(choices.map((c) => [c.id, c.label, c.enabled]), [
    ["", "This computer", false],
    ["local.tokenization", "Tokens", true],
    ["Presales", "Sales", true],
    ["local.IDV", "Identity", true],
    ["new", "New group…", true],
  ])
  assert.deepEqual(groupChoices(state.spaces, state.groups, "rex.hal-1", names).map((c) => [c.id, c.label]), [["rex.hal-1", "HAL-1"]])
  const existing = existingGroups(state.spaces, state.groups, names)
  assert.deepEqual(existing.map((g) => [g.id, g.label]), [
    ["", "This computer"],
    ["local.tokenization", "Tokens"],
    ["rex.hal-1", "HAL-1"],
    ["rex.offline", "Offline"],
    ["local.IDV", "Identity"],
    ["Presales", "Sales"],
    ["rex.old-box", "old-box"],
  ])

  assert.equal(groupExists("Presales", state.spaces, state.groups), true)
  assert.equal(groupExists("local.tokenization", state.spaces, state.groups), true)
  assert.equal(groupExists("rex.hal-1", state.spaces, state.groups), true, "reported remote exists")
  assert.equal(groupExists("local.Ghost", state.spaces, state.groups), false)
  assert.equal(groupExists("", state.spaces, state.groups), false)
  assert.equal(groupExists("rex.hal-1", state.spaces, []), true, "metadata row still exists")

  // Group menus: local groups get Rename group…, provider actions stay, This computer and provider groups can't rename.
  const renameAction = ["rename-group", "Rename group…"]
  assert.deepEqual(groupMenuActions(null, "Presales").map((a) => [a.id, a.label]), [renameAction])
  assert.deepEqual(groupMenuActions(state.groups[0], "local.tokenization").map((a) => [a.id, a.label]), [
    renameAction,
    ["group:0", "Token settings"],
  ])
  assert.deepEqual(groupMenuActions(state.groups[1], "rex.hal-1").map((a) => [a.id, a.label]), [
    ["group:0", "Remove host"],
  ])
  assert.deepEqual(groupMenuActions(null, "rex.hal-1"), [], "unreported remote has no menu and no rename")
  assert.deepEqual(groupMenuActions(null, ""), [], "This computer can't be renamed")
  assert.deepEqual(groupMenuActions({ id: "", actions: [] }, ""), [])

  // Rename validation: trim, one line, max 64, duplicates including hidden/remote groups.
  assert.deepEqual(validateRenameGroup("Presales", "  Sales  ", state.spaces, state.groups, names), {
    ok: true, id: "Presales", name: "Sales", unchanged: true, error: "",
  })
  assert.deepEqual(validateRenameGroup("Presales", "sales", state.spaces, state.groups, names), {
    ok: true, id: "Presales", name: "sales", unchanged: false, error: "",
  }, "case-only rename of the same group is allowed")
  assert.deepEqual(validateRenameGroup("Presales", "  Renewals  ", state.spaces, state.groups, names), {
    ok: true, id: "Presales", name: "Renewals", unchanged: false, error: "",
  })
  assert.match(validateRenameGroup("Presales", "", state.spaces, state.groups, names).error, /name/i)
  assert.match(validateRenameGroup("Presales", "   ", state.spaces, state.groups, names).error, /name/i)
  assert.match(validateRenameGroup("Presales", "a\nb", state.spaces, state.groups, names).error, /one line/)
  assert.equal(validateRenameGroup("Presales", "x".repeat(65), state.spaces, state.groups, names).ok, false)
  assert.equal(validateRenameGroup("Presales", "x".repeat(64), state.spaces, state.groups, names).ok, true)
  assert.match(validateRenameGroup("Presales", "tokens", state.spaces, state.groups, names).error, /already exists/, "renamed local group")
  assert.match(validateRenameGroup("Presales", "identity", state.spaces, state.groups, names).error, /already exists/)
  assert.match(validateRenameGroup("Presales", "this computer", state.spaces, state.groups, names).error, /already exists/)
  assert.match(validateRenameGroup("Presales", "hal-1", state.spaces, state.groups, names).error, /already exists/, "hidden remote group")
  assert.match(validateRenameGroup("Presales", "offline", state.spaces, state.groups, names).error, /already exists/, "offline provider group")
  assert.match(validateRenameGroup("Presales", "old-box", state.spaces, state.groups, names).error, /already exists/, "metadata-only remote group")
  assert.match(validateRenameGroup("", "Anything", state.spaces, state.groups, names).error, /local groups/)
  assert.match(validateRenameGroup("rex.hal-1", "Anything", state.spaces, state.groups, names).error, /local groups/)
  assert.match(validateRenameGroup("local.tokenization", "identity", state.spaces, state.groups, names).error, /already exists/)
  assert.match(validateRenameGroup("local.Ghost", "Anything", state.spaces, state.groups, names).error, /no longer exists/, "stale name doesn't make a group exist")
  const withoutPresales = state.spaces.filter((r) => r.id !== "s2")
  assert.match(validateRenameGroup("Presales", "Anything", withoutPresales, state.groups, names).error, /no longer exists/, "deleted group can't be renamed")
  assert.equal(validateRenameGroup("Presales", "Anything", withoutPresales, state.groups, names).ok, false)

  // A name freed by a rename is reusable without stealing the renamed group's id.
  const freed = validateNewGroup("Presales", choices, existing, names)
  assert.deepEqual(freed, { ok: true, id: "local.Presales", name: "Presales", error: "" }, "plain id was free")
  const tokenReuse = validateNewGroup("tokenization", choices, existing, names)
  assert.deepEqual(tokenReuse, { ok: true, id: "local.tokenization-2", name: "tokenization", error: "" })
  assert.deepEqual(validateNewGroup("Tokens", choices, existing, names).ok, false, "current display name still duplicates")
  assert.equal(uniqueNewGroupId("Team", ["local.Team", "local.Team-2"]), "local.Team-3")
  assert.match(validateNewGroup("tokens", choices, existing, names).error, /already exists/)
  assert.match(validateNewGroup("hal-1", choices, existing, names).error, /already exists/)
  assert.match(validateNewGroup("offline", choices, existing, names).error, /already exists/)

  // Stale display names for groups that no longer exist neither block names nor reserve ids.
  const stale = { ...names, "local.Ghost": "Old Ghost", "local.Gone": "Gone" }
  assert.deepEqual(validateNewGroup("Gone", choices, existing, stale), { ok: true, id: "local.Gone", name: "Gone", error: "" })
  assert.deepEqual(validateNewGroup("Old Ghost", choices, existing, stale), { ok: true, id: "local.Old Ghost", name: "Old Ghost", error: "" })
  const afterNew = existingGroups([
    ...state.spaces,
    { id: "s6", label: "new", meta: { group: tokenReuse.id } },
  ], state.groups, { ...names, [tokenReuse.id]: tokenReuse.name })
  assert.equal(afterNew.find((g) => g.id === "local.tokenization-2").label, "tokenization")

  // The state-file writer passes content as argv, never through shell interpolation.
  const dir = mkdtempSync(join(tmpdir(), "spaces-group-names-"))
  try {
    const file = join(dir, "nested", "group-names")
    const dangerous = "$(touch pwned); `touch pwned2`; echo \"x\" 'y'"
    const cmd = groupNamesWriteCommand(file, { "local.Evil": dangerous })
    assert.ok(cmd[2].includes("mktemp") && cmd[2].includes("mv"), "atomic temp-file write")
    assert.equal(cmd[2].includes(dangerous), false, "name text is data, never part of the script")
    execFileSync(cmd[0], cmd.slice(1), { cwd: dir })
    assert.equal(existsSync(join(dir, "pwned")), false)
    assert.equal(existsSync(join(dir, "pwned2")), false)
    assert.deepEqual(parseGroupNames(readFileSync(file, "utf8")), { "local.Evil": dangerous })
    assert.deepEqual(readdirSync(join(dir, "nested")), ["group-names"], "no temp file left behind")
    const remove = groupNamesWriteCommand(file, {})
    execFileSync(remove[0], remove.slice(1), { cwd: dir })
    assert.equal(existsSync(file), false)
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
})

test("creates spaces only in groups that can create one", () => {
  // Local groups: use a registered newCommand when present, else create a
  // local space and tag it with the local group's id.
  assert.equal(canCreateInGroup({ id: "", online: null, newCommand: ["space", "new"] }), true)
  assert.equal(canCreateInGroup({ id: "Presales", online: null, newCommand: [] }), true)
  assert.equal(canCreateInGroup({ id: "local.tokenization", online: null, newCommand: [] }), true)
  assert.equal(canCreateInGroup({ id: "rex.hal-1", online: true, newCommand: ["/bin/space-rex", "new", "hal-1"] }), true)
  assert.equal(canCreateInGroup({ id: "rex.hal-1", online: true, newCommand: [] }), false, "no local fallback for provider groups")
  assert.equal(canCreateInGroup({ id: "herdr.vps", online: null, newCommand: [] }), false, "missing/offline provider report")
  assert.equal(canCreateInGroup({ id: "rex.offline", online: false, newCommand: ["x"] }), false)
  assert.equal(canCreateInGroup(null), false)

  assert.deepEqual(groupCreatePlan({ id: "", newCommand: ["space", "new"], online: null }),
    { kind: "command", argv: ["space", "new"], group: "" })
  assert.deepEqual(groupCreatePlan({ id: "local.tokenization", newCommand: ["bash", "-c", "space new --silent --json"], online: null }),
    { kind: "command", argv: ["bash", "-c", "space new --silent --json"], group: "local.tokenization" })
  assert.deepEqual(groupCreatePlan({ id: "Presales", newCommand: [], online: null }),
    { kind: "compose", argv: ["space", "new", "--silent", "--json"], group: "Presales" })
  assert.deepEqual(groupCreatePlan({ id: "local.IDV", newCommand: [], online: null }),
    { kind: "compose", argv: ["space", "new", "--silent", "--json"], group: "local.IDV" })
  assert.deepEqual(groupCreatePlan({ id: "rex.hal-1", newCommand: ["/bin/space-rex", "new", "hal-1"], online: true }),
    { kind: "command", argv: ["/bin/space-rex", "new", "hal-1"], group: "rex.hal-1" })
  assert.deepEqual(groupCreatePlan({ group: "herdr.vps", newCommand: ["/bin/space-herdr", "new", "vps"], online: true }),
    { kind: "command", argv: ["/bin/space-herdr", "new", "vps"], group: "herdr.vps" })
  assert.equal(groupCreatePlan({ id: "rex.hal-1", newCommand: [], online: true }), null, "provider missing command: no local space")
  assert.equal(groupCreatePlan({ group: "herdr.vps", newCommand: [], online: null }), null, "unreported provider: no local space")
  assert.equal(groupCreatePlan({ id: "", group: "herdr.missing", newCommand: [] }), null, "group field resolved")
  assert.equal(groupCreatePlan({ id: "rex.offline", newCommand: ["x"], online: false }), null)
  assert.equal(createdSpaceId('{"version":1,"id":"s7","tab":"s7:1"}'), "s7")
  assert.equal(createdSpaceId("not json"), "")
  assert.equal(createdSpaceId('{"id":3}'), "")
})

test("drags only within the local/remote boundary and preserves remote reorder", () => {
  const state = parseState(line([
    { id: "home", label: "home", meta: {} },
    { id: "s1", label: "app", meta: {} },
    { id: "s4", label: "token", meta: { group: "local.tokenization" } },
    { id: "s5", label: "presales", meta: { group: "Presales" } },
    { id: "s2", label: "api", meta: { group: "rex.hal-1" } },
    { id: "s3", label: "worker", meta: { group: "rex.hal-1" } },
    { id: "s6", label: "root", meta: { group: "rex.digitalocean" } },
    { id: "s7", label: "other-root", meta: { group: "rex.digitalocean" } },
    { id: "s8", label: "vps", meta: { group: "herdr.vps" } },
  ], {
    groups: [
      { id: "rex.hal-1", label: "HAL-1", online: true, new_command: ["/bin/space-rex", "new", "hal-1"] },
      { id: "local.tokenization", label: "tokenization", online: null, new_command: ["space", "new"] },
      { id: "rex.digitalocean", label: "DigitalOcean", online: true, new_command: ["/bin/space-rex", "new", "digitalocean"] },
      { id: "herdr.vps", label: "VPS", online: false, new_command: ["/bin/space-herdr", "new", "vps"] },
    ],
  }))
  const items = sidebarItems(state.spaces, state.groups, [], "")
  const at = (key) => items.findIndex((item) => item.key === key)
  const groupDrop = (fromKey, overKey) => {
    const plan = groupDropTarget(items, at(fromKey), at(overKey))
    return [plan.action, plan.to, plan.over, plan.group]
  }
  assert.ok(at("group:rex.hal-1") >= 0)
  assert.ok(at("group:herdr.vps") >= 0)

  // Local -> local works across This computer, reported local.tokenization and
  // unprefixed Presales, including onto headers/empty rows and home.
  assert.deepEqual(groupDrop("space:home", "group:rex.hal-1"), ["none", -1, -1, ""])
  assert.deepEqual(groupDrop("space:s1", "group:local"), ["none", -1, -1, ""])
  assert.deepEqual(groupDrop("space:s1", "space:home"), ["none", -1, -1, ""])
  assert.deepEqual(groupDrop("space:s4", "space:home"), ["group", -1, at("space:home"), ""])
  assert.deepEqual(groupDrop("space:s1", "space:s1"), ["none", -1, -1, ""])
  assert.deepEqual(groupDrop("space:s1", "group:local.tokenization"), ["group", -1, at("group:local.tokenization"), "local.tokenization"])
  assert.deepEqual(groupDrop("space:s1", "space:s4"), ["group", -1, at("space:s4"), "local.tokenization"])
  assert.deepEqual(groupDrop("space:s1", "group:Presales"), ["group", -1, at("group:Presales"), "Presales"])
  assert.deepEqual(groupDrop("space:s1", "space:s5"), ["group", -1, at("space:s5"), "Presales"])
  assert.deepEqual(groupDrop("space:s4", "space:s5"), ["group", -1, at("space:s5"), "Presales"])

  // Local -> remote is refused in both directions and across hosts.
  assert.deepEqual(groupDrop("space:s1", "group:rex.hal-1"), ["none", -1, -1, ""])
  assert.deepEqual(groupDrop("space:s1", "space:s2"), ["none", -1, -1, ""])
  assert.deepEqual(groupDrop("space:s1", "group:rex.digitalocean"), ["none", -1, -1, ""])
  assert.deepEqual(groupDrop("space:s1", "space:s6"), ["none", -1, -1, ""])
  assert.deepEqual(groupDrop("space:s1", "group:herdr.vps"), ["none", -1, -1, ""])
  assert.deepEqual(groupDrop("space:s1", "space:s8"), ["none", -1, -1, ""])
  assert.deepEqual(groupDrop("space:s2", "group:local"), ["none", -1, -1, ""])
  assert.deepEqual(groupDrop("space:s2", "space:s1"), ["none", -1, -1, ""])
  assert.deepEqual(groupDrop("space:s2", "space:s4"), ["none", -1, -1, ""])
  assert.deepEqual(groupDrop("space:s2", "group:rex.digitalocean"), ["none", -1, -1, ""])
  assert.deepEqual(groupDrop("space:s2", "space:s6"), ["none", -1, -1, ""])
  assert.deepEqual(groupDrop("space:s2", "group:herdr.vps"), ["none", -1, -1, ""])
  assert.deepEqual(groupDrop("space:s2", "space:s8"), ["none", -1, -1, ""])

  // Same-group reorder works for local and registered/missing remote groups,
  // but not to that group's own header or across nested scopes.
  assert.deepEqual(groupDrop("space:s2", "group:rex.hal-1"), ["none", -1, -1, ""])
  assert.deepEqual(groupDrop("space:s2", "space:s3"), ["reorder", at("space:s3"), at("space:s3"), "rex.hal-1"])
  assert.deepEqual(groupDrop("space:s3", "space:s2"), ["reorder", at("space:s2"), at("space:s2"), "rex.hal-1"])
  assert.deepEqual(groupDrop("space:s6", "space:s7"), ["reorder", at("space:s7"), at("space:s7"), "rex.digitalocean"])
  assert.deepEqual(groupDrop("space:s1", "space:s4"), ["group", -1, at("space:s4"), "local.tokenization"])

  // A collapsed local group still accepts a local space; a collapsed remote
  // group doesn't take a local space.
  const folded = sidebarItems(state.spaces, state.groups, ["local.tokenization", "rex.hal-1"], "")
  const foldedAt = (key) => folded.findIndex((item) => item.key === key)
  assert.equal(folded.some((item) => item.key === "space:s4"), false, "collapsed group hides members")
  assert.equal(folded.some((item) => item.key === "space:s2"), false, "collapsed remote hides members")
  const localFold = groupDropTarget(folded, foldedAt("space:s1"), foldedAt("group:local.tokenization"))
  assert.deepEqual([localFold.action, localFold.group], ["group", "local.tokenization"])
  const remoteFold = groupDropTarget(folded, foldedAt("space:s1"), foldedAt("group:rex.hal-1"))
  assert.equal(remoteFold.action, "none")
  // A remote space can still reorder within its own (uncollapsed) group.
  const expanded = groupDropTarget(items, at("space:s2"), at("space:s3"))
  assert.equal(expanded.action, "reorder")

  // Nesting still bounds same-group drags to siblings; another local group
  // can take a nested local space, but a remote group can't.
  const nested = sidebarItems([
    { id: "home", label: "home", meta: {}, parent: "" },
    { id: "p1", label: "p1", meta: {}, parent: "" },
    { id: "c1", label: "c1", meta: {}, parent: "p1" },
    { id: "c2", label: "c2", meta: {}, parent: "p1" },
    { id: "p3", label: "presales", meta: { group: "Presales" }, parent: "" },
    { id: "p2", label: "p2", meta: { group: "rex.hal-1" }, parent: "" },
  ], state.groups, [], "")
  const nestedAt = (key) => nested.findIndex((item) => item.key === key)
  const nestedPlan = (fromKey, overKey) => groupDropTarget(nested, nestedAt(fromKey), nestedAt(overKey))
  assert.equal(nestedPlan("space:c1", "space:c2").action, "reorder")
  assert.equal(nestedPlan("space:c1", "space:c2").to, nestedAt("space:c2"))
  assert.equal(nestedPlan("space:c1", "space:p1").action, "none")
  assert.equal(nestedPlan("space:p1", "space:c1").action, "none", "stays before its own children")
  assert.deepEqual(
    [nestedPlan("space:c1", "space:p3").action, nestedPlan("space:c1", "space:p3").group],
    ["group", "Presales"],
  )
  assert.equal(nestedPlan("space:c1", "group:rex.hal-1").action, "none")

  // A local-looking header whose space is actually provider-owned (remote
  // metadata, missing provider) isn't a local drop target.
  const stray = sidebarItems([
    { id: "home", label: "home", meta: {} },
    { id: "s1", label: "app", meta: {} },
    { id: "r1", label: "stray", meta: { group: "Presales", "herdr.machine": "vps" } },
  ], state.groups, [], "")
  const strayAt = (key) => stray.findIndex((item) => item.key === key)
  assert.equal(groupDropTarget(stray, strayAt("space:s1"), strayAt("group:Presales")).action, "none")
})

test("sends tabs and windows only within the same host", () => {
  const rows = rowsOf([
    { id: "home", label: "home" },
    { id: "local", label: "local" },
    { id: "token", label: "token", meta: { group: "local.tokenization", "rex.session": "local" } },
    { id: "presales", label: "presales", meta: { group: "Presales" } },
    { id: "rex-a", label: "rex-a", meta: { group: "rex.hal-1", "rex.host": "hal-1" } },
    { id: "rex-a2", label: "rex-a2", meta: { group: "rex.hal-1" } },
    { id: "rex-d", label: "rex-d", meta: { group: "rex.digitalocean" } },
    { id: "rex-d2", label: "rex-d2", meta: { group: "rex.digitalocean" } },
    { id: "herdr", label: "herdr", meta: { group: "herdr.vps", "herdr.machine": "vps" } },
    { id: "stray", label: "stray", meta: { "rex.host": "digitalocean" } },
  ])
  const at = (id) => rows.find((r) => r.id === id)

  // Local-to-local works across This computer and local groups; local Rex
  // sessions stay local.
  for (const to of ["home", "local", "token", "presales"]) {
    assert.equal(canSendBetween(at("local"), at(to)), to === "local" ? false : true, "local -> " + to)
  }
  assert.equal(canSendBetween(at("token"), at("presales")), true)
  // Remote spaces only send to the same host.
  assert.equal(canSendBetween(at("rex-d"), at("rex-d2")), true, "same remote host")
  assert.equal(canSendBetween(at("rex-a"), at("rex-a2")), true)
  assert.equal(canSendBetween(at("rex-d"), at("stray")), true, "metadata-only same host")
  assert.equal(canSendBetween(at("rex-d"), at("rex-a")), false, "different remote hosts")
  assert.equal(canSendBetween(at("rex-d"), at("herdr")), false, "different providers/hosts")
  assert.equal(canSendBetween(at("rex-d"), at("home")), false, "remote -> local")
  assert.equal(canSendBetween(at("local"), at("rex-d")), false, "local -> remote")
  assert.equal(canSendBetween(at("rex-d"), at("rex-d")), false, "same space")

  // Move picker destinations for a local space exclude every remote space;
  // for a remote space they include only its own host.
  assert.deepEqual(sendTargets(rows, "local").map((r) => r.id), ["home", "token", "presales"])
  assert.deepEqual(sendTargets(rows, "token").map((r) => r.id), ["home", "local", "presales"])
  assert.deepEqual(sendTargets(rows, "rex-d").map((r) => r.id), ["rex-d2", "stray"])
  assert.deepEqual(sendTargets(rows, "rex-a").map((r) => r.id), ["rex-a2"])
  assert.deepEqual(sendTargets(rows, "herdr"), [])
  assert.deepEqual(sendTargets(rows, "missing"), [])
})

test("adds hosts through the providers that offer it", () => {
  const state = parseState(JSON.stringify({ version: 2, space: "0.1.0", monitors: [], spaces: [], providers: [
    { id: "a", label: "", hosts: { add: [] } },
    {
      id: "rex",
      label: "Rex",
      hosts: {
        add: ["/bin/space-rex", "host", "add", "--check"],
        discover: ["/bin/space-rex", "host", "discover"],
        // Unknown fields, such as interface text, are left out.
        placeholder: "user@host",
      },
    },
    { hosts: { add: ["x"] } },
  ] }))
  assert.deepEqual(state.providers, [{
    id: "rex",
    label: "Rex",
    hosts: {
      add: ["/bin/space-rex", "host", "add", "--check"],
      discover: ["/bin/space-rex", "host", "discover"],
    },
  }])
  assert.deepEqual(hostProviders(state).map((p) => p.id), ["rex"])
  assert.deepEqual(hostProviders(EMPTY), [])
  assert.deepEqual(parseState(JSON.stringify({ version: 2, monitors: [], spaces: [] })).providers, [])

  assert.deepEqual(parseDiscoveredHosts(JSON.stringify([
    { name: "example.com", target: "example.com", detail: "git@example.com" },
    { name: "nas", detail: "nas.local:2222" },
    { name: "vps" },
    { detail: "nobody" },
  ])), [
    { name: "example.com", target: "example.com", detail: "git@example.com" },
    { name: "nas", target: "nas", detail: "nas.local:2222" },
    { name: "vps", target: "vps", detail: "" },
  ])
  assert.deepEqual(parseDiscoveredHosts("not json"), [])

  assert.equal(addedName("vps\n"), "vps")
  assert.equal(addedName("note\n nas.local \n\n"), "nas.local")
  assert.equal(addedName(""), "")

  const cmd = ["/usr/bin/space-rex", "host", "add", "--check"]
  assert.equal(addFailure("warning\nspace-rex: Rex isn't running on vps. Run `rex server install` there.\n", cmd),
    "Rex isn't running on vps. Run `rex server install` there.")
  assert.equal(addFailure("", cmd), "Couldn't add it.")
  assert.equal(suggestedCommand("Run `ssh -p 2222 me@nas` in a terminal, then `x`."), "ssh -p 2222 me@nas")
  assert.equal(suggestedCommand("Couldn't reach vps."), "")
})

test("parses custom menu entries and inserts them before Close", () => {
  const state = parseState(line([
    { id: "home", label: "home", windows: 1 },
    { id: "s1", label: "app", windows: 2 },
    { id: "s2", label: "feat", windows: 1, meta: { worktree: true, group: "herdr.hal-1", "herdr.machine": "hal-1", git: { branch: "feat", dirty: false } } },
  ], {
    menu: {
      space: [
        { label: "Open folder", icon: "󰉋", when: "!meta.group" },
        { label: "New worktree" },
        { label: "Remove worktree", when: "meta.worktree" },
        { label: "" },
      ],
      tab: [
        { label: "Open terminal here", when: "!meta.group" },
        { label: "Always" },
      ],
    },
  }))
  assert.deepEqual(state.menu, {
    space: [
      { index: 0, label: "Open folder", icon: "󰉋", when: "!meta.group" },
      { index: 1, label: "New worktree", icon: "", when: "" },
      { index: 2, label: "Remove worktree", icon: "", when: "meta.worktree" },
    ],
    tab: [
      { index: 0, label: "Open terminal here", icon: "", when: "!meta.group" },
      { index: 1, label: "Always", icon: "", when: "" },
    ],
  })
  assert.deepEqual(parseState(line([])).menu, { space: [], tab: [] })

  assert.deepEqual(rowActions(state.spaces[0], state.menu.space), [], "home keeps having no menu")

  // Local non-worktree space: sees Open folder (0) and New worktree (1), not Remove worktree (2).
  const spaceMenu = rowActions(state.spaces[1], state.menu.space)
  assert.deepEqual(spaceMenu.map((a) => a.id), ["rename", "icon", "move-group", "custom:0", "custom:1", "close"])
  assert.equal(spaceMenu[3].label, "Open folder")
  assert.equal(spaceMenu[3].icon, "󰉋")
  assert.equal(spaceMenu[3].separatorBefore, false)
  assert.equal(spaceMenu[4].label, "New worktree")
  assert.equal(spaceMenu[4].icon, "")
  assert.equal(spaceMenu[5].separatorBefore, true)

  // Remote worktree space: skips Open folder (0), keeps original indices 1 and 2 for New/Remove worktree, and has no Move to group.
  const wtMenu = rowActions(state.spaces[2], state.menu.space)
  assert.deepEqual(wtMenu.map((a) => a.id), ["rename", "icon", "custom:1", "custom:2", "close"])
  assert.equal(wtMenu[3].label, "Remove worktree")

  // matchesWhen: truthiness, negation, literal dotted keys, nested paths, and exact string match.
  const meta = state.spaces[2].meta
  assert.equal(matchesWhen("", meta), true)
  assert.equal(matchesWhen("meta.worktree", meta), true)
  assert.equal(matchesWhen("!meta.worktree", meta), false)
  assert.equal(matchesWhen("meta.herdr.machine", meta), true)
  assert.equal(matchesWhen("meta.herdr.machine=hal-1", meta), true)
  assert.equal(matchesWhen("meta.herdr.machine=vps", meta), false)
  assert.equal(matchesWhen("!meta.herdr.machine=vps", meta), true)
  assert.equal(matchesWhen("meta.git", meta), true)
  assert.equal(matchesWhen("meta.git.branch=feat", meta), true)
  assert.equal(matchesWhen("meta.git.dirty", meta), false)
  assert.equal(matchesWhen("invalid", meta), false)

  const monitor = state.monitors[0]
  const tabMenu = tabActions(monitor.tabs[0], monitor, true, state.menu.tab, state.spaces[1].meta)
  assert.deepEqual(tabMenu.map((a) => a.id), ["rename-tab", "move-tab", "custom:0", "custom:1", "close-tab"])
  assert.equal(tabMenu[2].label, "Open terminal here")
  assert.equal(tabMenu[2].separatorBefore, false)
  assert.equal(tabMenu[4].separatorBefore, true)

  const remoteTabMenu = tabActions(monitor.tabs[0], monitor, true, state.menu.tab, state.spaces[2].meta)
  assert.deepEqual(remoteTabMenu.map((a) => a.id), ["rename-tab", "move-tab", "custom:1", "close-tab"])

  const skipped = parseState(line([{ id: "s1", label: "app", windows: 1 }], {
    menu: { space: [{ label: "" }, { label: "After blank" }] },
  }))
  assert.equal(rowActions(skipped.spaces[0], skipped.menu.space)[3].id, "custom:1")
})

test("nests spaces one level, and drags them as Spaces orders them", () => {
  const row = (id, parent = "") => ({ id, label: id, meta: {}, parent })
  // As `space watch` prints them: p1 with c1 and c2 under it, then p2 with d1.
  const rows = [row("home"), row("p1"), row("c1", "p1"), row("c2", "p1"), row("p2"), row("d1", "p2"), row("p3")]
  assert.equal(parseState(line(rows.map((r) => ({ id: r.id, parent: r.parent || undefined }))))
    .spaces.map((r) => r.parent).join(","), ",,p1,p1,,p2,")

  const items = sidebarItems(rows, [], [], "")
  assert.deepEqual(items.map((i) => [i.row.id, i.parent, i.depth]), [
    ["home", "", 0], ["p1", "", 0], ["c1", "p1", 1], ["c2", "p1", 1], ["p2", "", 0], ["d1", "p2", 1], ["p3", "", 0],
  ])
  assert.deepEqual(sidebarItems(rows, [], [], "c").map((i) => i.depth), [0, 0], "a search's results aren't nested")

  // A nested space drags among its parent's others; one at the top, among all.
  assert.deepEqual(groupDragBounds(items, 2), { min: 2, max: 3 })
  assert.deepEqual(groupDragBounds(items, 5), { min: 5, max: 5 })
  assert.deepEqual(groupDragBounds(items, 1), { min: 1, max: 6 })

  // One at the top drops past whole spaces with what's under them.
  assert.equal(snapDrop(items, 1, 2), 1, "down onto own child c1: stays put")
  assert.equal(snapDrop(items, 1, 3), 1, "down onto own child c2: stays put")
  assert.equal(snapDrop(items, 1, 5), 5, "down onto d1: after p2's")
  assert.equal(snapDrop(items, 1, 4), 5, "down onto p2: after p2's too")
  assert.equal(snapDrop(items, 6, 3), 1, "up onto c2: before p1")
  assert.equal(snapDrop(items, 6, 4), 4, "up onto p2: before it")
  assert.equal(snapDrop(items, 2, 3), 3, "a nested one isn't snapped")

  // And the list shows at once what `space reorder` will make of it.
  const ids = (list) => list.map((r) => r.id)
  assert.deepEqual(ids(moveSpace(rows, 1, 5)), ["home", "p2", "d1", "p1", "c1", "c2", "p3"])
  assert.deepEqual(ids(moveSpace(rows, 6, 1)), ["home", "p3", "p1", "c1", "c2", "p2", "d1"])
  assert.deepEqual(ids(moveSpace(rows, 4, 6)), ["home", "p1", "c1", "c2", "p3", "p2", "d1"])
  assert.deepEqual(ids(moveSpace(rows, 2, 3)), ["home", "p1", "c2", "c1", "p2", "d1", "p3"])
  assert.deepEqual(ids(moveSpace(rows, 3, 2)), ["home", "p1", "c2", "c1", "p2", "d1", "p3"])
})

// A ListModel as syncModel uses it, which counts what it was asked to do.
const fakeModel = (entries = []) => {
  const rows = entries.map((e) => ({ ...e }))
  const ops = { insert: 0, remove: 0, move: 0, set: 0 }
  return {
    rows, ops,
    get count() { return rows.length },
    get: (i) => rows[i],
    insert: (i, e) => { ops.insert++; rows.splice(i, 0, { ...e }) },
    remove: (i, n) => { ops.remove++; rows.splice(i, n) },
    move: (from, to, n) => { ops.move++; rows.splice(to, 0, ...rows.splice(from, n)) },
    setProperty: (i, k, v) => { ops.set++; rows[i] = { ...rows[i], [k]: v } },
  }
}
const synced = (items, model = fakeModel()) => { syncModel(model, items); return model }
const shown = (model) => model.rows.map((r) => [r.key, JSON.parse(r.json)])

test("gives each item a key no other has", () => {
  assert.deepEqual(itemKeys([{ key: "a" }, { key: "b" }, { key: "a" }, {}, null]), ["a", "b", "a#1", "#3", "#4"])
  assert.deepEqual(itemKeys(null), [])
})

test("fills an empty model with the items", () => {
  const items = [{ key: "group:local", kind: "group" }, { key: "space:s1", row: { id: "s1" } }]
  assert.deepEqual(shown(synced(items)), items.map((item) => [item.key, item]))
})

test("updates only the rows that changed, keeping every row", () => {
  const before = [{ key: "space:s1", row: { title: "⠋ x" } }, { key: "space:s2", row: { title: "y" } }]
  const model = synced(before)
  model.ops.insert = 0
  const after = [{ key: "space:s1", row: { title: "⠙ x" } }, { key: "space:s2", row: { title: "y" } }]
  synced(after, model)
  assert.deepEqual(model.ops, { insert: 0, remove: 0, move: 0, set: 1 })
  assert.deepEqual(shown(model), after.map((item) => [item.key, item]))
})

test("leaves the model as it is when nothing changed", () => {
  const items = [{ key: "a", n: 1 }, { key: "b", n: 2 }]
  const model = synced(items)
  model.ops.insert = 0
  synced(JSON.parse(JSON.stringify(items)), model)
  assert.deepEqual(model.ops, { insert: 0, remove: 0, move: 0, set: 0 })
})

test("moves, removes and inserts rows to match a new order", () => {
  const key = (k) => ({ key: k })
  const model = synced(["a", "b", "c", "d"].map(key))
  model.ops.insert = 0
  synced(["d", "a", "e", "c"].map(key), model)
  assert.deepEqual(model.rows.map((r) => r.key), ["d", "a", "e", "c"])
  assert.deepEqual(model.ops, { insert: 1, remove: 1, move: 1, set: 0 })
  synced([], model)
  assert.equal(model.count, 0)
})
