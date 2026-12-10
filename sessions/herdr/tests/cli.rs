use std::fs;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

fn space_herdr_bin() -> &'static str {
    env!("CARGO_BIN_EXE_space-herdr")
}

fn write_exec(path: &Path, content: &str) {
    fs::write(path, content).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// Mock `hc` binary backed by a shared JSON state file in `state_file`,
/// logging every RPC and attach call so tests can assert exact requests.
fn write_mock_hc(dir: &Path, state_file: &Path, log_file: &Path) -> PathBuf {
    let script = dir.join("mock-hc");
    write_exec(
        &script,
        &format!(
            r#"#!/usr/bin/env python3
import fcntl, json, os, sys, time

STATE_PATH = {state:?}
LOG_PATH = {log:?}

def load_state():
    with open(STATE_PATH, "r") as f:
        return json.load(f)

def with_state(fn):
    with open(STATE_PATH, "r+") as f:
        fcntl.flock(f, fcntl.LOCK_EX)
        st = json.load(f)
        res = fn(st)
        f.seek(0)
        f.truncate()
        json.dump(st, f)
        f.flush()
        return res

def log(entry):
    with open(LOG_PATH, "a") as f:
        f.write(json.dumps(entry) + "\n")

cmd = sys.argv[1] if len(sys.argv) > 1 else ""

if cmd == "connect":
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        req = json.loads(line)
        rid = req["id"]
        method = req["method"]
        params = req.get("params", {{}})
        log({{"rpc": method, "params": params}})

        def handle(st):
            if method == "terminal.run":
                st["next_id"] = st.get("next_id", 1) + 1
                prefix = f"{{params['on']}}/" if params.get("on") else ""
                addr = f"{{prefix}}t{{st['next_id']}}"
                term = {{
                    "address": addr,
                    "state": "live",
                    "pid": 1234,
                    "cwd": params.get("cwd", "/tmp"),
                    "labels": params.get("labels", {{}}),
                    "foreground": None,
                }}
                st["terminals"][addr] = term
                return {{"result": {{"address": addr, "state": "live"}}}}
            if method == "machine.list":
                return {{"result": {{"machines": list(st.get("machines", {{}}).values())}}}}
            if method == "machine.connect":
                m = st.get("machines", {{}}).get(params["machine"], {{"name": params["machine"], "target": params["machine"], "state": "connected"}})
                return {{"result": m}}
            if method == "machine.rm":
                st.get("machines", {{}}).pop(params["machine"], None)
                return {{"result": {{"removed": True}}}}
            if method == "terminal.list":
                return {{"result": {{"terminals": list(st["terminals"].values())}}}}
            if method == "terminal.get":
                t = st["terminals"].get(params["terminal"])
                if not t:
                    return {{"error": {{"code": -1, "message": f'no terminal "{{params["terminal"]}}"', "data": {{"kind": "not_found"}}}}}}
                return {{"result": t}}
            if method == "terminal.kill":
                t = st["terminals"].pop(params["terminal"], None)
                if not t:
                    return {{"error": {{"code": -1, "message": "not found", "data": {{"kind": "not_found"}}}}}}
                return {{"result": t}}
            if method == "terminal.label":
                t = st["terminals"].get(params["terminal"])
                if not t:
                    return {{"error": {{"code": -1, "message": "not found", "data": {{"kind": "not_found"}}}}}}
                t.setdefault("labels", {{}}).update(params.get("labels", {{}}))
                return {{"result": t}}
            if method == "doc.get":
                return {{"result": {{"value": st["doc"], "version": st["doc_version"]}}}}
            if method == "doc.set":
                if params["version"] != st["doc_version"]:
                    return {{"error": {{"code": -1, "message": "conflict", "data": {{"kind": "conflict"}}}}}}
                st["doc"] = params["value"]
                st["doc_version"] += 1
                return {{"result": {{"version": st["doc_version"]}}}}
            return {{"result": {{}}}}

        resp = with_state(handle)
        resp["jsonrpc"] = "2.0"
        resp["id"] = rid
        print(json.dumps(resp), flush=True)
elif cmd == "events":
    st = load_state()
    print(json.dumps({{"channel": None, "seq": 1, "terminals": list(st["terminals"].values())}}), flush=True)
    # Keep stream alive until killed, emitting any scripted extra events.
    for ev in st.get("extra_hc_events", []):
        time.sleep(0.05)
        print(json.dumps(ev), flush=True)
    while True:
        time.sleep(0.2)
elif cmd == "attach":
    # Snapshot any live windows/*.json file while attach is running.
    win_dir = os.path.join(os.environ.get("XDG_RUNTIME_DIR", ""), "omarchy-spaces", "windows")
    reports = []
    if os.path.isdir(win_dir):
        for name in sorted(os.listdir(win_dir)):
            if name.endswith(".json"):
                with open(os.path.join(win_dir, name)) as rf:
                    reports.append(json.load(rf))
    log({{"attach": sys.argv[2:], "reports": reports}})
    time.sleep(0.05)
    sys.exit(0)
elif cmd == "machine" and len(sys.argv) >= 3 and sys.argv[2] == "add":
    target = sys.argv[-1]
    name = target.split("@")[-1].split(":")[0]
    def add_m(st):
        st.setdefault("machines", {{}})[name] = {{
            "name": name, "target": target, "id": f"id-{{name}}", "host": name, "version": "0.1.23", "state": "connected"
        }}
        return st["machines"][name]
    m = with_state(add_m)
    print(json.dumps(m), flush=True)
    sys.exit(0)
else:
    sys.exit(1)
"#,
            state = state_file.to_string_lossy(),
            log = log_file.to_string_lossy(),
        ),
    );
    script
}

fn read_jsonl(path: &Path) -> Vec<Value> {
    let Ok(text) = fs::read_to_string(path) else {
        return Vec::new();
    };
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

#[test]
fn attach_exits_immediately_when_terminal_is_gone() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state.json");
    let log = dir.path().join("hc.log");
    fs::write(
        &state,
        serde_json::to_string(&json!({
            "terminals": {},
            "doc": {"spaces": []},
            "doc_version": 0
        }))
        .unwrap(),
    )
    .unwrap();
    let mock_hc = write_mock_hc(dir.path(), &state, &log);

    let out = Command::new(space_herdr_bin())
        .args(["attach", "t999"])
        .env("SPACES_HC_BIN", &mock_hc)
        .env("XDG_RUNTIME_DIR", dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "expected exit 0 for missing terminal, got {:?}: {}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    let entries = read_jsonl(&log);
    assert!(entries.iter().any(|e| e["rpc"] == "terminal.get"));
    assert!(!entries.iter().any(|e| e.get("attach").is_some()));
}

#[test]
fn shell_creates_terminal_updates_doc_claims_window_and_sets_meta() {
    let dir = tempfile::tempdir().unwrap();
    let workdir = dir.path().join("project");
    fs::create_dir_all(&workdir).unwrap();
    let state = dir.path().join("state.json");
    let hc_log = dir.path().join("hc.log");
    let space_log = dir.path().join("space.log");
    fs::write(
        &state,
        serde_json::to_string(&json!({
            "next_id": 0,
            "terminals": {},
            "doc": {"spaces": []},
            "doc_version": 0
        }))
        .unwrap(),
    )
    .unwrap();
    let mock_hc = write_mock_hc(dir.path(), &state, &hc_log);

    let mock_space = dir.path().join("mock-space");
    write_exec(
        &mock_space,
        &format!(
            r#"#!/usr/bin/env python3
import json, sys
with open({log:?}, "a") as f:
    f.write(json.dumps(sys.argv[1:]) + "\n")
args = sys.argv[1:]
if args[:2] == ["current", "--json"]:
    print(json.dumps({{"space": "s1", "tab": "s1:1", "window": "0x9", "source": "focus"}}))
elif args[:2] == ["ls", "--json"]:
    print(json.dumps({{"spaces": [{{"id": "s1", "label": "myproj", "named": True, "meta": {{}}, "windows": [], "tabs": [{{"id": "s1:1", "label": "code", "named": True}}]}}]}}))
"#,
            log = space_log.to_string_lossy(),
        ),
    );

    let out = Command::new(space_herdr_bin())
        .arg("shell")
        .current_dir(&workdir)
        .env("SPACES_HC_BIN", &mock_hc)
        .env("SPACES_BIN", &mock_space)
        .env("SPACE_ID", "s1")
        .env("OSC7577_TOKEN", "secret-outer-token")
        .env("XDG_RUNTIME_DIR", dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "shell failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let hc_entries = read_jsonl(&hc_log);
    let run_call = hc_entries
        .iter()
        .find(|e| e["rpc"] == "terminal.run")
        .expect("terminal.run called");
    assert_eq!(
        run_call["params"]["cwd"],
        workdir.to_string_lossy().as_ref()
    );
    assert_eq!(run_call["params"]["env"]["SPACE_ID"], "s1");
    assert!(
        run_call["params"]["env"].get("OSC7577_TOKEN").is_none(),
        "OSC7577_TOKEN must never be forwarded into inner terminal"
    );

    let attach_call = hc_entries
        .iter()
        .find(|e| e.get("attach").is_some())
        .expect("hc attach invoked");
    let reports = attach_call["reports"].as_array().unwrap();
    assert_eq!(reports.len(), 1);
    assert_eq!(
        reports[0]["session"],
        json!({"provider": "herdr", "token": "t1"})
    );

    // Window report is cleaned up after attach exits.
    let win_dir = dir.path().join("omarchy-spaces").join("windows");
    let remaining: Vec<_> = fs::read_dir(&win_dir)
        .into_iter()
        .flatten()
        .flatten()
        .collect();
    assert!(remaining.is_empty(), "window report should be cleaned up");

    // `herdr-app` doc received the new space and tab.
    let final_state: Value = serde_json::from_str(&fs::read_to_string(&state).unwrap()).unwrap();
    assert_eq!(final_state["doc"]["spaces"][0]["id"], "spaces-s1");
    assert_eq!(final_state["doc"]["spaces"][0]["name"], "myproj");
    assert_eq!(final_state["doc"]["spaces"][0]["tabs"][0]["name"], "code");

    // `space meta set -s s1 herdr.space spaces-s1` was called.
    let space_calls = read_jsonl(&space_log);
    assert!(space_calls.contains(&json!([
        "meta",
        "set",
        "-s",
        "s1",
        "herdr.space",
        "spaces-s1"
    ])));
}

#[test]
fn shell_joins_sibling_tab_when_split_anchor_present() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state.json");
    let hc_log = dir.path().join("hc.log");
    let space_log = dir.path().join("space.log");
    fs::write(
        &state,
        serde_json::to_string(&json!({
            "next_id": 1,
            "terminals": {
                "t1": {"address": "t1", "state": "live", "cwd": "/tmp", "labels": {"herdr.space": "spaces-s1"}}
            },
            "doc": {
                "spaces": [{
                    "id": "spaces-s1",
                    "name": "app",
                    "folder": "/tmp",
                    "tabs": [{
                        "id": "tb-1",
                        "name": "main",
                        "root": {
                            "id": "tb-1",
                            "type": "row",
                            "children": [{"id": "p-1", "type": "block", "content": {"terminal": "t1"}}]
                        }
                    }]
                }]
            },
            "doc_version": 1
        }))
        .unwrap(),
    )
    .unwrap();
    let mock_hc = write_mock_hc(dir.path(), &state, &hc_log);

    let mock_space = dir.path().join("mock-space");
    write_exec(
        &mock_space,
        &format!(
            r#"#!/usr/bin/env python3
import json, sys
with open({log:?}, "a") as f:
    f.write(json.dumps(sys.argv[1:]) + "\n")
args = sys.argv[1:]
if args[:2] == ["current", "--json"]:
    print(json.dumps({{"space": "s1", "tab": "s1:1", "window": "0x2", "source": "focus"}}))
elif args[:2] == ["ls", "--json"]:
    print(json.dumps({{"spaces": [{{
        "id": "s1", "label": "app", "named": True,
        "meta": {{"herdr.space": "spaces-s1"}},
        "windows": [
            {{"address": "0x1", "tab": "s1:1", "class": "foot", "session": {{"provider": "herdr", "token": "t1"}}}},
            {{"address": "0x2", "tab": "s1:1", "class": "foot"}}
        ],
        "tabs": [{{"id": "s1:1", "label": "main", "named": True}}]
    }}]}}))
"#,
            log = space_log.to_string_lossy(),
        ),
    );

    let out = Command::new(space_herdr_bin())
        .arg("shell")
        .current_dir(dir.path())
        .env("SPACES_HC_BIN", &mock_hc)
        .env("SPACES_BIN", &mock_space)
        .env("SPACE_ID", "s1")
        .env("XDG_RUNTIME_DIR", dir.path())
        .output()
        .unwrap();
    assert!(out.status.success());

    let final_state: Value = serde_json::from_str(&fs::read_to_string(&state).unwrap()).unwrap();
    let tabs = final_state["doc"]["spaces"][0]["tabs"].as_array().unwrap();
    assert_eq!(tabs.len(), 1, "split should join existing tab tb-1");
    let children = tabs[0]["root"]["children"].as_array().unwrap();
    assert_eq!(children.len(), 2);
    assert_eq!(children[1]["content"]["terminal"], "t2");
}

#[test]
fn shell_falls_back_to_local_shell_when_hc_missing() {
    let dir = tempfile::tempdir().unwrap();
    let out = Command::new(space_herdr_bin())
        .args(["shell", "--", "true"])
        .env("SPACES_HC_BIN", dir.path().join("does-not-exist-hc"))
        .env("SPACES_BIN", dir.path().join("does-not-exist-space"))
        .env("SHELL", "/bin/sh")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "fallback shell should exit 0, stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("starting local shell instead"),
        "expected fallback warning, got: {stderr}"
    );
}

#[test]
fn daemon_adopts_new_terminal_and_syncs_space_rename_end_to_end() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state.json");
    let hc_log = dir.path().join("hc.log");
    let space_log = dir.path().join("space.log");
    fs::write(
        &state,
        serde_json::to_string(&json!({
            "next_id": 2,
            "terminals": {
                "t1": {"address": "t1", "state": "live", "cwd": "/tmp", "labels": {"herdr.space": "spaces-s1"}},
                "t2": {"address": "t2", "state": "live", "cwd": "/tmp", "labels": {"herdr.space": "spaces-s1"}}
            },
            "doc": {
                "spaces": [{
                    "id": "spaces-s1",
                    "name": "app",
                    "folder": "/tmp",
                    "tabs": [
                        {"id": "tb-1", "name": "", "root": {"id": "tb-1", "type": "row", "children": [{"id": "p-1", "type": "block", "content": {"terminal": "t1"}}]}},
                        {"id": "tb-2", "name": "logs", "root": {"id": "tb-2", "type": "row", "children": [{"id": "p-2", "type": "block", "content": {"terminal": "t2"}}]}}
                    ]
                }]
            },
            "doc_version": 1
        }))
        .unwrap(),
    )
    .unwrap();
    let mock_hc = write_mock_hc(dir.path(), &state, &hc_log);

    // Mock `space` emits snapshot with `s1` holding `t1` (renamed to "webapp"),
    // so the daemon should both rename `spaces-s1` -> "webapp" in `herdr-app`
    // AND adopt `t2` into a new tab named "logs".
    let mock_space = dir.path().join("mock-space");
    write_exec(
        &mock_space,
        &format!(
            r#"#!/usr/bin/env python3
import json, sys, time
args = sys.argv[1:]
if args == ["events"]:
    print(json.dumps({{
        "version": 2, "seq": 0, "type": "snapshot", "restoring": False,
        "spaces": [{{
            "id": "s1", "label": "webapp", "named": True,
            "meta": {{"herdr.space": "spaces-s1"}},
            "windows": [{{"address": "0x1", "tab": "s1:1", "class": "foot", "session": {{"provider": "herdr", "token": "t1"}}}}],
            "tabs": [{{"id": "s1:1", "label": "zsh", "named": False}}]
        }}]
    }}), flush=True)
    while True:
        time.sleep(0.2)
else:
    with open({log:?}, "a") as f:
        f.write(json.dumps(args) + "\n")
    if args[:2] == ["tab", "new"]:
        print(json.dumps({{"id": "s1:2", "space": "s1", "window": "0x2"}}))
"#,
            log = space_log.to_string_lossy(),
        ),
    );

    // Mock Hyprland IPC socket so `hyprland_alive()` reports healthy.
    let hypr_sig = "test-sig";
    let hypr_dir = dir.path().join("hypr").join(hypr_sig);
    fs::create_dir_all(&hypr_dir).unwrap();
    let hypr_listener = UnixListener::bind(hypr_dir.join(".socket.sock")).unwrap();
    thread::spawn(move || {
        for stream in hypr_listener.incoming().flatten() {
            let mut s = stream;
            let mut buf = [0u8; 64];
            let _ = s.read(&mut buf);
            let _ = s.write_all(b"{\"id\":1}\n");
        }
    });

    let mut daemon: Child = Command::new(space_herdr_bin())
        .arg("daemon")
        .env("SPACES_HC_BIN", &mock_hc)
        .env("SPACES_BIN", &mock_space)
        .env("XDG_RUNTIME_DIR", dir.path())
        .env("HYPRLAND_INSTANCE_SIGNATURE", hypr_sig)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    // Wait up to 3s for both outbound rename and tab adoption to land.
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut adopted = false;
    let mut renamed = false;
    while Instant::now() < deadline {
        let space_calls = read_jsonl(&space_log);
        adopted = space_calls.iter().any(|args| {
            let arr = args.as_array().unwrap();
            arr.len() >= 8
                && arr[0] == "tab"
                && arr[1] == "new"
                && arr.contains(&json!("--name"))
                && arr.contains(&json!("logs"))
                && arr.contains(&json!("attach"))
                && arr.contains(&json!("t2"))
        });
        // The mock rewrites the state in place under a lock this doesn't
        // take, so a read can land mid-write: try again next round.
        if let Ok(st) = serde_json::from_str::<Value>(&fs::read_to_string(&state).unwrap()) {
            renamed = st["doc"]["spaces"][0]["name"] == "webapp";
        }
        if adopted && renamed {
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }

    let _ = daemon.kill();
    let _ = daemon.wait();

    assert!(
        renamed,
        "daemon should sync space rename s1 -> webapp into herdr-app doc"
    );
    assert!(
        adopted,
        "daemon should adopt t2 via `space tab new --name logs`, got: {:?}",
        read_jsonl(&space_log)
    );
}

#[test]
fn real_hc_ls_attach_restart_and_sighup() {
    // Skip cleanly in environments without `hc` on PATH.
    let has_hc = Command::new("hc")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !has_hc {
        return;
    }

    let dir = tempfile::tempdir().unwrap();
    let run_dir = dir.path().join("run");
    let state_dir = dir.path().join("state");
    let cfg_dir = dir.path().join("cfg");
    fs::create_dir_all(&run_dir).unwrap();
    fs::create_dir_all(&state_dir).unwrap();
    fs::create_dir_all(&cfg_dir).unwrap();

    let hc_cmd = |args: &[&str]| {
        Command::new("hc")
            .args(args)
            .env("XDG_RUNTIME_DIR", &run_dir)
            .env("XDG_STATE_HOME", &state_dir)
            .env("XDG_CONFIG_HOME", &cfg_dir)
            .env("HC_SESSION", "it-test")
            .output()
            .unwrap()
    };

    // Start a real live terminal in isolated `HC_SESSION=it-test`.
    let out = hc_cmd(&[
        "run",
        "--bg",
        "--no-parent",
        "--cwd",
        "/tmp",
        "--json",
        "--",
        "sh",
        "-c",
        "sleep 30",
    ]);
    assert!(out.status.success(), "hc run failed: {:?}", out);
    let created: Value = serde_json::from_slice(&out.stdout).unwrap();
    let addr = created["address"].as_str().unwrap().to_string();

    // 1. `space-herdr ls --json` sees it.
    let ls_out = Command::new(space_herdr_bin())
        .args(["ls", "--json"])
        .env("XDG_RUNTIME_DIR", &run_dir)
        .env("XDG_STATE_HOME", &state_dir)
        .env("XDG_CONFIG_HOME", &cfg_dir)
        .env("HC_SESSION", "it-test")
        .output()
        .unwrap();
    assert!(ls_out.status.success());
    let listed: Value = serde_json::from_slice(&ls_out.stdout).unwrap();
    assert!(
        listed
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["address"] == addr),
        "ls missing {addr}: {listed}"
    );

    // 2. Attach inside a real PTY, check `windows/<pid>.json`, survive `hc server restart`, then SIGHUP.
    let mut master_fd: libc::c_int = -1;
    let mut slave_fd: libc::c_int = -1;
    let rc = unsafe {
        libc::openpty(
            &mut master_fd,
            &mut slave_fd,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    assert_eq!(rc, 0, "openpty failed");
    let master = unsafe { OwnedFd::from_raw_fd(master_fd) };
    let slave = unsafe { OwnedFd::from_raw_fd(slave_fd) };
    let slave_in = unsafe { OwnedFd::from_raw_fd(libc::dup(slave.as_raw_fd())) };
    let slave_out = unsafe { OwnedFd::from_raw_fd(libc::dup(slave.as_raw_fd())) };
    let slave_err = unsafe { OwnedFd::from_raw_fd(libc::dup(slave.as_raw_fd())) };

    let mut cmd = Command::new(space_herdr_bin());
    cmd.args(["attach", &addr])
        .env("XDG_RUNTIME_DIR", &run_dir)
        .env("XDG_STATE_HOME", &state_dir)
        .env("XDG_CONFIG_HOME", &cfg_dir)
        .env("HC_SESSION", "it-test")
        .stdin(Stdio::from(slave_in))
        .stdout(Stdio::from(slave_out))
        .stderr(Stdio::from(slave_err));
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            libc::ioctl(0, libc::TIOCSCTTY, 0);
            Ok(())
        });
    }
    let mut child = cmd.spawn().unwrap();
    drop(slave);

    // Drain PTY master in the background so `hc attach` never blocks on stdout.
    let mut master_reader = std::fs::File::from(master);
    let drain = thread::spawn(move || {
        let mut buf = [0u8; 4096];
        while matches!(master_reader.read(&mut buf), Ok(n) if n > 0) {}
    });

    let report_path = run_dir
        .join("omarchy-spaces")
        .join("windows")
        .join(format!("{}.json", child.id()));
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline && !report_path.exists() {
        thread::sleep(Duration::from_millis(50));
    }
    assert!(
        report_path.exists(),
        "expected window report at {report_path:?}"
    );
    let rep: Value = serde_json::from_str(&fs::read_to_string(&report_path).unwrap()).unwrap();
    assert_eq!(rep["session"], json!({"provider": "herdr", "token": addr}));

    // Planned restart: `space-herdr attach` must reconnect and stay running.
    let restart = hc_cmd(&["server", "restart"]);
    assert!(restart.status.success());
    thread::sleep(Duration::from_millis(1200));
    assert!(
        child.try_wait().unwrap().is_none(),
        "space-herdr attach should survive hc server restart"
    );

    // SIGHUP: exits cleanly, removes report, leaves terminal live.
    unsafe {
        libc::kill(child.id() as libc::pid_t, libc::SIGHUP);
    }
    let exit_deadline = Instant::now() + Duration::from_secs(3);
    let status = loop {
        if let Some(st) = child.try_wait().unwrap() {
            break st;
        }
        assert!(
            Instant::now() < exit_deadline,
            "timed out waiting for SIGHUP exit"
        );
        thread::sleep(Duration::from_millis(50));
    };
    assert!(
        status.success(),
        "expected exit 0 after SIGHUP, got {status:?}"
    );
    assert!(
        !report_path.exists(),
        "window report should be cleaned up on exit"
    );

    let get_out = hc_cmd(&["get", &addr, "--json"]);
    assert!(get_out.status.success());
    let term: Value = serde_json::from_slice(&get_out.stdout).unwrap();
    assert_eq!(term["state"], "live");

    let _ = hc_cmd(&["kill", &addr]);
    let _ = hc_cmd(&["server", "stop"]);
    drop(drain);
}

