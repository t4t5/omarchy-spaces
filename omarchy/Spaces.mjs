// The plugin's logic, kept out of QML so Node can test it. Everything the bar
// and the sidebar show of the spaces comes from one line of `space watch`.

// The version of its lines this reads (src/view.rs).
const VERSION = 2

const LOCAL_GROUP_ICON = "\u{f0379}" // nf-md-monitor
const REMOTE_GROUP_ICON = "\u{f048b}" // nf-md-server_outline

// Before there is any.
export const EMPTY = { space: "", focused: "", monitors: [], spaces: [], groups: [], providers: [], menu: { space: [], tab: [] } }
const NO_MONITOR = { name: "", space: "", tab: "", refresh: 0, tiled: false, tabs: [] }

// A line of `space watch`, or throws with a readable message:
//   space:    `space`'s version (`Cargo.toml`), "" if omitted
//   focused:  the monitor you are on, by name
//   monitors: [{ name, space, tab, refresh, tiled, tabs }], the space and tab
//             each shows, by their ids (tab "" on a workspace without a
//             number), and the tabs its bar does: [{ id, slot, label, named,
//             status, windows, active }], slot 0 for no number
//   spaces:   the rows, in the sidebar's order
export function parseState(text) {
  let state
  try {
    state = JSON.parse(String(text || ""))
  } catch (e) {
    throw new Error("space watch printed something unexpected")
  }
  if (!state || typeof state !== "object" || !Array.isArray(state.monitors) || !Array.isArray(state.spaces)) {
    // A list is what it printed before it had a version.
    if (Array.isArray(state)) throw versionError("The space command is older than the plugin: install it again")
    throw new Error("space watch printed something unexpected")
  }
  if (state.version !== VERSION) {
    throw versionError("The space command and the plugin are of different versions: run install.sh or update both")
  }
  return {
    space: typeof state.space === "string" ? state.space : "",
    focused: typeof state.focused === "string" ? state.focused : "",
    monitors: state.monitors
      .filter((monitor) => monitor && typeof monitor.name === "string" && typeof monitor.space === "string")
      .map((monitor) => ({
        name: monitor.name,
        space: monitor.space,
        tab: typeof monitor.tab === "string" ? monitor.tab : "",
        refresh: number(monitor.refresh),
        tiled: monitor.tiled === true,
        tabs: (Array.isArray(monitor.tabs) ? monitor.tabs : [])
          .filter((tab) => tab && typeof tab.id === "string" && tab.id !== "")
          .map((tab) => ({
            id: tab.id,
            slot: number(tab.slot),
            label: typeof tab.label === "string" ? tab.label : "",
            named: tab.named === true,
            status: status(tab.status),
            windows: number(tab.windows),
            apps: apps(tab.apps),
            active: tab.active === true,
          })),
      })),
    spaces: state.spaces
      .filter((row) => row && typeof row.id === "string" && row.id !== "")
      .map((row) => ({
        id: row.id,
        label: typeof row.label === "string" && row.label ? row.label : row.id,
        named: row.named === true,
        icon: typeof row.icon === "string" ? row.icon : "",
        folder: typeof row.folder === "string" ? row.folder : "",
        meta: plainObject(row.meta),
        parent: typeof row.parent === "string" ? row.parent : "",
        active: row.active === true,
        windows: typeof row.windows === "number" ? row.windows : -1,
        leftAt: number(row.left_at),
        status: status(row.status),
        terminals: parseTerminals(row.terminals),
      })),
    groups: parseGroups(state.groups),
    providers: parseProviders(state.providers),
    menu: parseMenu(state.menu),
  }
}

function parseMenu(menu) {
  const items = (list) => {
    if (!Array.isArray(list)) return []
    const out = []
    for (let i = 0; i < list.length; i++) {
      const item = list[i]
      if (!item || typeof item.label !== "string" || item.label === "") continue
      out.push({
        index: i,
        label: item.label,
        icon: typeof item.icon === "string" ? item.icon : "",
        when: typeof item.when === "string" ? item.when : "",
      })
    }
    return out
  }
  if (!menu || typeof menu !== "object") return { space: [], tab: [] }
  return { space: items(menu.space), tab: items(menu.tab) }
}

// The running providers that offer adding hosts, each needing at least a
// program in `hosts.add`.
function parseProviders(list) {
  if (!Array.isArray(list)) return []
  return list
    .filter((p) => p && typeof p.id === "string" && p.id !== "" && p.hosts && typeof p.hosts === "object" && Array.isArray(p.hosts.add))
    .map((p) => ({
      id: p.id,
      label: typeof p.label === "string" && p.label ? p.label : p.id,
      hosts: {
        add: p.hosts.add.map(String).filter(Boolean),
        discover: Array.isArray(p.hosts.discover) ? p.hosts.discover.map(String).filter(Boolean) : [],
      },
    }))
    .filter((p) => p.hosts.add.length > 0)
}

// The running providers that offer adding hosts, in id order.
export function hostProviders(state) {
  const providers = state && Array.isArray(state.providers) ? state.providers : []
  return providers.filter((p) => p && p.hosts && Array.isArray(p.hosts.add) && p.hosts.add.length > 0)
}

// The candidate hosts printed by a provider's `hosts.discover` command:
// `[{ name, target, detail }]`.
export function parseDiscoveredHosts(text) {
  let list
  try {
    list = JSON.parse(String(text || ""))
  } catch (e) {
    return []
  }
  if (!Array.isArray(list)) return []
  return list
    .filter((h) => h && typeof h.name === "string" && h.name !== "")
    .map((h) => ({
      name: h.name,
      target: typeof h.target === "string" && h.target ? h.target : h.name,
      detail: typeof h.detail === "string" ? h.detail : "",
    }))
}

// The name a host was added under: the last line its provider's add command
// printed, "" when it printed none. Its sidebar group is `groupId` of it.
export function addedName(stdout) {
  const lines = String(stdout || "").split("\n").map((l) => l.trim()).filter(Boolean)
  return lines.length > 0 ? lines[lines.length - 1] : ""
}

// What adding a machine failed with, from the add command's stderr: its last
// line, without the `<program>: ` errors start with.
export function addFailure(stderr, command) {
  const lines = String(stderr || "").split("\n").map((l) => l.trim()).filter(Boolean)
  const last = lines.length > 0 ? lines[lines.length - 1] : ""
  if (!last) return "Couldn't add it."
  const program = String((command && command[0]) || "").split("/").pop()
  return program && last.startsWith(program + ": ") ? last.slice(program.length + 2) : last
}

