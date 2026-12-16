-- The helpers for your keys, against stubs of Hyprland and Omarchy:
--   lua hypr/tests/keys.lua

local dispatched, omarchy = {}, {}
local active = { name = "1" }

-- `hl.dsp.window.move({ ... })` and the like, as { "window.move", { ... } }.
local function dispatcher(path)
  return setmetatable({}, {
    __index = function(_, key)
      return dispatcher(path and path .. "." .. key or key)
    end,
    __call = function(_, args)
      return { path, args }
    end,
  })
end

local monitor = { name = "eDP-1", id = 0 }
-- The workspaces there are, all on that monitor.
local workspaces = {}
local function tabs(space, count)
  for key = 1, count do
    workspaces[#workspaces + 1] = { name = space .. ":" .. key, address = space .. ":" .. key, monitor = monitor }
  end
end
hl = {
  on = function() end,
  window_rule = function() end,
  dsp = dispatcher(),
  dispatch = function(action)
    dispatched[#dispatched + 1] = action
  end,
  get_active_workspace = function()
    return active
  end,
  get_active_monitor = function()
    return monitor
  end,
  get_active_window = function()
    return { address = "0x1" }
  end,
  get_monitors = function()
    return { monitor }
  end,
  get_workspaces = function()
    return workspaces
  end,
  -- A selector `name:x` means the workspace whose address is x, as Hyprland
  -- 0.57 has it: a workspace renamed keeps the one it was made with.
  get_workspace = function(selector)
    local address = tostring(selector):gsub("^name:", "")
    for _, workspace in ipairs(workspaces) do
      if workspace.address == address then
        return workspace
      end
    end
  end,
}
o = {
  shell_quote = function(value)
    return "'" .. tostring(value):gsub("'", "'\\''") .. "'"
  end,
  workspaces = {
    workspace_id = function(_, slot)
      return slot
    end,
    focus = function(slot)
      return function()
        omarchy[#omarchy + 1] = "focus " .. slot
      end
    end,
    move_window = function(slot, follow)
      return function()
        omarchy[#omarchy + 1] = "move " .. slot .. " " .. tostring(follow)
      end
    end,
    reconcile = function() end,
  },
}
package.preload["default.hypr.paths"] = function()
  return { state_home = "/nonexistent" }
end

local here = arg[0]:match("^(.*)/tests/[^/]*$") or ".."
local spaces = dofile(here .. "/omarchy-spaces.lua")

local function equal(got, want)
  if got ~= want then
    error("got " .. tostring(got) .. ", want " .. tostring(want), 2)
  end
end

-- `space`'s commands.
equal(spaces.new_space(), "space new")
equal(spaces.close_space(), "space close")
equal(spaces.next_space(), "space next")
equal(spaces.prev_space(), "space prev")
equal(spaces.go_to_space(0), "space go --nth 0")
equal(spaces.go_to_space(3), "space go --nth 3")
equal(spaces.go_to_space(-1), "space go --nth 0")
equal(spaces.new_tab(), "space tab new")
equal(spaces.next_tab(), "space tab next")
equal(spaces.prev_tab(), "space tab prev")
equal(spaces.terminal(), "space terminal || omarchy-launch-terminal")
equal(spaces.send_window("next"), "space window send 'next'")
equal(spaces.send_window("prev", false), "space window send 'prev' --silent")
equal(spaces.send_window("it's", true), "space window send 'it'\\''s'")
equal(spaces.send_tab("next"), "space tab send 'next'")

-- The plugin's.
local call = "omarchy-shell shell call com.t4t5.spaces "
equal(spaces.send_window(), call .. "sendWindow ''")
equal(spaces.send_window(nil, false), call .. "sendWindow 'silent'")
equal(spaces.send_tab(), call .. "sendTab ''")
equal(spaces.toggle_sidebar(), call .. "toggleSidebar ''")
equal(spaces.toggle_rail(), call .. "toggleRail ''")
equal(spaces.rename_space(), call .. "renameSpace ''")
equal(spaces.rename_tab(), call .. "renameTab ''")
equal(spaces.find_space().panel, "com.t4t5.spaces")

-- In `home`, Omarchy's own.
spaces.go_to_tab(3)()
spaces.move_window_to_tab(4, false)()
equal(table.concat(omarchy, ", "), "focus 3, move 4 false")
equal(#dispatched, 0)

-- A tab its selector finds goes by that, never by the workspace itself: 0.56
-- takes no workspace in a dispatch, and goes to workspace 1 instead.
-- In a space, its tabs.
active = { name = "s1:1" }
tabs("s1", 10)
tabs("s12", 10)
spaces.go_to_tab(3)()
spaces.move_window_to_tab(4)()
spaces.move_window_to_tab(5, false)()
equal(#omarchy, 2)
equal(dispatched[1][1], "focus")
equal(dispatched[1][2].workspace, "name:s1:3")
equal(dispatched[2][1], "window.move")
equal(dispatched[2][2].workspace, "name:s1:4")
equal(dispatched[2][2].follow, true)
equal(dispatched[3][2].follow, false)

-- Omarchy's workspace keys, all of them.
local bound, count = {}, 0
o.rebind = function(keys, _, action)
  bound[keys] = action
  count = count + 1
end
spaces.bind_tab_keys()
equal(count, 32)
equal(bound["SUPER + TAB"], "space tab next")
equal(bound["SUPER + SHIFT + TAB"], "space tab prev")
bound["SUPER + code:10"]()
bound["SUPER + SHIFT + code:19"]()
bound["SUPER + SHIFT + ALT + code:11"]()
local silent, follow, go = table.remove(dispatched), table.remove(dispatched), table.remove(dispatched)
equal(go[2].workspace, "name:s1:1")
equal(follow[2].workspace, "name:s1:10")
equal(follow[2].follow, true)
equal(silent[2].workspace, "name:s1:2")
equal(silent[2].follow, false)

-- A workspace something else named is `home`'s, as Omarchy has it.
for _, name in ipairs({ "web:1", "s0:1", "s1:0", "s1:251", "S1:1", "home:1" }) do
  active = { name = name }
  spaces.go_to_tab(6)()
  equal(table.remove(omarchy), "focus 6")
end
equal(#dispatched, 3)
active = { name = "s12:13" }
spaces.go_to_tab(6)()
equal(dispatched[4][2].workspace, "name:s12:6")

-- Past the last tab, a new one after it: tabs have no gaps.
workspaces = {}
tabs("s1", 2)
active = { name = "s1:2" }
spaces.go_to_tab(6)()
spaces.move_window_to_tab(9)()
equal(dispatched[5][2].workspace, "name:s1:3")
equal(dispatched[6][2].workspace, "name:s1:3")
spaces.go_to_tab(2)()
equal(dispatched[7][2].workspace, "name:s1:2")

-- Tabs `space renumber` renamed: the workspaces made as s1:2 and s1:3 are named
-- s1:1 and s1:2 now. The keys go to them by their names, as the bar shows
-- them, not to the ones whose address those names are, nor to an empty one.
workspaces = {}
for key = 1, 2 do
  workspaces[key] = { name = "s1:" .. key, address = "s1:" .. (key + 1), monitor = monitor }
end
workspaces[3] = { name = "s6:2", address = "s6:1", monitor = monitor }
workspaces[4] = { name = "s6:1", address = "s6:2", monitor = monitor }
active = workspaces[1]
local before = #dispatched
spaces.go_to_tab(1)()
spaces.go_to_tab(2)()
spaces.move_window_to_tab(1)()
spaces.move_window_to_tab(2, false)()
equal(dispatched[before + 1][2].workspace, workspaces[1])
equal(dispatched[before + 2][2].workspace, workspaces[2])
equal(dispatched[before + 3][2].workspace, workspaces[1])
equal(dispatched[before + 4][2].workspace, workspaces[2])
equal(dispatched[before + 4][2].follow, false)
-- A space whose tabs swapped names with their addresses.
active = { name = "s6:1" }
workspaces[3].monitor, workspaces[4].monitor = monitor, monitor
spaces.go_to_tab(1)()
equal(dispatched[before + 5][2].workspace, workspaces[4])
spaces.go_to_tab(2)()
equal(dispatched[before + 6][2].workspace, workspaces[3])
-- A new tab after the last: the next number is a renamed tab's address (s1:3
-- is named s1:2), so it takes the one after, which `space renumber` numbers.
active = workspaces[1]
spaces.go_to_tab(3)()
equal(dispatched[before + 7][2].workspace, "name:s1:4")
spaces.move_window_to_tab(3)()
equal(dispatched[before + 8][2].workspace, "name:s1:4")

-- Window drag-to-space bindings: tag window rule, cursor hit-test, and
-- start/end/cancel notifications without Lua polling.
local rules, execs, drag_binds = {}, {}, {}
local cursor = { x = 200, y = 200 }
local ws_windows = {}
monitor.position = { x = 0, y = 0 }
monitor.active_workspace = {
  name = "s1:1",
  get_windows = function()
    return ws_windows
  end,
}
hl.window_rule = function(rule)
  rules[#rules + 1] = rule
end
hl.exec_cmd = function(cmd)
  execs[#execs + 1] = cmd
end
hl.get_cursor_pos = function()
  return cursor
end
hl.get_monitor_at_cursor = function()
  return monitor
end
o.bind = function(keys, desc, action, opts)
  drag_binds[#drag_binds + 1] = { keys = keys, desc = desc, action = action, opts = opts or {} }
end

spaces.bind_window_drop()
equal(#rules, 1)
equal(rules[1].match.tag, "omarchy-spaces-drag")
equal(#drag_binds, 2)
equal(drag_binds[1].keys, "SUPER + mouse:272")
equal(drag_binds[1].opts.non_consuming, true)
equal(drag_binds[2].desc, nil)
equal(drag_binds[2].opts.release, true)
equal(drag_binds[2].opts.transparent, true)
equal(drag_binds[2].opts.ignore_mods, true)
equal(drag_binds[2].opts.non_consuming, true)

local press, release = drag_binds[1].action, drag_binds[2].action

-- Pressing on empty desktop or a fullscreen window starts nothing.
ws_windows = {
  { address = "0xfull", class = "mpv", at = { x = 0, y = 0 }, size = { x = 500, y = 500 }, fullscreen = 2 },
}
press()
equal(#execs, 0)

-- Pressing picks the floating window under the pointer over a tiled one beneath it.
ws_windows = {
  { address = "0xtiled", class = "kitty", at = { x = 45, y = 28 }, size = { x = 800, y = 600 }, floating = false, focus_history_id = 0 },
  { address = "0xfloat", class = "chromium", at = { x = 100, y = 100 }, size = { x = 300, y = 300 }, floating = true, focus_history_id = 1 },
}
cursor = { x = 200, y = 200 }
press()
equal(#execs, 1)
local start_id = execs[1]:match("dragWindow 'start (%S+) 0xfloat chromium'$")
assert(start_id, "unexpected start command: " .. tostring(execs[1]))

cursor = { x = 20, y = 150 }
release()
equal(#execs, 2)
equal(execs[2], call .. "dragWindow 'end " .. start_id .. " 0xfloat eDP-1 20 150'")

-- Pressing on the sidebar (outside all windows) starts nothing.
cursor = { x = 15, y = 150 }
press()
equal(#execs, 2)

-- What `space` itself calls (src/hypr.rs).
equal(type(spaces.internal.sync), "function")
equal(type(spaces.internal.show), "function")

-- Multi-monitor `[monitors]` behavior: independent spaces and ignored screens.
do
  local tmp = os.tmpname()
  os.remove(tmp)
  assert(os.execute("mkdir -p " .. o.shell_quote(tmp .. "/omarchy-spaces")))
  local monitors_file = tmp .. "/omarchy-spaces/monitors"
  local function write_monitors(text)
    if text == nil then
      os.remove(monitors_file)
      return
    end
    local f = assert(io.open(monitors_file, "w"))
    f:write(text)
    f:close()
  end

  local handlers = {}
  local edp = { name = "eDP-1", id = 0, active_workspace = { name = "1" } }
  local dp = { name = "DP-1", id = 1, active_workspace = { name = "11" } }
  local all_monitors = { edp, dp }
  local cur_mon = edp
  local all_ws = {}
  local log = {}
  local omarchy_calls = {}
  local saved_hl, saved_o, saved_paths = hl, o, package.loaded["default.hypr.paths"]

  hl = {
    on = function(event, fn)
      handlers[event] = fn
    end,
    window_rule = function() end,
    layer_rule = function() end,
    timer = function(fn) fn() end,
    get_config = function() return false end,
    config = function() end,
    dsp = dispatcher(),
    dispatch = function(action)
      log[#log + 1] = action
      if action[1] == "focus" and action[2].monitor then
        for _, m in ipairs(all_monitors) do
          if m.name == action[2].monitor then
            cur_mon = m
          end
        end
      elseif action[1] == "focus" and action[2].workspace then
        local ws = action[2].workspace
        local name = type(ws) == "table" and ws.name or tostring(ws):gsub("^name:", "")
        cur_mon.active_workspace = { name = name, monitor = cur_mon }
      end
    end,
    get_active_workspace = function() return cur_mon.active_workspace end,
    get_active_monitor = function() return cur_mon end,
    get_active_window = function() return { address = "0x1" } end,
    get_monitors = function() return all_monitors end,
    get_monitor = function(name)
      for _, m in ipairs(all_monitors) do
        if m.name == name then return m end
      end
    end,
    get_workspaces = function() return all_ws end,
    get_workspace = function() return nil end,
  }
  o = {
    shell_quote = saved_o.shell_quote,
    workspaces = {
      workspace_id = function(m, slot) return m.id * 10 + slot end,
      focus = function(slot)
        return function() omarchy_calls[#omarchy_calls + 1] = "focus " .. slot end
      end,
      move_window = function(slot)
        return function() omarchy_calls[#omarchy_calls + 1] = "move " .. slot end
      end,
      reconcile = function()
        edp.active_workspace = { name = "1", monitor = edp }
        dp.active_workspace = { name = "11", monitor = dp }
      end,
    },
  }
  package.loaded["default.hypr.paths"] = { state_home = tmp }
  local mspaces = dofile(here .. "/omarchy-spaces.lua")

  -- Default: switching eDP-1 to s1:1 pulls DP-1 along to s1:11.
  edp.active_workspace = { name = "s1:1", monitor = edp }
  handlers["workspace.active"](edp.active_workspace)
  equal(dp.active_workspace.name, "s1:11")

  -- independent = true: switching eDP-1 to s2:1 leaves DP-1 on s1:11.
  write_monitors("independent=true\n")
  edp.active_workspace = { name = "s2:1", monitor = edp }
  handlers["workspace.active"](edp.active_workspace)
  equal(dp.active_workspace.name, "s1:11")

  -- reconcile restores each independent monitor to its own space.
  all_ws = {
    { name = "s2:1", address = "s2:1", monitor = edp, get_windows = function() return {} end },
    { name = "s1:11", address = "s1:11", monitor = dp, get_windows = function() return {} end },
  }
  o.workspaces.reconcile()
  equal(edp.active_workspace.name, "s2:1")
  equal(dp.active_workspace.name, "s1:11")

  -- ignore = DP-1: switching eDP-1 leaves DP-1 alone, and tab keys on DP-1
  -- use Omarchy's own workspaces.
  write_monitors("ignore=DP-1\n")
  dp.active_workspace = { name = "11", monitor = dp }
  cur_mon = edp
  edp.active_workspace = { name = "s3:1", monitor = edp }
  handlers["workspace.active"](edp.active_workspace)
  equal(dp.active_workspace.name, "11")

  -- Focusing DP-1 and switching workspace does not pull eDP-1.
  cur_mon = dp
  dp.active_workspace = { name = "12", monitor = dp }
  handlers["workspace.active"](dp.active_workspace)
  equal(edp.active_workspace.name, "s3:1")

  -- Even if DP-1 is on a space workspace, tab keys delegate to Omarchy while ignored.
  dp.active_workspace = { name = "s3:11", monitor = dp }
  omarchy_calls = {}
  mspaces.go_to_tab(2)()
  equal(#omarchy_calls, 1)
  equal(omarchy_calls[1], "focus 2")

  -- Lone ignored monitor stays active (never locked out).
  all_monitors = { dp }
  omarchy_calls, log = {}, {}
  mspaces.go_to_tab(2)()
  equal(#omarchy_calls, 0)
  equal(log[#log][1], "focus")

  write_monitors(nil)
  os.execute("rm -rf " .. o.shell_quote(tmp))
  hl, o, package.loaded["default.hypr.paths"] = saved_hl, saved_o, saved_paths
end

-- The docs' Keys has every helper, and neither it nor the README has others.
local function documented(path)
  local file = assert(io.open(here .. "/../" .. path))
  local text = file:read("a")
  file:close()
  local names = {}
  for name in text:gmatch("spaces%.([a-z_]+)%(") do
    assert(spaces[name], path .. " has spaces." .. name .. ", which isn't there")
    names[name] = true
  end
  return names
end
documented("README.md")
local keys = documented("docs/guide/keys.md")
for name in pairs(spaces) do
  assert(name == "internal" or keys[name], "docs/guide/keys.md doesn't have spaces." .. name)
end

print("ok")