#[test]
fn daemon_publishes_provider_and_machine_groups_and_adopts_remote_space() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state.json");
    let hc_log = dir.path().join("hc.log");
    let space_log = dir.path().join("space.log");
    fs::write(
        &state,
        serde_json::to_string(&json!({
            "next_id": 7,
            "machines": {
                "vps": {
                    "name": "vps",
                    "target": "root@vps",
                    "id": "m-vps",
                    "host": "vps",
                    "version": "0.1.23",
                    "state": "connected"
                }
            },
            "terminals": {
                "vps/t7": {
                    "address": "vps/t7",
                    "state": "live",
                    "cwd": "/srv/api",
                    "labels": {"herdr.space": "sp-vps"}
                }
            },
            "doc": {
                "spaces": [{
                    "id": "sp-vps",
                    "name": "api",
                    "folder": "/srv/api",
                    "tabs": [{
                        "id": "tb-1",
                        "name": "",
                        "root": {
                            "id": "tb-1",
                            "type": "row",
                            "children": [{"id": "p-1", "type": "block", "content": {"terminal": "vps/t7"}}]
                        }
                    }]
                }]
            },
            "doc_version": 1
        }))
        .unwrap(),
    )
    .unwrap();
    let mock_hc = write_mock_hc(dir.path(), &state, &hc_log);

    let mock_space = dir.path().join("mock-space");
    write_exec(
        &mock_space,
        &format!(
            r#"#!/usr/bin/env python3
import json, sys, time
args = sys.argv[1:]
if args == ["events"]:
    print(json.dumps({{"version": 2, "seq": 0, "type": "snapshot", "restoring": False, "spaces": []}}), flush=True)
    while True:
        time.sleep(0.2)
else:
    with open({log:?}, "a") as f:
        f.write(json.dumps(args) + "\n")
    if args[:1] == ["new"]:
        print(json.dumps({{"id": "s1", "tab": "s1:1", "window": "0x1"}}))
"#,
            log = space_log.to_string_lossy(),
        ),
    );

    let hypr_sig = "test-sig-remote";
    let hypr_dir = dir.path().join("hypr").join(hypr_sig);
    fs::create_dir_all(&hypr_dir).unwrap();
    let hypr_listener = UnixListener::bind(hypr_dir.join(".socket.sock")).unwrap();
    thread::spawn(move || {
        for stream in hypr_listener.incoming().flatten() {
            let mut s = stream;
            let mut buf = [0u8; 64];
            let _ = s.read(&mut buf);
            let _ = s.write_all(b"{\"id\":1}\n");
        }
    });

    let mut daemon: Child = Command::new(space_herdr_bin())
        .arg("daemon")
        .env("SPACES_HC_BIN", &mock_hc)
        .env("SPACES_BIN", &mock_space)
        .env("XDG_RUNTIME_DIR", dir.path())
        .env("HYPRLAND_INSTANCE_SIGNATURE", hypr_sig)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    let provider_path = dir
        .path()
        .join("omarchy-spaces")
        .join("providers")
        .join("herdr.json");
    let group_path = dir
        .path()
        .join("omarchy-spaces")
        .join("groups")
        .join("herdr.vps.json");

    let deadline = Instant::now() + Duration::from_secs(3);
    let mut adopted_remote = false;
    while Instant::now() < deadline {
        if provider_path.exists() && group_path.exists() {
            let calls = read_jsonl(&space_log);
            adopted_remote =
                calls.contains(&json!(["meta", "set", "-s", "s1", "herdr.machine", "vps"]))
                    && calls.contains(&json!(["meta", "set", "-s", "s1", "group", "herdr.vps"]));
            if adopted_remote {
                break;
            }
        }
        thread::sleep(Duration::from_millis(50));
    }

    assert!(provider_path.exists(), "providers/herdr.json should exist");
    let prov: Value = serde_json::from_str(&fs::read_to_string(&provider_path).unwrap()).unwrap();
    assert_eq!(prov["id"], "herdr");
    assert_eq!(prov["label"], "Herdr");

    assert!(group_path.exists(), "groups/herdr.vps.json should exist");
    let grp: Value = serde_json::from_str(&fs::read_to_string(&group_path).unwrap()).unwrap();
    assert_eq!(grp["id"], "herdr.vps");
    assert_eq!(grp["online"], true);
    assert!(
        adopted_remote,
        "expected remote space adoption with herdr.machine and group meta, got: {:?}",
        read_jsonl(&space_log)
    );

    // Clean SIGTERM removes both provider and group reports.
    unsafe {
        libc::kill(daemon.id() as libc::pid_t, libc::SIGTERM);
    }
    let _ = daemon.wait();
    assert!(
        !provider_path.exists(),
        "providers/herdr.json should be removed on shutdown"
    );
    assert!(
        !group_path.exists(),
        "groups/herdr.vps.json should be removed on shutdown"
    );
}