// The command a failure says to run (its first `code`), for its Copy button.
// "" when it says none.
export function suggestedCommand(message) {
  const found = /`([^`]+)`/.exec(String(message || ""))
  return found ? found[1] : ""
}

// The id of `provider`'s group `name`: `<provider>.<name>` (`rex.hal-1`), so
// two providers never share a group.
export function groupId(provider, name) {
  return provider && name ? provider + "." + name : ""
}

// The name in a group's id, after its provider's (`hal-1` in `rex.hal-1`).
export function groupName(id) {
  const value = String(id || "")
  const dot = value.indexOf(".")
  return dot > 0 && dot < value.length - 1 ? value.slice(dot + 1) : value
}

// A group id belonging to a session provider, or "" for a local group. Local
// groups are This computer (""), unprefixed groups such as `Presales`, and
// the reserved `local.*` namespace (`local.tokenization`, new local groups).
// Every other dotted id is a provider's `<provider>.<name>` (such as
// `rex.digitalocean` or `herdr.vps`), even when that provider isn't currently
// reporting or its group is offline.
export function groupProvider(id) {
  const value = String(id == null ? "" : id).trim()
  const dot = value.indexOf(".")
  if (dot <= 0) return ""
  const provider = value.slice(0, dot)
  return provider === "local" ? "" : provider
}

// Whether `id` is a local group (This computer, unprefixed, or `local.*`)
// rather than a provider-owned group.
export function isLocalGroup(id) {
  return groupProvider(id) === ""
}

// The provider that owns `row`, or "" for a space on this computer. The
// group id is the first source; when a provider space's group is missing or
// mislabelled, its remote host metadata (`rex.host`, `herdr.machine`) or
// `meta.exec` (`["space", "<provider>", "exec", "<host>"]`) still identifies
// it, even if the provider isn't running or reporting. `rex.session` alone
// is a local Rex session, so it does not make a space remote.
export function spaceProvider(row) {
  if (!row) return ""
  const group = spaceGroup(row)
  const fromGroup = groupProvider(group)
  if (fromGroup) return fromGroup
  const meta = plainObject(row.meta)
  const exec = toArray(meta.exec)
  if (exec.length >= 4 && String(exec[2]) === "exec") {
    const program = String(exec[0] || "").split("/").pop()
    const provider = String(exec[1] || "").trim()
    if (program === "space" && provider && provider !== "local") return provider
  }
  for (const key of Object.keys(meta)) {
    const dot = key.indexOf(".")
    if (dot <= 0) continue
    const provider = key.slice(0, dot)
    const leaf = key.slice(dot + 1)
    if (!provider || provider === "local") continue
    if (leaf !== "host" && leaf !== "machine") continue
    const value = typeof meta[key] === "string" ? meta[key].trim() : ""
    if (value) return provider
  }
  return ""
}

// Where `row` lives: "" for this computer or local groups, otherwise its
// provider group id (`rex.digitalocean`, `herdr.vps`). Uses the group when
// it's provider-owned, else reconstructs the host from provider metadata so
// missing/offline provider groups are still isolated.
export function spaceHost(row) {
  if (!row) return ""
  const group = spaceGroup(row)
  if (groupProvider(group)) return group
  const meta = plainObject(row.meta)
  const exec = toArray(meta.exec)
  if (exec.length >= 4 && String(exec[2]) === "exec") {
    const program = String(exec[0] || "").split("/").pop()
    const provider = String(exec[1] || "").trim()
    const host = String(exec[3] || "").trim()
    if (program === "space" && provider && provider !== "local" && host) return groupId(provider, host)
  }
  for (const key of Object.keys(meta)) {
    const dot = key.indexOf(".")
    if (dot <= 0) continue
    const provider = key.slice(0, dot)
    const leaf = key.slice(dot + 1)
    if (!provider || provider === "local") continue
    if (leaf !== "host" && leaf !== "machine") continue
    const host = typeof meta[key] === "string" ? meta[key].trim() : ""
    if (host) return groupId(provider, host)
  }
  return ""
}

// Whether `row` belongs to this computer (including local groups).
export function isLocalSpace(row) {
  return !!row && spaceHost(row) === ""
}

// Whether a space from `fromRow` can be moved to `toRow`: both must be on
// this computer (any local groups), or both on the same remote host. Never
// across the local/remote boundary or between different hosts.
export function canSendBetween(fromRow, toRow) {
  if (!fromRow || !toRow) return false
  if (fromRow.id === toRow.id) return false
  return spaceHost(fromRow) === spaceHost(toRow)
}

// The destinations for sending a tab or window from `sourceId`: other spaces
// on the same host as it (local-to-local, or the same remote host).
export function sendTargets(rows, sourceId) {
  const list = Array.isArray(rows) ? rows : []
  const from = list.find((row) => row && row.id === sourceId) || null
  if (!from) return []
  return list.filter((row) => row && row.id !== sourceId && canSendBetween(from, row))
}

function groupKey(group) {
  if (!group) return ""
  const id = typeof group.id === "string" ? group.id.trim() : ""
  if (id) return id
  return typeof group.group === "string" ? group.group.trim() : ""
}

// Whether a local space can be moved to `groupId` from the sidebar. Provider
// spaces stay in their host group, and local spaces only move among local
// groups.
export function canMoveSpaceToGroup(row, groupId) {
  if (!row || row.id === "home") return false
  const target = String(groupId == null ? "" : groupId).trim()
  if (spaceGroup(row) === target) return false
  return isLocalSpace(row) && isLocalGroup(target)
}

// A group id that may be renamed: a local group other than This computer.
// Provider-owned groups keep their provider's name, and This computer isn't a
// group of its own to name.
export function canRenameGroup(id) {
  const value = String(id == null ? "" : id).trim()
  return value !== "" && isLocalGroup(value)
}

// Whether group `id` currently exists: a provider reports it, or at least one
// space is in it. Stale entries in the display-name map do not make a group
// exist, and This computer ("") isn't a group of its own.
export function groupExists(id, rows, groups) {
  const key = String(id == null ? "" : id).trim()
  if (!key) return false
  const reported = toArray(groups)
  if (reported.some((g) => g && g.id === key)) return true
  const list = toArray(rows)
  return list.some((row) => spaceGroup(row) === key)
}

// The label a group has without a display-name override: its provider's
// reported label when there is one, else the name in its id.
export function groupDefaultLabel(id, groups) {
  const key = String(id == null ? "" : id).trim()
  if (!key) return "This computer"
  const reported = toArray(groups)
  const g = reported.find((item) => item && item.id === key)
  const label = g && typeof g.label === "string" ? g.label.trim() : ""
  return label || groupName(key)
}

// The label shown for a group: persistent display names override local
// groups only, keyed by the group's stable id. This computer and provider
// groups always use their own labels.
export function groupLabel(id, groups, names) {
  const key = String(id == null ? "" : id).trim()
  if (!key) return "This computer"
  if (!isLocalGroup(key)) return groupDefaultLabel(key, groups)
  const map = plainObject(names)
  const value = Object.prototype.hasOwnProperty.call(map, key) ? map[key] : null
  const custom = typeof value === "string" ? value.trim() : ""
  if (custom) return custom
  return groupDefaultLabel(key, groups)
}

// The label used when validating against an entry from groupChoices or
// existingGroups (already a plain choice object).
function choiceLabel(choice, names) {
  if (!choice) return ""
  const id = typeof choice.id === "string" ? choice.id.trim() : ""
  const label = String(choice.label == null ? "" : choice.label).trim()
  if (!canRenameGroup(id)) return label || (id ? groupName(id) : "This computer")
  const map = plainObject(names)
  const value = Object.prototype.hasOwnProperty.call(map, id) ? map[id] : null
  const custom = typeof value === "string" ? value.trim() : ""
  if (custom) return custom
  return label || groupName(id)
}

function cleanGroupName(name) {
  const text = String(name == null ? "" : name).trim()
  if (!text) return { text: "", error: "Enter a group name" }
  if (/[\u0000-\u001f\u007f-\u009f]/.test(text)) {
    return { text, error: "A group name has to fit on one line" }
  }
  if (Array.from(text).length > 64) {
    return { text, error: "That name is longer than 64 characters" }
  }
  return { text, error: "" }
}

// A new group's id from the name typed in the sidebar: trimmed and under
// `local.`, so it never shares an id with a provider's group or report file.
// The label shown is the part after the dot, exactly as typed.
export function newGroupId(name) {
  const trimmed = String(name == null ? "" : name).trim()
  return trimmed ? "local." + trimmed : ""
}

// The first free new-group id for `name`, keeping `local.<name>` when it is
// not taken and adding `-2`, `-3`, ... when another existing group (for example
// one renamed away from this name) still owns it. `taken` is an array or Set
// of existing group ids; stale display-name entries are intentionally ignored.
export function uniqueNewGroupId(name, taken) {
  const base = newGroupId(name)
  if (!base) return ""
  const used = new Set()
  if (taken instanceof Set) {
    for (const id of taken) used.add(String(id == null ? "" : id).trim())
  } else {
    for (const id of toArray(taken)) used.add(String(id == null ? "" : id).trim())
  }
  if (!used.has(base)) return base
  for (let n = 2; ; n++) {
    const candidate = base + "-" + n
    if (!used.has(candidate)) return candidate
  }
}

// Trims a group name and checks it can be a new group of its own: not empty,
// on one line, up to 64 characters, and no existing group has its name
// (ignoring case, using display-name overrides). `choices` are the offered
// destinations; pass `existing` (existingGroups) too so duplicates of
// provider groups that aren't destinations are still refused. `groupNames`
// maps local group ids to their persistent display names, so a name freed by
// a rename can be reused: if the old `local.<name>` id still belongs to the
// renamed group, the new group gets the next free id. Stale display-name
// entries for groups that no longer exist are deliberately not included in
// the taken ids: they don't reserve ids or block names, and reusing their id
// replaces or clears the stale name.
//
// Caller responsibility: when the returned `id` differs from
// `newGroupId(name)` (an alternate id such as `local.Name-2`), the caller MUST
// save `name` as the display name for `id` once the new group/space move has
// actually succeeded; otherwise the header shows the id-derived suffix. Don't
// persist that name before the move succeeds, or a failed move leaves a name
// for a group that was never created.
//
// Returns `{ ok, id, name, error }`.
export function validateNewGroup(name, choices, existing, groupNames) {
  const cleaned = cleanGroupName(name)
  const text = cleaned.text
  if (cleaned.error) return { ok: false, id: "", name: text, error: cleaned.error }
  const names = plainObject(groupNames)
  const lower = text.toLowerCase()
  const candidates = toArray(choices).concat(toArray(existing), toArray(choices && choices.existing))
  const found = candidates.find((choice) => {
    if (!choice || choice.kind === "new") return false
    return choiceLabel(choice, names).toLowerCase() === lower
  })
  if (found) {
    const label = choiceLabel(found, names)
    return { ok: false, id: "", name: text, error: "A group called “" + label + "” already exists" }
  }
  const taken = new Set()
  for (const choice of candidates) {
    if (!choice || choice.kind === "new") continue
    const id = typeof choice.id === "string" ? choice.id.trim() : ""
    if (id) taken.add(id)
  }
  const id = uniqueNewGroupId(text, taken)
  return { ok: true, id, name: text, error: "" }
}

// Checks a rename of local group `id` to `name`: the group must still exist,
// it must be a local nonempty group, the name is trimmed, one line, up to 64
// characters, and no other group (local, hidden or remote, including This
// computer) has its name ignoring case. The same group's own exact current
// name is `unchanged`; a case-only change is not a duplicate and saves the
// new casing. Returns `{ ok, id, name, unchanged, error }`.
export function validateRenameGroup(id, name, rows, groups, groupNames) {
  const key = String(id == null ? "" : id).trim()
  const cleaned = cleanGroupName(name)
  const text = cleaned.text
  if (!canRenameGroup(key)) {
    return { ok: false, id: key, name: text, unchanged: false, error: "Only local groups can be renamed" }
  }
  if (!groupExists(key, rows, groups)) {
    return { ok: false, id: key, name: text, unchanged: false, error: "That group no longer exists" }
  }
  if (cleaned.error) {
    return { ok: false, id: key, name: text, unchanged: false, error: cleaned.error }
  }
  const all = existingGroups(rows, groups, groupNames)
  const current = all.find((g) => g.id === key) || null
  if (!current) {
    return { ok: false, id: key, name: text, unchanged: false, error: "That group no longer exists" }
  }
  const currentLabel = current.label
  const unchanged = text === currentLabel
  if (!unchanged) {
    const lower = text.toLowerCase()
    const found = all.find((g) => g.id !== key && g.label.toLowerCase() === lower)
    if (found) {
      return {
        ok: false,
        id: key,
        name: text,
        unchanged: false,
        error: "A group called “" + found.label + "” already exists",
      }
    }
  }
  return { ok: true, id: key, name: text, unchanged, error: "" }
}

// Parses the sidebar's persistent group display names (`group-names`): a
// JSON object of local group id -> display name. Invalid entries, This
// computer and provider-owned groups are ignored so remote labels stay with
// their provider. Entries for groups that are temporarily or permanently gone
// are kept (no destructive pruning during startup/restore), so a restored
// group keeps its name; they are ignored for existence, duplicates and id
// reservation until a group with that id exists (or a new group reuses it and
// replaces/clears the entry).
export function parseGroupNames(text) {
  let data
  try {
    data = JSON.parse(String(text || ""))
  } catch (e) {
    return {}
  }
  if (!data || typeof data !== "object" || Array.isArray(data)) return {}
  const out = {}
  for (const key of Object.keys(data)) {
    const id = String(key == null ? "" : key).trim()
    if (!canRenameGroup(id)) continue
    const value = data[key]
    if (typeof value !== "string") continue
    const cleaned = cleanGroupName(value)
    if (cleaned.error) continue
    out[id] = cleaned.text
  }
  return out
}

// Formats persistent group display names for the `group-names` state file,
// sorted by id, or "" when there are none to keep.
export function formatGroupNames(names) {
  const map = plainObject(names)
  const out = {}
  for (const key of Object.keys(map).sort()) {
    const id = String(key == null ? "" : key).trim()
    if (!canRenameGroup(id)) continue
    const value = map[key]
    if (typeof value !== "string") continue
    const cleaned = cleanGroupName(value)
    if (cleaned.error) continue
    out[id] = cleaned.text
  }
  if (Object.keys(out).length === 0) return ""
  return JSON.stringify(out)
}

// The argv that atomically replaces the `group-names` state file, or removes
// it when empty. A temporary file in the same directory is written with
// mktemp, then renamed over the target with mv, so a crash or failed write
// never leaves half a file. The location and JSON text are passed as
// positional arguments to a fixed shell script, never interpolated into it,
// so group names and ids can contain any characters without being run by a
// shell.
export function groupNamesWriteCommand(file, names) {
  const path = String(file || "")
  if (!path) return []
  const encoded = formatGroupNames(names)
  if (!encoded) return ["rm", "-f", "--", path]
  const slash = path.lastIndexOf("/")
  const dir = slash > 0 ? path.slice(0, slash) : slash === 0 ? "/" : "."
  return [
    "sh",
    "-c",
    'set -e; mkdir -p -- "$1"; tmp=$(mktemp -- "$1/.group-names.XXXXXX"); trap \'rm -f -- "$tmp"\' EXIT; printf \'%s\\n\' "$2" > "$tmp"; mv -f -- "$tmp" "$3"',
    "sh",
    dir,
    encoded,
    path,
  ]
}

// Every group name a new group must not duplicate: This computer, reported
// groups (local and provider), and groups only spaces' metadata names. Local
// labels use persistent display names when present.
export function existingGroups(rows, groups, groupNames) {
  const list = Array.isArray(rows) ? rows : []
  const reported = Array.isArray(groups) ? groups : []
  const out = [{ id: "", label: "This computer", kind: "local" }]
  const seen = new Set([""])
  for (const g of reported) {
    if (!g || typeof g.id !== "string" || g.id === "" || seen.has(g.id)) continue
    seen.add(g.id)
    out.push({
      id: g.id,
      label: groupLabel(g.id, reported, groupNames),
      kind: "group",
    })
  }
  for (const row of list) {
    const id = spaceGroup(row)
    if (!id || seen.has(id)) continue
    seen.add(id)
    out.push({ id, label: groupLabel(id, reported, groupNames), kind: "group" })
  }
  return out
}

// The destinations offered when moving a space: for a local space, This
// computer, local groups providers report, local groups only spaces' metadata
// names (by id, as Spaces orders them), and New group…. Provider-owned groups
// (rex.*, herdr.*, …) are never local destinations, and a provider-owned space
// has no destinations. The space's current group is disabled. Local group
// labels use persistent display names when present.
export function groupChoices(rows, groups, current, groupNames) {
  const list = Array.isArray(rows) ? rows : []
  const reported = Array.isArray(groups) ? groups : []
  const cur = String(current == null ? "" : current).trim()
  if (groupProvider(cur)) {
    const g = reported.find((item) => item && item.id === cur) || null
    return [{
      id: cur,
      label: groupLabel(cur, reported, groupNames),
      icon: g && typeof g.icon === "string" && g.icon ? g.icon : REMOTE_GROUP_ICON,
      kind: "group",
      current: true,
      enabled: false,
    }]
  }
  const out = [{
    id: "",
    label: "This computer",
    icon: LOCAL_GROUP_ICON,
    kind: "local",
    current: cur === "",
    enabled: cur !== "",
  }]
  const seen = new Set([""])
  for (const g of reported) {
    if (!g || typeof g.id !== "string" || g.id === "" || seen.has(g.id)) continue
    if (!isLocalGroup(g.id)) continue
    seen.add(g.id)
    out.push({
      id: g.id,
      label: groupLabel(g.id, reported, groupNames),
      icon: typeof g.icon === "string" && g.icon ? g.icon : LOCAL_GROUP_ICON,
      kind: "group",
      current: g.id === cur,
      enabled: g.id !== cur,
    })
  }
  const extra = []
  for (const row of list) {
    const id = spaceGroup(row)
    if (!id || seen.has(id) || !isLocalGroup(id)) continue
    seen.add(id)
    extra.push({
      id,
      label: groupLabel(id, reported, groupNames),
      icon: LOCAL_GROUP_ICON,
      kind: "group",
      current: id === cur,
      enabled: id !== cur,
    })
  }
  extra.sort((a, b) => (a.id < b.id ? -1 : a.id > b.id ? 1 : 0))
  out.push(...extra)
  out.push({ id: "new", label: "New group…", icon: "\u{f0415}", kind: "new", current: false, enabled: true })
  // Duplicate names are still checked against provider groups that aren't
  // offered as destinations, without listing them in the picker.
  Object.defineProperty(out, "existing", {
    value: existingGroups(list, reported, groupNames),
    enumerable: false,
  })
  return out
}

// The argv that changes a space's visual group membership and nothing else:
// set `meta.group` for a group, or remove it for This computer. Other
// metadata (provider links and so on) is left alone. Pass the row as well (or
// instead of the id) to guard isolation: provider-owned spaces and provider
// destinations are refused there, just as in the picker and drag-and-drop.
export function groupMoveCommand(spaceId, groupId, row) {
  const source = spaceId && typeof spaceId === "object"
    ? spaceId
    : (row && typeof row === "object" ? row : null)
  const id = source ? String(source.id || "") : String(spaceId == null ? "" : spaceId)
  if (!id || id === "home") return []
  const group = String(groupId == null ? "" : groupId).trim()
  if (source) {
    if (!canMoveSpaceToGroup(source, group)) return []
  } else {
    if (!isLocalGroup(group)) return []
  }
  return group
    ? ["space", "meta", "set", "-s", id, "group", group]
    : ["space", "meta", "rm", "-s", id, "group"]
}

// Whether a group's `+` can create a space: local groups can create one (with
// their new_command or a local space), online provider groups can only run
// their registered new_command, and an offline group is unavailable.
export function canCreateInGroup(group) {
  if (!group || group.online === false) return false
  const id = groupKey(group)
  const command = toArray(group.newCommand).map(String).filter(Boolean)
  if (groupProvider(id)) return command.length > 0
  return true
}

// How `+` on a group header or empty row creates a space in `group` (its id
// in `id` or `group`, its provider's `newCommand`): a provider's registered
// command when present, else `space new` for This computer, or an argv-only
// `space new --silent --json` followed by placement in a local/custom group.
// Null when the action is unavailable, including a provider group with no
// registered command, which never falls back to creating a local space.
export function groupCreatePlan(group) {
  if (!group || group.online === false) return null
  const id = groupKey(group)
  const command = toArray(group.newCommand).map(String).filter(Boolean)
  if (command.length > 0) return { kind: "command", argv: command, group: id }
  if (groupProvider(id)) return null
  if (id === "") return { kind: "command", argv: ["space", "new"], group: "" }
  return { kind: "compose", argv: ["space", "new", "--silent", "--json"], group: id }
}

// The id printed by `space new --json`, or "" when it didn't print one.
export function createdSpaceId(stdout) {
  try {
    const data = JSON.parse(String(stdout || ""))
    return data && typeof data.id === "string" && data.id ? data.id : ""
  } catch (e) {
    return ""
  }
}

function parseGroups(list) {
  if (!Array.isArray(list)) return []
  return list
    .filter((g) => g && typeof g.id === "string" && g.id !== "")
    .map((g) => ({
      id: g.id,
      label: typeof g.label === "string" && g.label ? g.label : groupName(g.id),
      icon: typeof g.icon === "string" ? g.icon : "",
      online: typeof g.online === "boolean" ? g.online : null,
      status: typeof g.status === "string" ? g.status : "",
      order: number(g.order),
      newCommand: Array.isArray(g.new_command) ? g.new_command.map(String).filter(Boolean) : [],
      actions: parseGroupActions(g.actions),
    }))
}

// A group's own menu items: each a label and the command to run, which needs
// at least a program.
function parseGroupActions(list) {
  if (!Array.isArray(list)) return []
  return list
    .filter((a) => a && typeof a.label === "string" && a.label !== "" && Array.isArray(a.command))
    .map((a) => ({
      label: a.label,
      icon: typeof a.icon === "string" ? a.icon : "",
      command: a.command.map(String).filter(Boolean),
    }))
    .filter((a) => a.command.length > 0)
}

function plainObject(value) {
  return value && typeof value === "object" && !Array.isArray(value) ? value : {}
}

function parseTerminals(list) {
  if (!Array.isArray(list)) return []
  return list
    .filter((t) => t && typeof t.address === "string" && t.address !== "")
    .map((t) => ({
      address: t.address,
      tab: typeof t.tab === "string" ? t.tab : "",
      folder: typeof t.folder === "string" ? t.folder : "",
      program: typeof t.program === "string" ? t.program : "",
      label: typeof t.label === "string" ? t.label : "",
      title: typeof t.title === "string" ? t.title : "",
      status: status(t.status),
      statusChangedAt: number(t.status_changed_at !== undefined ? t.status_changed_at : t.statusChangedAt),
    }))
}

function versionError(message) {
  const err = new Error(message)
  err.versionMismatch = true
  return err
}

// Whether `parseState` failed because `space` and the plugin are on different
// wire versions.
export function isVersionError(error) {
  return !!error && error.versionMismatch === true
}

// The plugin's version from manifest.json, or "" when it can't be read.
export function parseManifestVersion(text) {
  try {
    const data = JSON.parse(String(text || ""))
    return data && typeof data.version === "string" ? data.version : ""
  } catch (e) {
    return ""
  }
}

// Whether `space` should be brought to `pluginVersion`: both are known and
// they differ.
export function needsUpdate(pluginVersion, spaceVersion) {
  return !!pluginVersion && !!spaceVersion && pluginVersion !== spaceVersion
}

function number(value) {
  return typeof value === "number" ? value : 0
}

// Turns a JS array or a Qt sequence (`QVariantList`, where `Array.isArray` is
// false after crossing a QML `Repeater` `modelData`) into a plain JS array.
function toArray(value) {
  if (Array.isArray(value)) return value
  if (!value || typeof value !== "object" || typeof value.length !== "number") return []
  const out = []
  for (let i = 0; i < value.length; i++) out.push(value[i])
  return out
}

// A tab's apps: `{ class, program }`, "" for what isn't known.
function apps(value) {
  return toArray(value)
    .filter((app) => app && typeof app.class === "string")
    .map((app) => ({
      class: app.class,
      program: typeof app.program === "string" ? app.program : "",
    }))
}

// A monitor by its name, one without tabs when there's none.
export function monitorNamed(state, name) {
  return state.monitors.find((monitor) => monitor.name === name) || NO_MONITOR
}

// The monitor you are on.
export function focusedMonitor(state) {
  return monitorNamed(state, state.focused)
}

// The monitor whose bar has a tab, by its id, and the tab: `{ monitor, tab }`,
// or null when none does.
export function findTab(state, id) {
  for (const monitor of state.monitors) {
    const tab = monitor.tabs.find((t) => t.id === id)
    if (tab) return { monitor, tab }
  }
  return null
}

// What an agent is doing; "" when idle.
const STATUSES = ["", "working", "waiting", "done"]

function status(value) {
  return STATUSES.includes(value) ? value : ""
}

// The colours of the statuses from the theme's colors.toml: waiting in its
// red, done in its green, working in its yellow, as Herdr shows it.
export function statusColors(text) {
  const colors = themeColors(text)
  return { waiting: colors.red || "", done: colors.green || "", working: colors.yellow || "" }
}

// How well `query` matches `name`: higher is better, -1 for no match. A
// prefix beats a match at a word start (after `-`), which beats a substring,
// which beats the letters in order with gaps.
export function score(query, name) {
  const q = query.toLowerCase()
  const n = name.toLowerCase()
  if (!q) return 0
  if (n.startsWith(q)) return 400 - n.length
  const at = n.indexOf(q)
  if (at > 0 && n[at - 1] === "-") return 300 - n.length
  if (at > 0) return 200 - at
  let from = 0
  let gaps = 0
  for (const c of q) {
    const found = n.indexOf(c, from)
    if (found < 0) return -1
    gaps += found - from
    from = found + 1
  }
  return 100 - gaps
}

// The rows matching `query` by what they're called, best first. With no
// query, every row in the order `space watch` gives (home, then the order they
// were made in), so each space keeps its place.
export function filterRows(rows, query) {
  const q = String(query || "").trim()
  if (!q) return rows.slice()
  return rows
    .map((row, index) => ({ row, index, score: score(q, row.label) }))
    .filter((entry) => entry.score >= 0)
    .sort((a, b) => b.score - a.score || a.index - b.index)
    .map((entry) => entry.row)
}

// Looks up `key` in a space's `meta` object: literal key first (for flat
// dotted keys such as `herdr.machine` or `rex.host`), then dot-separated path
// across nested plain objects (such as `git.branch`).
function metaValue(meta, key) {
  if (!meta || typeof meta !== "object" || Array.isArray(meta) || !key) return undefined
  if (Object.prototype.hasOwnProperty.call(meta, key)) return meta[key]
  let cur = meta
  for (const part of key.split(".")) {
    if (!cur || typeof cur !== "object" || Array.isArray(cur) || !Object.prototype.hasOwnProperty.call(cur, part)) {
      return undefined
    }
    cur = cur[part]
  }
  return cur
}

// Whether a custom menu entry's `when` condition (`meta.<key>`, `!meta.<key>`,
// or `meta.<key>=<value>`) holds for a space's `meta` object.
export function matchesWhen(when, meta) {
  const raw = String(when || "").trim()
  if (!raw) return true
  const negate = raw.startsWith("!")
  const expr = negate ? raw.slice(1) : raw
  if (!expr.startsWith("meta.")) return false
  const rest = expr.slice(5)
  const eq = rest.indexOf("=")
  const key = eq >= 0 ? rest.slice(0, eq) : rest
  if (!key) return false
  const value = metaValue(meta, key)
  let matched
  if (eq >= 0) {
    const expected = rest.slice(eq + 1)
    matched = value !== undefined && value !== null && String(value) === expected
  } else {
    matched = value !== undefined && value !== null && value !== false && value !== "" && value !== 0
  }
  return negate ? !matched : matched
}

// A row's right-click menu: which actions apply, and why not when one
// doesn't. `home` has none. Icons are Nerd Font glyphs: a pencil, a smiley,
// a broom, a cross. `custom` holds the user's `[[menu.space]]` entries, shown
// after the built-in ones above the separator before Close.
export function rowActions(row, custom) {
  if (!row || row.id === "home") return []
  const windows = row.windows > 0 ? row.windows : 0
  // An empty space stays until it's closed. Without Hyprland, nothing closes.
  const known = typeof row.windows === "number" && row.windows >= 0
  const actions = [
    { id: "rename", icon: "\u{f0cb6}", label: "Rename", enabled: true, hint: "", separatorBefore: false },
    { id: "icon", icon: "\u{f01f5}", label: row.icon ? "Change icon" : "Set icon", enabled: true, hint: "", separatorBefore: false },
  ]
  if (row.icon) {
    actions.push({ id: "clear-icon", icon: "\u{f00e2}", label: "Remove icon", enabled: true, hint: "", separatorBefore: false })
  }
  // Only local spaces move among local groups; provider-owned spaces stay
  // with their host group (they can still reorder within it).
  if (isLocalSpace(row)) {
    actions.push({ id: "move-group", icon: "\u{f0054}", label: "Move to group…", enabled: true, hint: "", separatorBefore: false })
  }
  const extra = toArray(custom)
  for (let i = 0; i < extra.length; i++) {
    const item = extra[i]
    if (!item || typeof item.label !== "string" || !item.label) continue
    if (item.when && !matchesWhen(item.when, row.meta)) continue
    const idx = Number.isInteger(item.index) ? item.index : i
    actions.push({
      id: "custom:" + idx,
      icon: typeof item.icon === "string" ? item.icon : "",
      label: item.label,
      enabled: true,
      hint: "",
      separatorBefore: false,
    })
  }
  actions.push({
    id: "close",
    icon: "\u{f0156}",
    label: "Close space",
    enabled: known,
    hint: windows === 1 ? "1 window" : windows > 1 ? windows + " windows" : "No windows",
    separatorBefore: true,
  })
  return actions
}

// A group header's right-click menu in the sidebar: the items its provider
// reports, which run their command. Ids are `group:<index>`, for
// Controller.pickAction. A group no provider reports has none.
export function groupActions(group) {
  if (!group || !Array.isArray(group.actions)) return []
  return group.actions.map((a, i) => ({
    id: "group:" + i,
    icon: a.icon || "",
    label: a.label,
    enabled: true,
    hint: "",
    separatorBefore: false,
    command: a.command,
  }))
}

// The whole right-click menu of a group header: Rename group… for every
// local group except This computer (using `groupId` when the group has no
// provider report), followed by any provider actions it reports. Provider
// groups keep only their provider actions and can't be renamed.
export function groupMenuActions(group, groupId) {
  const id = group && typeof group.id === "string" ? group.id : String(groupId == null ? "" : groupId).trim()
  const out = []
  if (canRenameGroup(id)) {
    out.push({
      id: "rename-group",
      icon: "\u{f0cb6}",
      label: "Rename group…",
      enabled: true,
      hint: "",
      separatorBefore: false,
    })
  }
  for (const action of groupActions(group)) out.push(action)
  return out
}

// A tab's right-click menu on the bar, of its monitor (`model`): name it, as
// double-clicking it does, move it to another space, of which there may be
// none (`elsewhere`), or close it. An empty tab is only there while
// you're on it, so closing it takes another tab to go to: closing a tab
// never ends its space. `custom` holds the user's `[[menu.tab]]` entries,
// shown after the built-in ones above the separator before Close.
export function tabActions(tab, model, elsewhere, custom, meta) {
  if (!tab) return []
  const leavable = model.tabs.some((t) => t.id !== tab.id && t.windows > 0)
  const actions = [
    { id: "rename-tab", icon: "\u{f0cb6}", label: "Rename", enabled: true, hint: "", separatorBefore: false },
    {
      id: "move-tab",
      icon: "\u{f0054}",
      label: "Move to space…",
      enabled: !!elsewhere && tab.windows > 0,
      hint: "",
      separatorBefore: false,
    },
  ]
  const extra = toArray(custom)
  for (let i = 0; i < extra.length; i++) {
    const item = extra[i]
    if (!item || typeof item.label !== "string" || !item.label) continue
    if (item.when && !matchesWhen(item.when, meta)) continue
    const idx = Number.isInteger(item.index) ? item.index : i
    actions.push({
      id: "custom:" + idx,
      icon: typeof item.icon === "string" ? item.icon : "",
      label: item.label,
      enabled: true,
      hint: "",
      separatorBefore: false,
    })
  }
  actions.push({
    id: "close-tab",
    icon: "\u{f0156}",
    label: "Close tab",
    enabled: tab.windows > 0 || (tab.active && leavable),
    hint: "",
    separatorBefore: true,
  })
  return actions
}

// What to ask before closing a tab, for the windows that go with it; "" when
// it has none, and there is nothing to ask.
export function closeTabWarning(tab) {
  if (!tab || !(tab.windows > 0)) return ""
  const number = tab.slot ? `tab ${tab.slot}` : "this tab"
  const what = tab.label ? `${number} (${tab.label})` : number
  return `Close ${what}? ${tab.windows === 1 ? "Its window closes" : `Its ${tab.windows} windows close`} too.`
}

// The next enabled action going `by` (1 or -1) from `from`, wrapping; from
// nothing (-1), the first or the last. -1 when none is enabled.
export function stepAction(actions, from, by) {
  const count = actions.length
  let index = from < 0 ? (by > 0 ? -1 : count) : from
  for (let i = 0; i < count; i++) {
    index = (index + by + count) % count
    if (actions[index].enabled) return index
  }
  return -1
}

// The command that gives a space or a tab, by its id, a name. Only tabs' ids
// have a colon.
export function renameCommand(target, name) {
  return target.includes(":") ? ["space", "tab", "rename", target, name] : ["space", "rename", target, name]
}

// A name being typed, after typing `text`: anything printable, up to 64
// characters, as `space rename` and `space tab rename` take.
export function nameInput(name, text) {
  return Array.from(String(name || "") + String(text || "")).slice(0, 64).join("")
}

// ---------------------------------------------------------------- icons
//
// A space's badge can show an icon you pick in place of its letters: a Nerd
// Font glyph, tinted in the badge's colour, an emoji, in its own, or a local
// image file (png, svg, etc.).

// Whether an icon is a local image file path rather than a glyph or emoji.
export function isImageIcon(icon) {
  return String(icon || "").startsWith("/")
}

// Turns an absolute local path into a file:// URL safe for QML Image.source.
export function fileUrl(path) {
  const raw = String(path || "")
  if (!raw.startsWith("/")) return ""
  return "file://" + raw.split("/").map(encodeURIComponent).join("/")
}

// Whether an icon is a Nerd Font glyph: every character in Unicode's private
// use areas, where Nerd Fonts puts them. Anything else is an emoji or image.
export function isGlyph(icon) {
  const chars = Array.from(String(icon || ""))
  return chars.length > 0 && chars.every((c) => {
    const code = c.codePointAt(0)
    return (code >= 0xe000 && code <= 0xf8ff) || code >= 0xf0000
  })
}

// The glyphs the picker offers, from glyphs.json (scripts/glyphs.py):
// `[{ icon, keywords, glyph: true }]`, or none when it can't be read.
export function parseGlyphs(text) {
  try {
    const data = JSON.parse(String(text || ""))
    return Array.isArray(data)
      ? data.filter((g) => Array.isArray(g) && typeof g[0] === "string" && g[0])
        .map((g) => ({ icon: g[0], keywords: String(g[1] || "").toLowerCase(), glyph: true }))
      : []
  } catch (e) {
    return []
  }
}

// The emojis, from Omarchy's own picker's emojis.json (`[{ e, k }]`), as
// `[{ icon, keywords, glyph: false }]`.
export function parseEmojis(text) {
  try {
    const data = JSON.parse(String(text || ""))
    return Array.isArray(data)
      ? data.filter((e) => e && typeof e.e === "string" && e.e)
        .map((e) => ({ icon: e.e, keywords: String(e.k || "").toLowerCase(), glyph: false }))
      : []
  } catch (e) {
    return []
  }
}

// The icons whose keywords hold every word of `query`, best first: a word
// that is a keyword beats one that starts one, which beats one inside one,
// and among equals, the one with fewer keywords, whose name is closer to
// what you typed (`fire md` before `fire alert md`), then the one earlier in
// `icons`. With no query, all of them in their own order.
export function filterIcons(icons, query) {
  const words = String(query || "").toLowerCase().trim().split(/\s+/).filter(Boolean)
  if (words.length === 0) return (icons || []).slice()
  const out = []
  for (let index = 0; index < (icons || []).length; index++) {
    const icon = icons[index]
    const keywords = " " + icon.keywords + " "
    let score = 0
    for (const word of words) {
      if (keywords.includes(" " + word + " ")) score += 3
      else if (keywords.includes(" " + word)) score += 2
      else if (keywords.includes(word)) score += 1
      else {
        score = -1
        break
      }
    }
    if (score >= 0) out.push({ icon, index, score, length: icon.keywords.split(" ").length })
  }
  return out
    .sort((a, b) => b.score - a.score || a.length - b.length || a.index - b.index)
    .map((entry) => entry.icon)
}

// Where the cursor goes in a grid of `count` cells, `columns` wide, from
// `from`, `dx` across and `dy` down: across wraps from row to row, down stops
// at the last cell. From nothing (-1), the first cell.
export function gridMove(from, count, columns, dx, dy) {
  if (count <= 0) return -1
  if (from < 0) return 0
  const next = from + dx + dy * Math.max(1, columns)
  if (dx !== 0) return (next + count) % count
  return Math.max(0, Math.min(count - 1, next))
}

// Where the cursor is: on the row with the id you moved it to (`picked`),
// while it's there, and otherwise where it starts, or, searching, on the best.
export function cursorIndex(rows, query, picked) {
  const index = picked ? rows.findIndex((row) => row.id === picked) : -1
  if (index >= 0) return index
  return String(query || "").trim() ? 0 : initialIndex(rows)
}

// Where the cursor starts: on the space you left most recently, so opening
// the sidebar and pressing Enter goes back. Failing that, the active one.
export function initialIndex(rows) {
  let best = -1
  for (let i = 0; i < rows.length; i++) {
    if (rows[i].active || rows[i].leftAt <= 0) continue
    if (best < 0 || rows[i].leftAt > rows[best].leftAt) best = i
  }
  if (best >= 0) return best
  const active = rows.findIndex((row) => row.active)
  return active >= 0 ? active : 0
}

// ---------------------------------------------------------------- motion
//
// The sidebar moves with the windows it pushes aside, on Hyprland's own
// curve and duration, so no gap opens between them.

// Hyprland's curve when an animation names `default`.
const DEFAULT_BEZIER = [0, 0.75, 0.15, 1]

// How Hyprland moves windows, from `hyprctl animations -j`:
// `{ duration (ms), bezier: [x0, y0, x1, y1] }`, with duration 0 when the
// animation is off, or null when the output can't be read. `windowsMove`
// inherits from `windows`, which inherits from `global`, unless overridden.
export function windowMotion(text) {
  let data
  try {
    data = JSON.parse(String(text || ""))
  } catch (e) {
    return null
  }
  if (!Array.isArray(data) || !Array.isArray(data[0])) return null
  const animations = new Map(data[0].map((a) => [a.name, a]))
  const curves = Array.isArray(data[1]) ? data[1] : []

  let leaf = null
  for (const name of ["windowsMove", "windows", "global"]) {
    const animation = animations.get(name)
    if (animation && (animation.overridden || name === "global")) {
      leaf = animation
      break
    }
  }
  if (!leaf) return null
  if (!leaf.enabled) return { duration: 0, bezier: DEFAULT_BEZIER }

  const curve = curves.find((c) => c.name === leaf.bezier)
  return {
    duration: Math.round(Number(leaf.speed) * 100),
    bezier: curve ? [curve.X0, curve.Y0, curve.X1, curve.Y1] : DEFAULT_BEZIER,
  }
}

// The left of Hyprland's outer gaps, from `hyprctl getoption general:gaps_out
// -j`: the windows' distance from what reserves the screen's edge. Hyprland
// prints the four sides as CSS does (`css`, or `custom` before it), or one
// number for all (`int`). Null when the output can't be read.
export function gapLeft(text) {
  let data
  try {
    data = JSON.parse(String(text || ""))
  } catch (e) {
    return null
  }
  if (!data || typeof data !== "object") return null
  if (typeof data.int === "number") return Math.max(0, data.int)
  const sides = String(data.css ?? data.custom ?? "").trim().split(/\s+/).map(Number)
  if (sides.length === 0 || sides.some((n) => !Number.isFinite(n))) return null
  // CSS order: top, right, bottom, left; fewer values repeat as CSS repeats them.
  const left = sides.length === 4 ? sides[3] : sides.length >= 2 ? sides[1] : sides[0]
  return Math.max(0, left)
}