#[test]
fn machine_add_new_space_and_rm_work_end_to_end() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state.json");
    let hc_log = dir.path().join("hc.log");
    let space_log = dir.path().join("space.log");
    fs::write(
        &state,
        serde_json::to_string(&json!({
            "next_id": 0,
            "machines": {},
            "terminals": {},
            "doc": {"spaces": []},
            "doc_version": 0
        }))
        .unwrap(),
    )
    .unwrap();
    let mock_hc = write_mock_hc(dir.path(), &state, &hc_log);

    let mock_space = dir.path().join("mock-space");
    write_exec(
        &mock_space,
        &format!(
            r#"#!/usr/bin/env python3
import json, sys
args = sys.argv[1:]
with open({log:?}, "a") as f:
    f.write(json.dumps(args) + "\n")
if args[:1] == ["new"]:
    print(json.dumps({{"id": "s2", "tab": "s2:1", "window": "0x2"}}))
"#,
            log = space_log.to_string_lossy(),
        ),
    );

    // 1. `space-herdr machine add --check root@vps` prints `vps` on stdout.
    let add = Command::new(space_herdr_bin())
        .args(["machine", "add", "--check", "root@vps"])
        .env("SPACES_HC_BIN", &mock_hc)
        .env("XDG_RUNTIME_DIR", dir.path())
        .output()
        .unwrap();
    assert!(add.status.success(), "{add:?}");
    assert_eq!(String::from_utf8_lossy(&add.stdout).trim(), "vps");

    // 2. `space-herdr new vps --dir /srv/wt --name srv --silent --json` creates remote terminal in /srv/wt + space with group meta and prints JSON.
    let new = Command::new(space_herdr_bin())
        .args([
            "new", "vps", "--dir", "/srv/wt", "--name", "srv", "--silent", "--json",
        ])
        .env("SPACES_HC_BIN", &mock_hc)
        .env("SPACES_BIN", &mock_space)
        .env("XDG_RUNTIME_DIR", dir.path())
        .output()
        .unwrap();
    assert!(new.status.success(), "{new:?}");
    let created: Value = serde_json::from_slice(&new.stdout).unwrap();
    assert_eq!(created["id"], "s2");
    assert_eq!(created["tab"], "s2:1");
    let hc_calls = read_jsonl(&hc_log);
    let run_call = hc_calls
        .iter()
        .find(|e| e["rpc"] == "terminal.run")
        .expect("terminal.run called");
    assert_eq!(run_call["params"]["on"], "vps");
    assert_eq!(run_call["params"]["cwd"], "/srv/wt");
    let space_calls = read_jsonl(&space_log);
    let new_call = space_calls
        .iter()
        .find(|c| c[0] == "new")
        .expect("space new called");
    assert!(
        !new_call.as_array().unwrap().contains(&json!("/srv/wt")),
        "remote --dir must not be passed as local dir to `space new`: {new_call}"
    );
    assert!(space_calls.contains(&json!(["meta", "set", "-s", "s2", "herdr.machine", "vps"])));
    assert!(space_calls.contains(&json!(["meta", "set", "-s", "s2", "group", "herdr.vps"])));
    assert!(space_calls.contains(&json!([
        "meta",
        "set",
        "-s",
        "s2",
        "exec",
        r#"["space","herdr","exec","vps"]"#,
        "--json"
    ])));

    // 3. `space-herdr machine rm vps` removes machine and clears group file.
    let group_path = dir
        .path()
        .join("omarchy-spaces")
        .join("groups")
        .join("herdr.vps.json");
    fs::create_dir_all(group_path.parent().unwrap()).unwrap();
    fs::write(&group_path, "{}\n").unwrap();
    let rm = Command::new(space_herdr_bin())
        .args(["machine", "rm", "vps"])
        .env("SPACES_HC_BIN", &mock_hc)
        .env("XDG_RUNTIME_DIR", dir.path())
        .output()
        .unwrap();
    assert!(rm.status.success(), "{rm:?}");
    assert!(!group_path.exists());
}

#[test]
fn exec_runs_on_a_machine_through_hc_and_here_without_one() {
    let dir = tempfile::tempdir().unwrap();
    let hc_log = dir.path().join("hc.log");
    let fake_hc = dir.path().join("fake-hc");
    write_exec(
        &fake_hc,
        &format!(
            "#!/usr/bin/env python3\nimport json, sys\nopen({log:?}, 'a').write(json.dumps(sys.argv[1:]) + '\\n')\nsys.exit(7)\n",
            log = hc_log.to_string_lossy(),
        ),
    );

    // 1. On a machine, it's `hc exec`, whose exit code is its own.
    let remote = Command::new(space_herdr_bin())
        .args([
            "exec", "vps", "--cwd", "/srv/wt", "--", "git", "status", "--short",
        ])
        .env("SPACES_HC_BIN", &fake_hc)
        .output()
        .unwrap();
    assert_eq!(remote.status.code(), Some(7), "{remote:?}");
    assert_eq!(
        read_jsonl(&hc_log),
        [json!([
            "exec",
            "--timeout",
            "600",
            "--on",
            "vps",
            "--cwd",
            "/srv/wt",
            "--",
            "git",
            "status",
            "--short"
        ])]
    );

    // 2. Without one, it runs here, in the folder, without hc.
    let work = dir.path().join("work");
    fs::create_dir(&work).unwrap();
    let here = Command::new(space_herdr_bin())
        .args(["exec", "--cwd"])
        .arg(&work)
        .args(["--", "sh", "-c", "pwd; exit 3"])
        .env("SPACES_HC_BIN", &fake_hc)
        .output()
        .unwrap();
    assert_eq!(here.status.code(), Some(3), "{here:?}");
    assert_eq!(
        Path::new(String::from_utf8_lossy(&here.stdout).trim())
            .canonicalize()
            .unwrap(),
        work.canonicalize().unwrap()
    );
    assert_eq!(read_jsonl(&hc_log).len(), 1, "hc ran for a local exec");

    // 3. A command is required.
    let none = Command::new(space_herdr_bin())
        .args(["exec", "vps"])
        .env("SPACES_HC_BIN", &fake_hc)
        .output()
        .unwrap();
    assert!(!none.status.success());
}