// A space's badge: two letters for its name, as T3 Code marks its projects.
// The first letter, then the first digit after it in the first word, or the
// last word's first letter, or the first word's last letter: `rencal` is RL,
// `Tax 2026` is T2, `my notes` is MN. A one-letter name keeps its one letter.
//
// The shell's JavaScript has no Unicode classes (`\p{L}`), so a word is a run
// of anything but spaces and ASCII punctuation, and a digit an ASCII one.
export function monogram(name) {
  const text = String(name || "")
  const words = (text.normalize ? text.normalize("NFKC") : text).trim().match(/[^\s!-/:-@[-`{-~]+/g) || []
  if (words.length === 0) return "?"
  const glyphs = Array.from(words[0])
  const first = glyphs[0]
  const digit = glyphs.slice(1).find((glyph) => /[0-9]/.test(glyph))
  let second = digit
  if (!second && words.length > 1) second = Array.from(words[words.length - 1])[0]
  if (!second && glyphs.length > 1) second = glyphs[glyphs.length - 1]
  return Array.from((first + (second || "")).toUpperCase()).slice(0, 2).join("")
}

// The colour of a space's badge, from `palette`, by its name: the same name
// always takes the same colour.
export function badgeColor(name, palette) {
  if (!palette || palette.length === 0) return ""
  const text = String(name || "")
  const seed = (text.normalize ? text.normalize("NFKC") : text).trim().toLowerCase() || "space"
  let index = 0
  for (const glyph of seed) index = (index * 31 + glyph.codePointAt(0)) % palette.length
  return palette[index]
}

// What badges are coloured with when the theme doesn't say.
export const DEFAULT_PALETTE = ["#f87171", "#fb923c", "#facc15", "#4ade80", "#2dd4bf", "#60a5fa", "#a78bfa", "#f472b6"]

// The theme's named colours from its colors.toml: { red: "#f7768e", ... }.
export function themeColors(text) {
  const colors = {}
  for (const line of String(text || "").split("\n")) {
    const match = line.match(/^\s*([a-z_]+)\s*=\s*"(#[0-9a-fA-F]{6})"/)
    if (match) colors[match[1]] = match[2].toLowerCase()
  }
  return colors
}

// The colours for badges from an Omarchy theme's colors.toml: its hues, each
// once, in a fixed order, or the default palette when it names too few.
export function themePalette(text) {
  const colors = themeColors(text)
  const palette = []
  for (const hue of ["red", "orange", "yellow", "green", "cyan", "blue", "magenta"]) {
    if (colors[hue] && !palette.includes(colors[hue])) palette.push(colors[hue])
  }
  return palette.length >= 3 ? palette : DEFAULT_PALETTE
}

// The widest any tab may be for `widths` (each tab's own) to fit in `room`:
// tabs narrower than an equal share keep their width, and the rest split
// what is left. Infinity when they all fit.
export function fairCap(widths, room) {
  const sorted = widths.slice().sort((a, b) => a - b)
  let left = room
  for (let i = 0; i < sorted.length; i++) {
    const share = left / (sorted.length - i)
    if (sorted[i] > share) return share
    left -= sorted[i]
  }
  return Infinity
}

// Lays out a horizontal strip of tabs into `room` pixels (the room left for
// the tabs themselves, after spacing, empty numbers and `+`), inspired by
// browser tab strips:
//   1. When all tabs fit at `normalPadding`, each keeps its full width.
//   2. As room tightens, horizontal padding narrows down to `compactPadding`
//      before any title is cut short.
//   3. Next, the longest titles elide fairly (`fairCap` over label room),
//      keeping short ones whole and avoiding jitter while all labels stay
//      readable.
//   4. Once `fairCap` would squeeze a labeled tab below `minLabelRoom`,
//      inactive tabs drop their labels cleanly to their `compact` width
//      (numeral + icons + dot) so the active tab can keep its title.
//   5. If even the active tab's remaining room is below `minLabelRoom`, it
//      drops its label too. Tabs never shrink past `compact`: when those still
//      exceed `room`, `overflow` is true so the strip scrolls horizontally.
//
// Each item is `{ natural, compact, canDropLabel, active, editing }` where
// `natural` and `compact` are inner content widths (excluding left/right
// padding). Returns `{ padding, widths, showLabels, overflow }`.
export function tabLayout(items, room, opts) {
  const list = toArray(items)
  const count = list.length
  const normalPadding = Math.max(0, Number(opts && opts.normalPadding) || 0)
  const compactPadding = Math.min(normalPadding, Math.max(0, Number(opts && opts.compactPadding) || 0))
  const minLabelRoom = Math.max(0, Number(opts && opts.minLabelRoom) || 0)

  if (count === 0) {
    return { padding: normalPadding, widths: [], showLabels: [], overflow: false }
  }

  const naturals = list.map((t) => Math.max(0, Number(t && t.natural) || 0))
  const compacts = list.map((t, i) => Math.min(naturals[i], Math.max(0, Number(t && t.compact) || 0)))
  const editing = list.map((t) => !!(t && t.editing))
  const active = list.map((t) => !!(t && t.active))
  const canDrop = list.map((t, i) => !!(t && t.canDropLabel) && !editing[i] && naturals[i] > compacts[i])

  const naturalSum = naturals.reduce((a, b) => a + b, 0)
  const normalTotal = naturalSum + count * normalPadding * 2

  // Stage 0: everything fits at normal padding.
  if (!(room < normalTotal)) {
    return {
      padding: normalPadding,
      widths: naturals.map((w) => w + normalPadding * 2),
      showLabels: list.map(() => true),
      overflow: false,
    }
  }

  // Stage 1a: tightening padding alone is enough — keep every title whole.
  const compactPadTotal = naturalSum + count * compactPadding * 2
  if (room >= compactPadTotal) {
    const pad = Math.max(compactPadding, Math.min(normalPadding, (room - naturalSum) / (count * 2)))
    return {
      padding: pad,
      widths: naturals.map((w) => w + pad * 2),
      showLabels: list.map(() => true),
      overflow: false,
    }
  }

  const pad = compactPadding
  const contentRoom = Math.max(0, room - count * pad * 2)

  // Editing tabs always keep their natural width so typing isn't cut short.
  let editingRoom = 0
  const flexIndices = []
  for (let i = 0; i < count; i++) {
    if (editing[i]) editingRoom += naturals[i]
    else flexIndices.push(i)
  }
  const flexRoom = Math.max(0, contentRoom - editingRoom)
  const flexCompactSum = flexIndices.reduce((sum, i) => sum + compacts[i], 0)

  // Stage 1b: fair title eliding over label room while every labeled tab stays
  // readable (`>= minLabelRoom` when truncated).
  if (flexRoom >= flexCompactSum) {
    const extras = flexIndices.map((i) => naturals[i] - compacts[i])
    const extraCap = fairCap(extras, flexRoom - flexCompactSum)
    const stage1Widths = naturals.slice()
    let stage1Ok = true
    for (let k = 0; k < flexIndices.length; k++) {
      const i = flexIndices[k]
      const extra = extras[k]
      const given = Math.min(extra, extraCap)
      stage1Widths[i] = compacts[i] + given
      if (canDrop[i] && given < extra && given < minLabelRoom) {
        stage1Ok = false
        break
      }
    }
    if (stage1Ok) {
      const totalWidth = stage1Widths.reduce((a, b) => a + b, 0) + count * pad * 2
      return {
        padding: pad,
        widths: stage1Widths.map((w) => w + pad * 2),
        showLabels: list.map(() => true),
        overflow: totalWidth > room + 0.5,
      }
    }
  }

  // Stage 2: drop labels on inactive droppable tabs, giving the active tab
  // whatever room remains so it keeps its title while it stays readable.
  const widths = new Array(count)
  const showLabels = new Array(count).fill(true)
  let activeIndex = -1
  let baseTotal = 0
  for (let i = 0; i < count; i++) {
    if (editing[i]) {
      widths[i] = naturals[i]
      baseTotal += naturals[i]
    } else if (active[i] && canDrop[i] && activeIndex < 0) {
      activeIndex = i
      widths[i] = compacts[i]
      baseTotal += compacts[i]
    } else if (canDrop[i]) {
      widths[i] = compacts[i]
      showLabels[i] = false
      baseTotal += compacts[i]
    } else {
      widths[i] = compacts[i]
      baseTotal += compacts[i]
    }
  }

  if (activeIndex >= 0) {
    const spare = contentRoom - baseTotal
    const needed = naturals[activeIndex] - compacts[activeIndex]
    if (spare >= needed) {
      widths[activeIndex] = naturals[activeIndex]
      showLabels[activeIndex] = true
      baseTotal += needed
    } else if (spare >= minLabelRoom) {
      widths[activeIndex] = compacts[activeIndex] + spare
      showLabels[activeIndex] = true
      baseTotal += spare
    } else {
      showLabels[activeIndex] = false
    }
  }

  // Non-droppable tabs (e.g. labels-only tabs with numerals and icons off)
  // can expand into any room left over.
  const nonDroppable = flexIndices.filter((i) => !canDrop[i] && naturals[i] > widths[i])
  if (nonDroppable.length > 0 && contentRoom > baseTotal) {
    const spareRoom = contentRoom - baseTotal + nonDroppable.reduce((s, i) => s + widths[i], 0)
    const ndCap = fairCap(nonDroppable.map((i) => naturals[i]), spareRoom)
    for (const i of nonDroppable) {
      const next = Math.max(widths[i], Math.min(naturals[i], ndCap))
      baseTotal += next - widths[i]
      widths[i] = next
    }
  }

  // Stage 3: if compact tabs (plus any editing tab) still exceed `room`, keep
  // them at their compact widths and report `overflow: true` so the strip
  // scrolls horizontally.
  const totalWidth = baseTotal + count * pad * 2
  return {
    padding: pad,
    widths: widths.map((w) => w + pad * 2),
    showLabels,
    overflow: totalWidth > room + 0.5,
  }
}

// Horizontal scroll offset that keeps `[itemStart, itemStart + itemWidth]`
// inside a `viewWidth` viewport of `contentWidth`, leaving `margin` pixels
// clear on whichever side has more content (for edge fades).
export function scrollIntoView(scrollX, viewWidth, contentWidth, itemStart, itemWidth, margin) {
  const maxScroll = Math.max(0, contentWidth - viewWidth)
  if (maxScroll <= 0) return 0
  let x = Math.max(0, Math.min(maxScroll, Number(scrollX) || 0))
  const pad = Math.min(Math.max(0, Number(margin) || 0), Math.max(0, (viewWidth - itemWidth) / 2))
  const start = Number(itemStart) || 0
  const end = start + Math.max(0, Number(itemWidth) || 0)
  if (start - pad < x) x = start - pad
  else if (end + pad > x + viewWidth) x = end + pad - viewWidth
  return Math.max(0, Math.min(maxScroll, x))
}

// How far along a cubic Bézier easing is at `x` (0 to 1) of its time, as
// Hyprland and CSS ease: `bezier` is [x1, y1, x2, y2], the curve running from
// (0, 0) to (1, 1). It solves the curve's x for its parameter, by Newton's
// method and bisection where that stalls, then reads its y there.
export function ease(bezier, x) {
  if (x <= 0) return 0
  if (x >= 1) return 1
  const [x1, y1, x2, y2] = bezier
  const at = (a, b, t) => 3 * a * t * (1 - t) * (1 - t) + 3 * b * t * t * (1 - t) + t * t * t
  const slope = (a, b, t) => 3 * a * (1 - t) * (1 - t) + 6 * (b - a) * t * (1 - t) + 3 * (1 - b) * t * t
  let t = x
  for (let i = 0; i < 8; i++) {
    const d = slope(x1, x2, t)
    if (Math.abs(d) < 1e-6) break
    const next = t - (at(x1, x2, t) - x) / d
    if (next < 0 || next > 1) break
    t = next
  }
  if (Math.abs(at(x1, x2, t) - x) > 1e-5) {
    let lo = 0
    let hi = 1
    for (let i = 0; i < 40; i++) {
      t = (lo + hi) / 2
      if (at(x1, x2, t) < x) lo = t
      else hi = t
    }
  }
  return at(y1, y2, t)
}

// How dark a shade lies over the bar's colour where the background shows,
// beside the space's windows and tabs: over the sidebar, and over the bar
// above it. Given the bar's colour (0 to 1 a channel), a light one takes a
// lighter shade, which is enough to set it back.
export function recessAlpha(r, g, b) {
  const luminance = 0.2126 * r + 0.7152 * g + 0.0722 * b
  return luminance > 0.5 ? 0.07 : 0.3
}

// ---------------------------------------------------------------- slots
//
// The `com.t4t5.spaces` entry on the bar has a `tabs` slot (past the sidebar's
// edge), set by two keys kept apart, so neither is guessed from the other's
// shape: `tabs`, the settings of Spaces' own tabs (or `false` for none), and
// `tabsWidget`, a bar widget entry to show in their place, as the bar's own
// layout takes one: a registered bar widget by its id, or a custom QML module
// (`{ id, type: "qml" }` or `{ source }`), with the rest of the entry as its
// settings. The sidebar's settings are in `sidebar`, its widgets among them,
// in entries of the same form.

// Whether the sidebar's header, its toggle and title, sits on the bar: when
// the widget `id` comes first in the bar's left section, on a bar along the
// top or bottom, so the corner over the sidebar is its own. With something
// before it, as Omarchy's menu, the sidebar keeps its header.
export function headerOnBar(config, id) {
  if (!config || config.position === "left" || config.position === "right") return false
  const left = config.layout && config.layout.left
  return Array.isArray(left) && !!left[0] && (left[0] === id || left[0].id === id)
}

// A bar widget entry, a string id or an object, as `{ id, settings }`, the
// settings being the rest of it; or null when it names nothing.
export function parseBarEntry(entry) {
  if (typeof entry === "string") {
    const id = entry.trim()
    return id ? { id, settings: {} } : null
  }
  if (!entry || typeof entry !== "object" || Array.isArray(entry)) return null
  const id = typeof entry.id === "string" ? entry.id.trim() : ""
  const source = typeof entry.source === "string" ? entry.source.trim() : ""
  const type = typeof entry.type === "string" ? entry.type.trim() : ""
  if (!id && !source && !type) return null
  const settings = {}
  for (const key of Object.keys(entry)) if (key !== "id") settings[key] = entry[key]
  return { id, settings }
}

// The settings on the bar's `id` entry from `barConfig.layout`, or `{}`.
export function pluginSettings(config, id) {
  const layout = config && config.layout
  if (!layout || typeof layout !== "object") return {}
  for (const section of ["left", "centerBegin", "center", "centerEnd", "right"]) {
    const items = layout[section]
    if (!Array.isArray(items)) continue
    for (const item of items) {
      if (item && typeof item === "object" && item.id === id) {
        const out = {}
        for (const key of Object.keys(item)) if (key !== "id") out[key] = item[key]
        return out
      }
    }
  }
  return {}
}

// The sidebar's own blocks, unless an entry with `type: "qml"` or `source`
// names a module of yours instead.
export const BUILTIN_SIDEBAR_BLOCKS = ["header", "spaces", "search"]

export function isBuiltinSidebarBlock(entry) {
  if (!entry || !entry.id) return false
  const settings = entry.settings || {}
  if (settings.type || settings.source) return false
  return BUILTIN_SIDEBAR_BLOCKS.includes(entry.id)
}

export const DEFAULT_SIDEBAR_BLOCKS = ["header", "spaces", "search"]

// The sidebar's settings, from `sidebar` on Spaces' entry: `{ width,
// blocks, spaceWidgets, tooltips, misplaced }`. `width` is the expanded width
// (0 for the default); `blocks` the bar widget entries in `sidebar.widgets`,
// stacked down the sidebar in order (by default its header, the spaces and
// the search); `spaceWidgets` those in `sidebar.space.widgets`, shown under
// each space's name. Spaces' own id is left out, as it can't hold itself.
// `misplaced` says `sidebar` looks like a widget entry, which goes in
// `sidebar.widgets`.
export function sidebarSlot(settings, ownId) {
  const sidebar = settings ? settings.sidebar : undefined
  const plain = isPlainObject(sidebar)
  const width = plain && typeof sidebar.width === "number" && Number.isFinite(sidebar.width) && sidebar.width > 0
    ? Math.round(sidebar.width)
    : 0
  const space = plain && isPlainObject(sidebar.space) ? sidebar.space : {}
  const spaceWidgets = (Array.isArray(space.widgets) ? space.widgets : [])
    .map(parseBarEntry)
    .filter((entry) => entry && entry.id !== ownId)
  const blocks = (plain && Array.isArray(sidebar.widgets) ? sidebar.widgets : DEFAULT_SIDEBAR_BLOCKS)
    .map(parseBarEntry)
    .filter((entry) => entry && entry.id !== ownId)
  return {
    width,
    blocks,
    spaceWidgets,
    tooltips: !(plain && sidebar.tooltips === false),
    misplaced: typeof sidebar === "string" || (plain && ("id" in sidebar || "source" in sidebar || "type" in sidebar)),
  }
}

function isPlainObject(value) {
  return !!value && typeof value === "object" && !Array.isArray(value)
}

function resolveSizeLimit(value, total) {
  if (typeof value !== "number" || !Number.isFinite(value) || value <= 0) return 0
  return value <= 1 ? Math.round(total * value) : Math.round(value)
}

// Heights for a vertical stack of sidebar blocks, `gap` apart, inside
// `availableHeight`. Each item is `{ shown, weight, natural, height,
// minHeight, maxHeight }`. Hidden items (or non-flex items with no positive
// height) take 0 height and no gap. Fixed/intrinsic items are sized first;
// remaining room is distributed across weighted (`weight > 0`) items in
// proportion to their weights, respecting `minHeight` / `maxHeight` (numbers
// <= 1 are fractions of the usable height).
export function sidebarBlockHeights(items, availableHeight, gap) {
  const list = Array.isArray(items) ? items : []
  const count = list.length
  const out = new Array(count).fill(0)
  if (count === 0 || !(availableHeight > 0)) return out

  const active = list.map((item) => {
    if (!item || item.shown === false) return false
    const weight = typeof item.weight === "number" && item.weight > 0 ? item.weight : 0
    const explicit = typeof item.height === "number" && item.height > 0 ? item.height : 0
    const natural = typeof item.natural === "number" && item.natural > 0 ? item.natural : 0
    return weight > 0 || explicit > 0 || natural > 0
  })

  const activeCount = active.filter(Boolean).length
  if (activeCount === 0) return out
  const usable = Math.max(0, availableHeight - Math.max(0, gap || 0) * Math.max(0, activeCount - 1))

  const fixedIndices = []
  const flexIndices = []
  let fixedTotal = 0

  for (let i = 0; i < count; i++) {
    if (!active[i]) continue
    const item = list[i]
    const weight = typeof item.weight === "number" && item.weight > 0 ? item.weight : 0
    const explicit = typeof item.height === "number" && item.height > 0 ? item.height : 0
    if (weight > 0 && explicit === 0) {
      flexIndices.push(i)
    } else {
      let h = explicit > 0 ? explicit : Math.max(0, Number(item.natural) || 0)
      const minH = resolveSizeLimit(item.minHeight, usable)
      const maxH = resolveSizeLimit(item.maxHeight, usable)
      if (minH > 0) h = Math.max(h, minH)
      if (maxH > 0) h = Math.min(h, maxH)
      out[i] = Math.round(h)
      fixedTotal += out[i]
      fixedIndices.push(i)
    }
  }

  if (fixedTotal > usable && fixedTotal > 0) {
    const scale = usable / fixedTotal
    let used = 0
    fixedIndices.forEach((idx, pos) => {
      const h = pos === fixedIndices.length - 1
        ? Math.max(0, Math.floor(usable - used))
        : Math.floor(out[idx] * scale)
      out[idx] = h
      used += h
    })
    fixedTotal = used
  }

  let flexRoom = Math.max(0, usable - fixedTotal)
  let remaining = flexIndices.slice()
  while (remaining.length > 0 && flexRoom > 0) {
    const totalWeight = remaining.reduce((sum, idx) => sum + list[idx].weight, 0)
    if (!(totalWeight > 0)) break
    let clamped = false
    const next = []
    for (const idx of remaining) {
      const item = list[idx]
      const share = flexRoom * (item.weight / totalWeight)
      const minH = resolveSizeLimit(item.minHeight, usable)
      const maxH = resolveSizeLimit(item.maxHeight, usable)
      if (minH > 0 && share < minH) {
        out[idx] = Math.min(flexRoom, minH)
        flexRoom = Math.max(0, flexRoom - out[idx])
        clamped = true
      } else if (maxH > 0 && share > maxH) {
        out[idx] = Math.min(flexRoom, maxH)
        flexRoom = Math.max(0, flexRoom - out[idx])
        clamped = true
      } else {
        next.push(idx)
      }
    }
    if (!clamped) {
      let used = 0
      const wSum = next.reduce((sum, idx) => sum + list[idx].weight, 0)
      next.forEach((idx, pos) => {
        const h = pos === next.length - 1
          ? Math.max(0, Math.floor(flexRoom - used))
          : Math.floor(flexRoom * (list[idx].weight / wSum))
        out[idx] = h
        used += h
      })
      break
    }
    remaining = next
  }

  return out
}

// How wide each of a space's widgets may be, from how wide each would be and
// the room on the line, `gap` apart: each as wide as it would be, or, when
// they don't all fit, no wider than a fair share (`fairCap`).
export function widgetWidths(widths, room, gap) {
  const shown = widths.filter((w) => w > 0).length
  const cap = fairCap(widths, Math.max(0, room - gap * Math.max(0, shown - 1)))
  return widths.map((w) => Math.min(w, cap))
}

// Total width of positive widget widths placed `gap` apart; zero widths take
// no gap.
export function sumWidths(widths, gap) {
  let total = 0
  let shown = 0
  for (const w of toArray(widths)) {
    if (w > 0) {
      if (shown > 0) total += gap
      total += w
      shown++
    }
  }
  return total
}

// The `tabs` slot as Spaces' `settings` set it: `{ shown, settings, tabWidgets,
// widget, misplaced }`. `shown` is whether Spaces' own tabs may show
// (`tabs !== false`), `settings` are Spaces' own tabs' (`tabs`, when it's an
// object), `tabWidgets` are the bar widget entries in `tabs.widgets` (shown
// inside each tab), and `widget` is the entry in `tabsWidget`, or null.
// `tabsWidget` wins over `tabs: false`. Spaces' own id is left out of
// `tabWidgets`, as it can't hold itself. `misplaced` says `tabs` looks like a
// widget entry, which goes in `tabsWidget`.
export function tabsSlot(settings, ownId) {
  const tabs = settings ? settings.tabs : undefined
  const plain = isPlainObject(tabs)
  const tabWidgets = (plain && Array.isArray(tabs.widgets) ? tabs.widgets : [])
    .map(parseBarEntry)
    .filter((entry) => entry && entry.id !== ownId)
  return {
    shown: tabs !== false,
    settings: plain ? tabs : {},
    tabWidgets,
    widget: settings ? parseBarEntry(settings.tabsWidget) : null,
    misplaced: typeof tabs === "string" || (plain && ("id" in tabs || "source" in tabs || "type" in tabs)),
  }
}

// Expands a leading `~/` or `$HOME/` against `home`.
export function expandPath(path, home) {
  const value = String(path || "").trim()
  if (!value) return ""
  const base = String(home || "").replace(/\/$/, "")
  if (value.startsWith("~/")) return base + value.slice(1)
  if (value.startsWith("$HOME/")) return base + value.slice(5)
  return value
}

// The file:// URL of a custom QML module entry, found as the bar finds one:
// its `source`, or with `type: "qml"`, `~/.config/omarchy/bar/modules/<id>.qml`.
// "" for any other entry.
export function customModuleUrl(entry, home) {
  if (!entry) return ""
  const settings = entry.settings || {}
  if (settings.type && settings.type !== "qml") return ""
  if (typeof settings.source === "string" && settings.source.trim()) return fileUrl(expandPath(settings.source, home))
  if (settings.type !== "qml" || !entry.id || entry.id.includes("..") || entry.id.startsWith("/")) return ""
  return fileUrl(String(home || "").replace(/\/$/, "") + "/.config/omarchy/bar/modules/" + entry.id + ".qml")
}

// The numeral shown for a tab slot `1..10`: its own (`"1"`–`"10"`), the one at
// its place in a custom `numerals` list (as kanji), or "" with `numerals`
// false or without a slot.
export function numeralFor(slot, numerals) {
  if (!(slot > 0) || numerals === false) return ""
  if (Array.isArray(numerals)) {
    const custom = numerals[slot - 1]
    if (custom !== undefined && custom !== null && String(custom) !== "") return String(custom)
  }
  return String(slot)
}

// A terminal window as a widget in a slot sees it.
export function publicTerminal(t) {
  return {
    address: String(t && t.address || ""),
    tab: String(t && t.tab || ""),
    folder: String(t && t.folder || ""),
    program: String(t && t.program || ""),
    label: String(t && t.label || ""),
    title: String(t && t.title || ""),
    status: status(t && t.status),
    statusChangedAt: number(t && (t.statusChangedAt !== undefined ? t.statusChangedAt : t.status_changed_at)),
  }
}

// The space shown on a monitor as a widget in a slot sees it, apart from
// `space watch`'s own form of it.
export function publicSpace(state, id) {
  const spaceId = String(id || "")
  const row = spaceId && state && Array.isArray(state.spaces)
    ? state.spaces.find((s) => s && s.id === spaceId)
    : null
  return {
    id: spaceId,
    label: row && row.label ? String(row.label) : spaceId,
    named: !!row && row.named === true,
    icon: row && typeof row.icon === "string" ? row.icon : "",
    folder: row && typeof row.folder === "string" ? row.folder : "",
    meta: plainObject(row && row.meta),
    status: row ? status(row.status) : "",
    terminals: row && Array.isArray(row.terminals) ? row.terminals.map(publicTerminal) : [],
  }
}

// A space as a widget sees it: in `spaces` for a tabs widget, and as `space`
// for a widget under its name in the sidebar.
export function publicSpaceRow(row) {
  if (!row) {
    return { id: "", label: "", named: false, icon: "", folder: "", meta: {}, parent: "", status: "", active: false, windows: -1, leftAt: 0, terminals: [] }
  }
  return {
    id: String(row.id || ""),
    label: row.label ? String(row.label) : String(row.id || ""),
    named: row.named === true,
    icon: typeof row.icon === "string" ? row.icon : "",
    folder: typeof row.folder === "string" ? row.folder : "",
    meta: plainObject(row.meta),
    parent: typeof row.parent === "string" ? row.parent : "",
    status: status(row.status),
    active: row.active === true,
    windows: typeof row.windows === "number" ? row.windows : -1,
    leftAt: number(row.leftAt),
    terminals: Array.isArray(row.terminals) ? row.terminals.map(publicTerminal) : [],
  }
}

// A tab as a widget in the `tabs` slot sees it, apart from `space watch`'s
// own form of it.
export function publicTab(tab) {
  return {
    id: String(tab.id || ""),
    slot: number(tab.slot),
    label: String(tab.label || ""),
    named: tab.named === true,
    status: status(tab.status),
    apps: apps(tab.apps),
    active: tab.active === true,
  }
}

// The bar's background, as Omarchy's shell config holds it: opaque, glassy
// (see-through, blurred behind) or none (clear). Double-clicking the bar steps
// through them. A config from before `background` says `transparent` instead.
export function barLook(config) {
  const look = config && config.background
  if (look === "opaque" || look === "glassy" || look === "none") return look
  return config && config.transparent === true ? "none" : "opaque"
}

// Dragging a space up or down the sidebar. A press becomes a drag only once
// it has moved `threshold` up or down, so a click that wobbles stays a click.
// `home` stays first: nothing drags it, and nothing drops above it.
export function startsDrag(row, dy, threshold) {
  return !!row && row.id !== "home" && Math.abs(dy) >= threshold
}

// Where a row dragged `dy` from `from` would drop, rows being `pitch` apart.
export function dropIndex(from, dy, pitch, count) {
  const to = from + Math.round(dy / Math.max(1, pitch))
  return Math.max(1, Math.min(count - 1, to))
}

// How far the row at `index` moves aside while another is dragged from
// `from` to `to`, to open the gap it would drop into.
export function dragShift(index, from, to, pitch) {
  if (from < 0 || index === from) return 0
  if (from < to && index > from && index <= to) return -pitch
  if (to < from && index >= to && index < from) return pitch
  return 0
}

// The tabs as the bar shows them: each numbered tab after the numbers before
// it that no tab has, as Omarchy shows its empty workspaces, faded. One empty
// number shows as itself; two or more in a row as one `…`, which goes to the
// first. Each is { tab, index } for the tab at `index`, or { gap, run,
// before } for the empty number `gap` (the first of a run, if `run`) before
// the tab at `before`. No gaps after the last tab, nor among those without a
// number. Only `home`'s have gaps to show (`withGaps`): a space's tabs are
// numbered again as one ends (`space renumber`), so a gap there is gone in a
// moment.
export function tabCells(tabs, withGaps) {
  const cells = []
  let last = 0
  tabs.forEach((tab, index) => {
    if (withGaps && tab.slot > 0) {
      if (tab.slot > last + 1) cells.push({ gap: last + 1, run: tab.slot > last + 2, before: index })
      last = Math.max(last, tab.slot)
    }
    cells.push({ tab, index })
  })
  return cells
}

// The room the empty numbers take before each tab, from the cells' widths and
// the row's spacing: what a tab dragged over them passes as well.
export function tabGaps(cells, widths, spacing) {
  const gaps = []
  let room = 0
  cells.forEach((cell, i) => {
    if (cell.tab) {
      gaps.push(room)
      room = 0
    } else {
      room += (widths[i] || 0) + spacing
    }
  })
  return gaps
}

// How far a tab dragged `dx` from `from` goes, kept among the tabs, which are
// `widths` wide and `spacing` apart, with `gaps` of empty numbers before
// each.
export function tabDragOffset(widths, from, dx, spacing, gaps) {
  const gap = (i) => (gaps && gaps[i]) || 0
  let left = 0
  for (let i = 0; i < from; i++) left += widths[i] + spacing + gap(i + 1)
  let right = 0
  for (let i = from + 1; i < widths.length; i++) right += gap(i) + widths[i] + spacing
  return Math.max(-left, Math.min(right, dx))
}

// Where it would drop: past each tab whose middle its leading edge has
// crossed, as tabs aren't equally wide.
export function tabDropIndex(widths, from, dx, spacing, gaps) {
  const gap = (i) => (gaps && gaps[i]) || 0
  let to = from
  let reach = 0
  if (dx > 0) {
    for (let i = from + 1; i < widths.length; i++) {
      if (dx <= reach + gap(i) + spacing + widths[i] / 2) break
      reach += gap(i) + spacing + widths[i]
      to = i
    }
  } else {
    for (let i = from - 1; i >= 0; i--) {
      if (-dx <= reach + gap(i + 1) + spacing + widths[i] / 2) break
      reach += gap(i + 1) + spacing + widths[i]
      to = i
    }
  }
  return to
}

// How far each tab moves aside while the one at `from` is dragged to `to`,
// and each tab's empty numbers before it: to where they will be once it
// drops. The numbers stay with their places, as the tabs' numbers do, so
// they move only as much as the tabs before them change width.
export function tabShifts(widths, from, to, spacing, gaps) {
  const count = widths.length
  const none = { tabs: widths.map(() => 0), gaps: widths.map(() => 0) }
  if (from < 0 || to < 0 || from === to) return none
  const gap = (i) => (gaps && gaps[i]) || 0
  const order = moveRow(widths.map((_, i) => i), from, to)
  // Where each place starts, with the tabs in an order.
  const starts = (list) => {
    const out = []
    let x = 0
    for (let p = 0; p < count; p++) {
      x += gap(p)
      out.push(x)
      x += widths[list[p]] + spacing
    }
    return out
  }
  const before = starts(widths.map((_, i) => i))
  const after = starts(order)
  const tabs = widths.map(() => 0)
  order.forEach((tab, p) => { tabs[tab] = tab === from ? 0 : after[p] - before[tab] })
  return { tabs, gaps: before.map((x, p) => gap(p) ? after[p] - x : 0) }
}

// The tabs once `space tab reorder` has moved the one at `from` to
// `to`: the same numbers, with what's on them moved along.
export function reorderTabs(model, from, to) {
  return {
    space: model.space,
    tabs: moveRow(model.tabs, from, to).map((tab, i) => Object.assign({}, tab, { id: model.tabs[i].id, slot: model.tabs[i].slot })),
  }
}

// Whether two lists of tabs show the same, whatever their agents are doing.
export function sameTabs(a, b) {
  return a.space === b.space && a.tabs.length === b.tabs.length && a.tabs.every((tab, i) => {
    const other = b.tabs[i]
    return tab.slot === other.slot && tab.label === other.label && tab.windows === other.windows
      && tab.active === other.active
  })
}

// The rows in an order they were dragged into, by their ids, that `space
// watch` hasn't printed yet. An order of other spaces than these says nothing.
export function ordered(rows, order) {
  if (!order || order.length !== rows.length) return rows
  const out = order.map((id) => rows.find((row) => row.id === id))
  return out.every(Boolean) ? out : rows
}

// Whether the rows are in that order, or no longer can be.
export function orderSettled(rows, order) {
  return ordered(rows, order).every((row, i) => row === rows[i])
}

// The rows with the one at `from` moved to `to`.
export function moveRow(rows, from, to) {
  const out = rows.slice()
  const [row] = out.splice(from, 1)
  out.splice(to, 0, row)
  return out
}

// The rows with the space at `from` moved to where `to` is, taking the spaces
// nested under it along, as `space reorder` does: the order Spaces will
// print, so the list can show it at once.
export function moveSpace(rows, from, to) {
  const row = rows[from]
  if (!row || from === to || !rows[to]) return rows.slice()
  const block = rows.filter((r, i) => i === from || (r.parent && r.parent === row.id))
  const target = rows[to]
  const rest = rows.filter((r) => !block.includes(r))
  let at = rest.indexOf(target)
  if (at < 0) return rows.slice()
  // Down, it goes after the target and what's nested under it; up, before.
  if (to > from) {
    at += 1
    while (at < rest.length && target.parent === "" && rest[at].parent === target.id) at++
  }
  rest.splice(at, 0, ...block)
  return rest
}

function normalizeAddress(raw) {
  const s = String(raw || "").trim()
  if (!s) return ""
  const addr = s.startsWith("0x") || s.startsWith("0X") ? "0x" + s.slice(2) : "0x" + s
  return /^0x[0-9a-fA-F]+$/.test(addr) ? addr : ""
}

// Parses a `dragWindow` shell call from `hypr/omarchy-spaces.lua`:
//   "start <id> <address> [class...]"
//   "end <id> <address> <monitor> <x> <y>"
//   "cancel <id> <address>"
export function parseDragCommand(arg) {
  const parts = String(arg || "").trim().split(/\s+/)
  if (parts.length < 3) return null
  const action = parts[0]
  const id = parts[1]
  const address = normalizeAddress(parts[2])
  if (!id || !address) return null
  if (action === "start") {
    return { action, id, address, appClass: parts.slice(3).join(" ") }
  }
  if (action === "end") {
    if (parts.length !== 6) return null
    const x = Number(parts[4])
    const y = Number(parts[5])
    if (!Number.isFinite(x) || !Number.isFinite(y)) return null
    return { action, id, address, monitor: parts[3], x, y }
  }
  if (action === "cancel") {
    return { action, id, address }
  }
  return null
}

// Parses Hyprland's `cursorpos` ("393, 387") or `j/cursorpos` (`{"x":393,"y":387}`)
// reply into `{ x, y }`.
export function parseCursorPos(text) {
  const s = String(text || "").trim()
  const json = s.match(/"x"\s*:\s*(-?\d+(?:\.\d+)?)[\s\S]*?"y"\s*:\s*(-?\d+(?:\.\d+)?)/)
  if (json) {
    const x = Number(json[1])
    const y = Number(json[2])
    return Number.isFinite(x) && Number.isFinite(y) ? { x, y } : null
  }
  const match = s.match(/^(-?\d+(?:\.\d+)?)\s*,\s*(-?\d+(?:\.\d+)?)$/)
  if (!match) return null
  const x = Number(match[1])
  const y = Number(match[2])
  return Number.isFinite(x) && Number.isFinite(y) ? { x, y } : null
}

// Maps global logical pointer coordinates `(gx, gy)` to the screen containing
// them, returning `{ name, x, y }` in that screen's logical coordinates.
export function screenAtPoint(screens, gx, gy) {
  if (!screens) return null
  for (let i = 0; i < screens.length; i++) {
    const s = screens[i]
    if (!s) continue
    if (gx >= s.x && gx < s.x + s.width && gy >= s.y && gy < s.y + s.height) {
      return { name: String(s.name || ""), x: gx - s.x, y: gy - s.y }
    }
  }
  return null
}

// ---------------------------------------------------------------- groups
//
// When providers report groups (`groups/<id>.json`) or any space has
// `meta.group`, the sidebar puts headers over the spaces: `This computer`
// over ungrouped ones, and each group's over its own. Spaces lists them in
// that order already, each group's together (`group_rank` in `live.rs`), and
// `space next`, `space prev` and `space go --nth` follow it, so the sidebar
// only adds headers where the group changes and never reorders the spaces.
// Folding a group only hides its spaces here: keys still go to them.

// The group id a space belongs to (`meta.group`), or "" for local spaces.
// `home` always stays on this computer.
export function spaceGroup(row) {
  if (!row || row.id === "home") return ""
  const value = row.meta && typeof row.meta.group === "string" ? row.meta.group.trim() : ""
  return value
}

// Whether the sidebar should show group headers.
export function hasGroups(rows, groups) {
  if (Array.isArray(groups) && groups.length > 0) return true
  return Array.isArray(rows) && rows.some((row) => spaceGroup(row) !== "")
}

// The header for group `id`: this computer's, a reported group's, or a
// plain one for a group no provider reports now (its provider stopped,
// say), so its spaces don't look like this computer's. Local labels use
// persistent display names when present.
function groupSection(id, reported, groupNames) {
  if (id === "") {
    return { id: "", label: "This computer", icon: LOCAL_GROUP_ICON, online: null, status: "", newCommand: ["space", "new"], local: true, at: -1 }
  }
  const local = isLocalGroup(id)
  const icon = local ? LOCAL_GROUP_ICON : REMOTE_GROUP_ICON
  const at = reported.findIndex((g) => g.id === id)
  if (at < 0) {
    return { id, label: groupLabel(id, reported, groupNames), icon, online: null, status: "", newCommand: [], local, at: Infinity }
  }
  const g = reported[at]
  return {
    id,
    label: groupLabel(id, reported, groupNames),
    icon: g.icon || icon,
    online: g.online,
    status: g.status || "",
    newCommand: Array.isArray(g.newCommand) ? g.newCommand : [],
    local,
    at,
  }
}

// Builds the flat display list for the sidebar, the spaces in `rows`' order:
// - When searching: matching space items flat (across all groups, even folded).
// - When ungrouped: plain space items.
// - When grouped: a `{ kind: "group" }` header wherever the group changes,
//   `{ kind: "space" }` rows, and `{ kind: "empty" }` rows for open groups
//   with no spaces yet that have a `newCommand`. A folded group shows none
//   of its spaces, not even the one you're in.
export function sidebarItems(rows, groups, collapsedIds, filterText, groupNames) {
  const list = Array.isArray(rows) ? rows : []
  const query = String(filterText || "").trim()
  if (query) {
    // A search's results stand on their own, unnested.
    return filterRows(list, query).map((row) => ({
      kind: "space",
      key: "space:" + row.id,
      group: spaceGroup(row),
      parent: "",
      depth: 0,
      row,
    }))
  }
  // Spaces nests a space one level, right below the space it names.
  const spaceItem = (row, group) => {
    const parent = typeof row.parent === "string" ? row.parent : ""
    return { kind: "space", key: "space:" + row.id, group, parent, depth: parent ? 1 : 0, row }
  }
  const reported = Array.isArray(groups) ? groups : []
  if (!hasGroups(list, reported)) {
    return list.map((row) => spaceItem(row, ""))
  }
  const collapsed = new Set(Array.isArray(collapsedIds) ? collapsedIds.map(String) : [])

  // Runs of spaces in one group, as `rows` has them.
  const runs = []
  for (const row of list) {
    const id = spaceGroup(row)
    const last = runs[runs.length - 1]
    if (last && last.section.id === id) last.rows.push(row)
    else runs.push({ section: groupSection(id, reported, groupNames), rows: [row] })
  }
  // A reported group with no spaces yet, for its `+`: after the groups
  // reported before it, as Spaces would list its first space.
  const present = new Set(runs.map((run) => run.section.id))
  reported.forEach((g) => {
    if (present.has(g.id)) return
    present.add(g.id)
    const section = groupSection(g.id, reported, groupNames)
    let at = 0
    runs.forEach((run, i) => { if (run.section.at < section.at) at = i + 1 })
    runs.splice(at, 0, { section, rows: [] })
  })

  const out = []
  const keys = new Map()
  runs.forEach(({ section, rows: mine }, i) => {
    const base = "group:" + (section.id || "local")
    const seen = keys.get(base) || 0
    keys.set(base, seen + 1)
    const isCollapsed = collapsed.has(section.id)
    out.push({
      kind: "group",
      key: seen ? base + "#" + seen : base,
      id: section.id,
      label: section.label,
      icon: section.icon,
      online: section.online,
      status: section.status,
      newCommand: section.newCommand,
      local: section.local,
      first: i === 0,
      collapsed: isCollapsed,
      count: mine.length,
    })
    for (const row of isCollapsed ? [] : mine) {
      out.push(spaceItem(row, section.id))
    }
    if (!isCollapsed && mine.length === 0 && section.newCommand.length > 0 && section.online !== false) {
      out.push({
        kind: "empty",
        key: "empty:" + (section.id || "local"),
        id: section.id,
        group: section.id,
        label: section.local ? "New space" : "New space there",
        online: section.online,
        local: section.local,
        newCommand: section.newCommand,
      })
    }
  })
  return out
}

// The space rows currently shown in `items`, in display order.
export function sidebarSpaces(items) {
  return (Array.isArray(items) ? items : [])
    .filter((item) => item && item.kind === "space")
    .map((item) => item.row)
}

// Each of `items` by a key no other has: its own `key`, numbered when it
// repeats.
export function itemKeys(items) {
  const seen = new Map()
  return (Array.isArray(items) ? items : []).map((item, i) => {
    const base = item && item.key ? String(item.key) : "#" + i
    const n = seen.get(base) || 0
    seen.set(base, n + 1)
    return n ? base + "#" + n : base
  })
}

// Brings a ListModel of { key, json } to `items` in place: what's gone is
// removed, what's new inserted, the rest moved and, when it changed, updated.
// A row that stays keeps its delegate, so the one under the pointer isn't
// remade (and its hover lost) on each line of `space watch`.
export function syncModel(model, items) {
  const list = Array.isArray(items) ? items : []
  const keys = itemKeys(list)
  const want = new Set(keys)
  for (let i = model.count - 1; i >= 0; i--) {
    if (!want.has(model.get(i).key)) model.remove(i, 1)
  }
  keys.forEach((key, i) => {
    const json = JSON.stringify(list[i])
    let at = -1
    for (let j = i; j < model.count; j++) {
      if (model.get(j).key === key) { at = j; break }
    }
    if (at < 0) {
      model.insert(i, { key, json })
      return
    }
    if (at !== i) model.move(at, i, 1)
    if (model.get(i).json !== json) model.setProperty(i, "json", json)
  })
}

// The index in `items` of space `spaceId`, or -1 when hidden/absent.
export function itemIndexOfSpace(items, spaceId) {
  if (!spaceId || !Array.isArray(items)) return -1
  return items.findIndex((item) => item && item.kind === "space" && item.row && item.row.id === spaceId)
}

// The `[min, max]` contiguous range a dragged space item can drop in: a
// nested space among the others under its parent, any other among its group's
// spaces. `home` stays pinned and cannot be dragged or passed over.
export function groupDragBounds(items, from) {
  if (!Array.isArray(items) || from < 0 || from >= items.length) return null
  const item = items[from]
  if (!item || item.kind !== "space" || !item.row || item.row.id === "home") return null
  const group = item.group
  const parent = item.parent || ""
  const inScope = (other) => {
    if (!other || other.kind !== "space" || !other.row || other.row.id === "home" || other.group !== group) return false
    return !parent || (other.parent || "") === parent
  }
  let min = from
  while (min > 0 && inScope(items[min - 1])) min--
  let max = from
  while (max + 1 < items.length && inScope(items[max + 1])) max++
  return { min, max }
}

// Where a dragged space item lands, given the item it's over: a space at the
// top goes past whole spaces and what's nested under them, never between a
// space and its nested ones, as Spaces would put it there anyway.
export function snapDrop(items, from, to) {
  const item = Array.isArray(items) ? items[from] : null
  const over = Array.isArray(items) ? items[to] : null
  if (!item || !over || item.parent || from === to) return to
  // The space at the top that `over` is, or is nested under.
  let top = to
  if (over.parent) {
    while (top > 0 && items[top] && items[top].parent) top--
  }
  if (top === from) return from
  if (to < from) return top
  let end = top
  while (end + 1 < items.length && items[end + 1] && items[end + 1].parent && items[end + 1].parent === items[top].row.id) end++
  return end
}

// Clamps a dragged item's target index within `[min, max]`.
export function dropIndexInBounds(from, dy, pitch, min, max) {
  const to = from + Math.round(dy / Math.max(1, pitch))
  return Math.max(min, Math.min(max, to))
}

// Where a dragged space item would drop, given the item under the pointer:
//   { action: "reorder", from, to, over, group } within its group (preserving
//     nesting), or
//   { action: "group", from, to: -1, over, group } to another local group
//     when over a group header, empty row or a member row of that group, or
//   { action: "none", from, to: -1, over, group: "" }.
// A header/row of the dragged space's own group is not a group change; same
// group reorder stays on member rows. Local spaces only move among local
// groups, and provider-owned spaces only reorder within their own host group:
// never across the local/remote boundary or between hosts. `home` still can't
// drag or be passed.
export function groupDropTarget(items, from, overIndex) {
  const list = Array.isArray(items) ? items : []
  const over = overIndex >= 0 ? list[overIndex] : null
  const none = { action: "none", from, to: -1, over: -1, group: "" }
  const source = list[from]
  if (!source || source.kind !== "space" || !source.row || source.row.id === "home") return none
  if (!over) return none
  const sourceGroup = String(source.group || "")
  const sourceHost = spaceHost(source.row)
  const hostOfGroup = (target) => {
    if (groupProvider(target)) return target
    for (const item of list) {
      if (!item || item.kind !== "space" || !item.row) continue
      if (String(item.group || "") !== target) continue
      const host = spaceHost(item.row)
      if (host) return host
    }
    return ""
  }
  if (over.kind === "group" || over.kind === "empty") {
    const target = String(over.kind === "group" ? over.id || "" : over.group || "")
    if (target === sourceGroup) return none
    if (sourceHost !== "" || hostOfGroup(target) !== "" || !isLocalGroup(target)) return none
    return { action: "group", from, to: -1, over: overIndex, group: target }
  }
  if (over.kind !== "space" || !over.row) return none
  const targetGroup = String(over.group || "")
  const targetHost = spaceHost(over.row)
  if (targetGroup !== sourceGroup) {
    if (sourceHost !== "" || targetHost !== "" || !isLocalGroup(targetGroup)) return none
    return { action: "group", from, to: -1, over: overIndex, group: targetGroup }
  }
  if (sourceHost !== targetHost) return none
  if (over.row.id === source.row.id) return none
  if (source.parent) {
    if ((over.parent || "") !== source.parent) return none
    return { action: "reorder", from, to: overIndex, over: overIndex, group: sourceGroup }
  }
  if (over.row.id === "home") return none
  const to = snapDrop(list, from, overIndex)
  if (to === from || !list[to] || list[to].kind !== "space") return none
  return { action: "reorder", from, to, over: overIndex, group: sourceGroup }
}

// Parses a newline-separated collapsed-groups state file.
export function parseCollapsedGroups(text) {
  return String(text || "")
    .split("\n")
    .map((line) => line.trim())
    .filter(Boolean)
    .map((line) => (line === "__local__" ? "" : line))
}

// Formats collapsed group ids for the state file (empty string for local is
// stored as `__local__`).
export function formatCollapsedGroups(ids) {
  return (Array.isArray(ids) ? ids : [])
    .map((id) => (id === "" ? "__local__" : String(id)))
    .join("\n")
}
