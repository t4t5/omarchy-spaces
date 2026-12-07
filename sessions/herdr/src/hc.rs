//! Thin client over `hc connect` (plain newline-delimited JSON-RPC 2.0) and
//! `hc events --json` (newline-delimited event stream).
//!
//! Reusing the `hc` CLI avoids duplicating `herdr-core`'s binary channel
//! framing, socket discovery, `HC_SESSION` resolution, and auto-start logic.

use std::collections::BTreeMap;
use std::env;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value, json};
use space_session::is_known_shell_path;

/// Number of compare-and-swap retries on `doc.set` version conflicts.
pub const DOC_CAS_RETRIES: usize = 6;

fn null_or_default<'de, D, T>(deserializer: D) -> std::result::Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

/// Resolves the `hc` CLI binary (`SPACES_HC_BIN` overrides `hc` on `PATH`, for tests).
pub fn hc_bin() -> PathBuf {
    if let Some(path) = env::var_os("SPACES_HC_BIN").filter(|s| !s.is_empty()) {
        return PathBuf::from(path);
    }
    PathBuf::from("hc")
}

/// Builds a `Command` for `hc`, scoping `HC_SESSION` when `session` is given.
pub fn hc_command(session: Option<&str>) -> Command {
    let mut cmd = Command::new(hc_bin());
    if let Some(session) = session.filter(|s| !s.is_empty()) {
        cmd.env("HC_SESSION", session);
    }
    cmd
}

/// Foreground process metadata reported by `herdr-core`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct ForegroundInfo {
    #[serde(default)]
    pub pid: Option<u32>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default, deserialize_with = "null_or_default")]
    pub argv: Vec<String>,
    #[serde(default)]
    pub cwd: Option<String>,
}

impl ForegroundInfo {
    /// Returns the running foreground program name, or `None` when the shell
    /// itself is at its prompt.
    pub fn program(&self, shell_pid: Option<u32>, known_shells: &[String]) -> Option<String> {
        let argv0_is_shell = self
            .argv
            .first()
            .is_some_and(|p| is_known_shell_path(p.trim_start_matches('-'), known_shells));
        let is_prompt = (self.pid.is_some() && self.pid == shell_pid) || argv0_is_shell;
        if is_prompt {
            return None;
        }
        self.name
            .as_deref()
            .map(|n| n.split_once(": ").map_or(n, |(b, _)| b).trim())
            .filter(|n| !n.is_empty())
            .map(String::from)
    }
}

/// Terminal metadata returned by `terminal.list`, `terminal.get`, and `hc events`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct TerminalInfo {
    pub address: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub pid: Option<u32>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default, deserialize_with = "null_or_default")]
    pub labels: BTreeMap<String, String>,
    #[serde(default)]
    pub foreground: Option<ForegroundInfo>,
}

impl TerminalInfo {
    pub fn is_live(&self) -> bool {
        self.state == "live"
    }

    /// Remote `herdr-core` machine terminals are addressed as `<machine>/<id>`.
    pub fn is_remote(&self) -> bool {
        self.address.contains('/')
    }

    pub fn label(&self, key: &str) -> Option<&str> {
        self.labels
            .get(key)
            .map(String::as_str)
            .filter(|s| !s.is_empty())
    }

    /// Best known working directory (live foreground cwd, falling back to launch cwd).
    pub fn live_cwd(&self) -> Option<&str> {
        self.foreground
            .as_ref()
            .and_then(|fg| fg.cwd.as_deref())
            .filter(|s| !s.is_empty())
            .or_else(|| self.cwd.as_deref().filter(|s| !s.is_empty()))
    }

    pub fn foreground_program(&self, known_shells: &[String]) -> Option<String> {
        self.foreground
            .as_ref()
            .and_then(|fg| fg.program(self.pid, known_shells))
    }
}

/// Remote machine entry returned by `machine.list` and `machine.connect`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct MachineView {
    pub name: String,
    #[serde(default)]
    pub target: String,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub version: String,
    /// `connecting`, `connected`, `needs_login`, or `unreachable`.
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub session: Option<String>,
    #[serde(default)]
    pub temporary: bool,
    #[serde(default)]
    pub via: bool,
    #[serde(default)]
    pub why: Option<String>,
}

impl MachineView {
    pub fn is_connected(&self) -> bool {
        self.state == "connected"
    }

    pub fn needs_login(&self) -> bool {
        self.state == "needs_login"
    }

    /// Short status string for Spaces' sidebar group header when offline.
    pub fn sidebar_status(&self) -> Option<&'static str> {
        match self.state.as_str() {
            "connected" => None,
            "connecting" => Some("connecting"),
            "needs_login" => Some("can't log in"),
            _ => Some("offline"),
        }
    }
}

/// Parameters for starting a new `herdr-core` terminal via `terminal.run`.
#[derive(Debug, Default, Clone)]
pub struct RunOptions {
    pub cwd: Option<PathBuf>,
    pub argv: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub labels: BTreeMap<String, String>,
    pub size: Option<(u16, u16)>,
    pub keep: bool,
    pub on: Option<String>,
}

/// Structured error returned by `herdr-core` JSON-RPC calls.
#[derive(Debug)]
pub enum RpcError {
    Conflict,
    NotFound,
    Disconnected(anyhow::Error),
    Other(anyhow::Error),
}

impl RpcError {
    pub fn into_anyhow(self) -> anyhow::Error {
        match self {
            Self::Conflict => anyhow!("hc RPC failed: conflict"),
            Self::NotFound => anyhow!("hc RPC failed: not found"),
            Self::Disconnected(err) | Self::Other(err) => err,
        }
    }
}

struct HcConn {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
}

impl Drop for HcConn {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Persistent JSON-RPC 2.0 client over `hc connect` stdin/stdout.
///
/// Automatically spawns `hc connect` on demand and drops broken connections so
/// the next call reconnects cleanly across `hc server restart`.
pub struct HcClient {
    session: Option<String>,
    conn: Option<HcConn>,
}

impl HcClient {
    pub fn new(session: Option<String>) -> Self {
        Self {
            session,
            conn: None,
        }
    }

    pub fn connect(session: Option<String>) -> Result<Self> {
        let mut client = Self::new(session);
        client.ensure_connected()?;
        Ok(client)
    }

    pub fn disconnect(&mut self) {
        self.conn = None;
    }

    fn ensure_connected(&mut self) -> Result<bool> {
        if self.conn.is_some() {
            return Ok(false);
        }
        let mut cmd = hc_command(self.session.as_deref());
        cmd.arg("connect");
        if let Some(ref session) = self.session
            && !session.is_empty()
        {
            cmd.args(["--session", session]);
        }
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context("spawning `hc connect`")?;
        let stdin = child.stdin.take().context("`hc connect` has no stdin")?;
        let stdout = child.stdout.take().context("`hc connect` has no stdout")?;
        self.conn = Some(HcConn {
            child,
            stdin,
            stdout: BufReader::new(stdout),
            next_id: 0,
        });
        Ok(true)
    }

    fn send_and_recv(
        &mut self,
        method: &str,
        params: &Value,
    ) -> std::result::Result<Value, RpcError> {
        let conn = self.conn.as_mut().expect("connected");
        conn.next_id += 1;
        let id = conn.next_id;
        let req = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        if let Err(err) = writeln!(conn.stdin, "{req}").and_then(|()| conn.stdin.flush()) {
            self.conn = None;
            return Err(RpcError::Disconnected(
                anyhow::Error::from(err).context(format!("writing hc RPC {method}")),
            ));
        }

        let mut line = String::new();
        loop {
            line.clear();
            let n = match conn.stdout.read_line(&mut line) {
                Ok(n) => n,
                Err(err) => {
                    self.conn = None;
                    return Err(RpcError::Disconnected(
                        anyhow::Error::from(err).context(format!("reading hc reply for {method}")),
                    ));
                }
            };
            if n == 0 {
                self.conn = None;
                return Err(RpcError::Disconnected(anyhow!(
                    "hc connect closed connection during {method}"
                )));
            }
            if line.trim().is_empty() {
                continue;
            }
            return parse_rpc_reply(method, &line);
        }
    }

    /// Sends one JSON-RPC request. When `retry_on_stale` is true and the call
    /// reused an older connection that had dropped, reconnects once and retries.
    pub fn call_typed(
        &mut self,
        method: &str,
        params: Value,
        retry_on_stale: bool,
    ) -> std::result::Result<Value, RpcError> {
        let fresh = self.ensure_connected().map_err(RpcError::Other)?;
        match self.send_and_recv(method, &params) {
            Err(RpcError::Disconnected(_)) if !fresh && retry_on_stale => {
                self.ensure_connected().map_err(RpcError::Other)?;
                self.send_and_recv(method, &params)
            }
            other => other,
        }
    }

    pub fn run_terminal(&mut self, opts: &RunOptions) -> Result<String> {
        let mut params = Map::new();
        params.insert("no_parent".into(), json!(true));
        params.insert("rm".into(), json!(true));
        if opts.keep {
            params.insert("keep".into(), json!(true));
        }
        if let Some(ref on) = opts.on {
            params.insert("on".into(), json!(on));
        }
        if let Some(ref cwd) = opts.cwd {
            params.insert("cwd".into(), json!(cwd.to_string_lossy()));
        }
        if !opts.argv.is_empty() {
            params.insert("argv".into(), json!(opts.argv));
        }
        if !opts.env.is_empty() {
            params.insert("env".into(), json!(opts.env));
        }
        if !opts.labels.is_empty() {
            params.insert("labels".into(), json!(opts.labels));
        }
        if let Some((cols, rows)) = opts.size
            && cols > 0
            && rows > 0
        {
            params.insert("size".into(), json!({ "cols": cols, "rows": rows }));
        }

        let res = self
            .call_typed("terminal.run", Value::Object(params), false)
            .map_err(RpcError::into_anyhow)?;
        res.get("address")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .context("hc terminal.run returned no address")
    }

    pub fn list_terminals(&mut self, all: bool) -> Result<Vec<TerminalInfo>> {
        let res = self
            .call_typed("terminal.list", json!({ "all": all }), true)
            .map_err(RpcError::into_anyhow)?;
        let list = res.get("terminals").cloned().unwrap_or_else(|| json!([]));
        let terms: Vec<TerminalInfo> =
            serde_json::from_value(list).context("parsing hc terminal.list")?;
        Ok(terms)
    }

    pub fn get_terminal(&mut self, address: &str) -> Result<Option<TerminalInfo>> {
        match self.call_typed("terminal.get", json!({ "terminal": address }), true) {
            Ok(val) => {
                let term: TerminalInfo =
                    serde_json::from_value(val).context("parsing hc terminal.get")?;
                Ok(Some(term))
            }
            Err(RpcError::NotFound) => Ok(None),
            Err(err) => Err(err.into_anyhow()),
        }
    }

    /// Kills `address`, succeeding if it is already gone.
    pub fn kill_terminal(&mut self, address: &str) -> Result<()> {
        match self.call_typed("terminal.kill", json!({ "terminal": address }), false) {
            Ok(_) | Err(RpcError::NotFound) => Ok(()),
            Err(err) => Err(err.into_anyhow()),
        }
    }

    /// Sets labels on `address`. Returns `Ok(false)` if the terminal is gone.
    pub fn label_terminal(
        &mut self,
        address: &str,
        labels: &BTreeMap<String, String>,
    ) -> Result<bool> {
        if labels.is_empty() {
            return Ok(true);
        }
        match self.call_typed(
            "terminal.label",
            json!({
                "terminal": address,
                "labels": labels,
            }),
            true,
        ) {
            Ok(_) => Ok(true),
            Err(RpcError::NotFound) => Ok(false),
            Err(err) => Err(err.into_anyhow()),
        }
    }

    pub fn get_doc(&mut self, name: &str) -> Result<(Option<Value>, u64)> {
        let res = self
            .call_typed("doc.get", json!({ "name": name }), true)
            .map_err(RpcError::into_anyhow)?;
        let version = res.get("version").and_then(Value::as_u64).unwrap_or(0);
        let value = res.get("value").filter(|v| !v.is_null()).cloned();
        Ok((value, version))
    }

    pub fn set_doc(
        &mut self,
        name: &str,
        value: &Value,
        version: u64,
    ) -> std::result::Result<u64, RpcError> {
        let res = self.call_typed(
            "doc.set",
            json!({
                "name": name,
                "value": value,
                "version": version,
            }),
            false,
        )?;
        Ok(res
            .get("version")
            .and_then(Value::as_u64)
            .unwrap_or(version.saturating_add(1)))
    }

    /// Read-modify-write on document `name` with compare-and-swap retries.
    ///
    /// `mutate` receives the current JSON object (defaulting to `{}`) and
    /// returns `(changed, output)`. When `changed` is false, `doc.set` is skipped.
    pub fn update_doc<T>(
        &mut self,
        name: &str,
        mut mutate: impl FnMut(&mut Value) -> (bool, T),
    ) -> Result<T> {
        for _ in 0..DOC_CAS_RETRIES {
            let (raw, version) = self.get_doc(name)?;
            let mut value = match raw {
                Some(v) if v.is_object() => v,
                _ => json!({}),
            };
            let (changed, out) = mutate(&mut value);
            if !changed {
                return Ok(out);
            }
            match self.set_doc(name, &value, version) {
                Ok(_) => return Ok(out),
                Err(RpcError::Conflict) => continue,
                Err(err) => return Err(err.into_anyhow()),
            }
        }
        bail!("hc doc.set conflict persisted after {DOC_CAS_RETRIES} retries")
    }

    pub fn list_machines(&mut self) -> Result<Vec<MachineView>> {
        let res = self
            .call_typed("machine.list", json!({}), true)
            .map_err(RpcError::into_anyhow)?;
        let list = res.get("machines").cloned().unwrap_or_else(|| json!([]));
        let machines: Vec<MachineView> =
            serde_json::from_value(list).context("parsing hc machine.list")?;
        Ok(machines)
    }

    pub fn connect_machine(&mut self, machine: &str) -> Result<MachineView> {
        let res = self
            .call_typed("machine.connect", json!({ "machine": machine }), false)
            .map_err(RpcError::into_anyhow)?;
        serde_json::from_value(res).context("parsing hc machine.connect")
    }

    pub fn remove_machine(&mut self, machine: &str) -> Result<()> {
        match self.call_typed("machine.rm", json!({ "machine": machine }), false) {
            Ok(_) | Err(RpcError::NotFound) => Ok(()),
            Err(err) => Err(err.into_anyhow()),
        }
    }
}

fn parse_rpc_reply(method: &str, line: &str) -> std::result::Result<Value, RpcError> {
    let reply: Value = serde_json::from_str(line)
        .with_context(|| format!("invalid JSON-RPC reply from hc for {method}"))
        .map_err(RpcError::Other)?;
    if let Some(err) = reply.get("error").filter(|e| !e.is_null()) {
        let kind = err.pointer("/data/kind").and_then(Value::as_str);
        let msg = err
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("herdr-core error");
        if kind == Some("conflict") || msg == "conflict" {
            return Err(RpcError::Conflict);
        }
        if kind == Some("not_found") || msg.starts_with("no terminal ") || msg.contains("not found")
        {
            return Err(RpcError::NotFound);
        }
        if let Some(hint) = err.pointer("/data/hint").and_then(Value::as_str) {
            return Err(RpcError::Other(anyhow!(
                "hc {method} failed: {msg} ({hint})"
            )));
        }
        return Err(RpcError::Other(anyhow!("hc {method} failed: {msg}")));
    }
    Ok(reply.get("result").cloned().unwrap_or_else(|| json!({})))
}

/// One event line from `hc events --json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HcEvent {
    /// Initial snapshot emitted on connect.
    Snapshot(Vec<TerminalInfo>),
    /// Event stream overflowed; full terminal list is attached and docs should
    /// be re-fetched.
    Missed(Vec<TerminalInfo>),
    DocChanged {
        name: String,
        version: Option<u64>,
    },
    TerminalUp(TerminalInfo),
    LabelsChanged {
        address: String,
        labels: BTreeMap<String, String>,
    },
    ForegroundChanged {
        address: String,
        foreground: Option<ForegroundInfo>,
    },
    TerminalDown {
        address: String,
    },
    MachinesChanged,
    Other,
}

impl HcEvent {
    pub fn parse_line(line: &str) -> Result<Self> {
        let value: Value = serde_json::from_str(line).context("invalid hc event JSON")?;
        // Initial line from `hc events --json` has no `method`, only `terminals`.
        if value.get("method").is_none()
            && let Some(terms) = value.get("terminals")
        {
            let parsed: Vec<TerminalInfo> =
                serde_json::from_value(terms.clone()).unwrap_or_default();
            return Ok(Self::Snapshot(parsed));
        }

        let method = value.get("method").and_then(Value::as_str).unwrap_or("");
        let params = value.get("params").unwrap_or(&Value::Null);
        match method {
            "missed" => {
                let parsed: Vec<TerminalInfo> = params
                    .get("terminals")
                    .cloned()
                    .and_then(|v| serde_json::from_value(v).ok())
                    .unwrap_or_default();
                Ok(Self::Missed(parsed))
            }
            "event" => {
                let ev_type = params.get("type").and_then(Value::as_str).unwrap_or("");
                let data = params.get("data").unwrap_or(&Value::Null);
                let addr = params.get("terminal").and_then(Value::as_str);
                match ev_type {
                    "doc" => {
                        let Some(name) = data.get("name").and_then(Value::as_str) else {
                            return Ok(Self::Other);
                        };
                        let version = data.get("version").and_then(Value::as_u64);
                        Ok(Self::DocChanged {
                            name: name.to_string(),
                            version,
                        })
                    }
                    "created" | "restarted" => {
                        let Some(addr) = addr else {
                            return Ok(Self::Other);
                        };
                        let mut term: TerminalInfo =
                            serde_json::from_value(data.clone()).unwrap_or_default();
                        if term.address.is_empty() {
                            term.address = addr.to_string();
                        }
                        if term.state.is_empty() {
                            term.state = "live".into();
                        }
                        Ok(Self::TerminalUp(term))
                    }
                    "labels" => {
                        let Some(addr) = addr else {
                            return Ok(Self::Other);
                        };
                        let raw = data.get("labels").unwrap_or(data);
                        let labels: BTreeMap<String, String> =
                            serde_json::from_value(raw.clone()).unwrap_or_default();
                        Ok(Self::LabelsChanged {
                            address: addr.to_string(),
                            labels,
                        })
                    }
                    "foreground" => {
                        let Some(addr) = addr else {
                            return Ok(Self::Other);
                        };
                        let foreground = if data.is_null() {
                            None
                        } else {
                            serde_json::from_value::<ForegroundInfo>(data.clone()).ok()
                        };
                        Ok(Self::ForegroundChanged {
                            address: addr.to_string(),
                            foreground,
                        })
                    }
                    "finished" | "removed" => {
                        let Some(addr) = addr else {
                            return Ok(Self::Other);
                        };
                        Ok(Self::TerminalDown {
                            address: addr.to_string(),
                        })
                    }
                    "machine" | "machines" => Ok(Self::MachinesChanged),
                    _ => Ok(Self::Other),
                }
            }
            _ => Ok(Self::Other),
        }
    }
}

/// Spawns `hc events --json` (optionally filtered to one `terminal`) and yields
/// parsed [`HcEvent`]s.
pub fn spawn_events(
    session: Option<&str>,
    terminal: Option<&str>,
) -> Result<(Child, impl Iterator<Item = Result<HcEvent>>)> {
    let mut cmd = hc_command(session);
    cmd.args(["events", "--json"]);
    if let Some(addr) = terminal {
        cmd.args(["--terminal", addr]);
    }
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context("spawning `hc events --json`")?;
    let stdout = child
        .stdout
        .take()
        .context("`hc events --json` has no stdout")?;
    let lines = BufReader::new(stdout).lines().map(|line| {
        let line = line.context("reading `hc events --json`")?;
        HcEvent::parse_line(&line)
    });
    Ok((child, lines))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn parses_hc_events_snapshot_and_notifications() {
        let snap = HcEvent::parse_line(
            r#"{"channel":null,"seq":1,"terminals":[{"address":"t1","state":"live","pid":100,"cwd":"/p/app","labels":{"herdr.space":"spaces-s1"}}]}"#,
        )
        .unwrap();
        let HcEvent::Snapshot(terms) = snap else {
            panic!("expected Snapshot");
        };
        assert_eq!(terms.len(), 1);
        assert_eq!(terms[0].address, "t1");
        assert!(terms[0].is_live());
        assert_eq!(terms[0].label("herdr.space"), Some("spaces-s1"));

        let created = HcEvent::parse_line(
            r#"{"jsonrpc":"2.0","method":"event","params":{"seq":2,"terminal":"t2","type":"created","data":{"address":"t2","state":"live","pid":200,"cwd":"/tmp"}}}"#,
        )
        .unwrap();
        assert!(
            matches!(created, HcEvent::TerminalUp(t) if t.address == "t2" && t.pid == Some(200))
        );

        let doc = HcEvent::parse_line(
            r#"{"jsonrpc":"2.0","method":"event","params":{"seq":3,"type":"doc","data":{"name":"herdr-app","version":7}}}"#,
        )
        .unwrap();
        assert_eq!(
            doc,
            HcEvent::DocChanged {
                name: "herdr-app".into(),
                version: Some(7),
            }
        );

        let fg = HcEvent::parse_line(
            r#"{"jsonrpc":"2.0","method":"event","params":{"seq":4,"terminal":"t2","type":"foreground","data":{"pid":300,"name":"nvim: init.lua","argv":["nvim","init.lua"],"cwd":"/p/app/src"}}}"#,
        )
        .unwrap();
        let HcEvent::ForegroundChanged {
            address,
            foreground: Some(fg),
        } = fg
        else {
            panic!("expected ForegroundChanged");
        };
        assert_eq!(address, "t2");
        assert_eq!(
            fg.program(Some(200), &["/bin/zsh".into()]).as_deref(),
            Some("nvim")
        );
        assert_eq!(fg.cwd.as_deref(), Some("/p/app/src"));

        let labels = HcEvent::parse_line(
            r#"{"jsonrpc":"2.0","method":"event","params":{"seq":5,"terminal":"t2","type":"labels","data":{"labels":{"where":"app / 1"}}}}"#,
        )
        .unwrap();
        assert!(matches!(
            labels,
            HcEvent::LabelsChanged { address, labels }
                if address == "t2" && labels.get("where").map(String::as_str) == Some("app / 1")
        ));

        let down = HcEvent::parse_line(
            r#"{"jsonrpc":"2.0","method":"event","params":{"seq":6,"terminal":"t2","type":"finished","data":{"reason":"exited"}}}"#,
        )
        .unwrap();
        assert_eq!(
            down,
            HcEvent::TerminalDown {
                address: "t2".into()
            }
        );
    }

    #[test]
    fn foreground_hides_shell_prompts() {
        let shells = vec!["/bin/zsh".into(), "/bin/bash".into()];
        let at_prompt = ForegroundInfo {
            pid: Some(100),
            name: Some("zsh".into()),
            argv: vec!["-zsh".into()],
            cwd: Some("/p/app".into()),
        };
        assert_eq!(at_prompt.program(Some(100), &shells), None);

        let nested_shell = ForegroundInfo {
            pid: Some(200),
            name: Some("bash".into()),
            argv: vec!["/bin/bash".into()],
            cwd: Some("/p/app".into()),
        };
        assert_eq!(nested_shell.program(Some(100), &shells), None);

        let agent = ForegroundInfo {
            pid: Some(300),
            name: Some("claude".into()),
            argv: vec!["claude".into()],
            cwd: Some("/p/app".into()),
        };
        assert_eq!(agent.program(Some(100), &shells).as_deref(), Some("claude"));
    }

    #[test]
    fn parses_rpc_errors_for_conflict_and_not_found() {
        let conflict = parse_rpc_reply(
            "doc.set",
            r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32000,"message":"conflict","data":{"kind":"conflict"}}}"#,
        );
        assert!(matches!(conflict, Err(RpcError::Conflict)));

        let not_found = parse_rpc_reply(
            "terminal.get",
            r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32000,"message":"no terminal \"t9\"","data":{"kind":"not_found"}}}"#,
        );
        assert!(matches!(not_found, Err(RpcError::NotFound)));
    }

    #[test]
    fn hc_client_cas_retries_and_calls_mock_connect() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("mock-hc");
        fs::write(
            &script,
            r#"#!/usr/bin/env python3
import json, sys

if sys.argv[1] != "connect":
    sys.exit(2)

doc_value = {"spaces": []}
doc_ver = 1
conflict_once = True

for line in sys.stdin:
    req = json.loads(line)
    rid = req["id"]
    method = req["method"]
    params = req.get("params", {})
    if method == "doc.get":
        reply = {"jsonrpc": "2.0", "id": rid, "result": {"value": doc_value, "version": doc_ver}}
    elif method == "doc.set":
        if conflict_once:
            conflict_once = False
            doc_ver += 1
            reply = {"jsonrpc": "2.0", "id": rid, "error": {"code": -1, "message": "conflict", "data": {"kind": "conflict"}}}
        elif params["version"] != doc_ver:
            reply = {"jsonrpc": "2.0", "id": rid, "error": {"code": -1, "message": "conflict", "data": {"kind": "conflict"}}}
        else:
            doc_value = params["value"]
            doc_ver += 1
            reply = {"jsonrpc": "2.0", "id": rid, "result": {"version": doc_ver}}
    elif method == "terminal.get":
        if params["terminal"] == "t99":
            reply = {"jsonrpc": "2.0", "id": rid, "error": {"code": -1, "message": "no terminal \"t99\"", "data": {"kind": "not_found"}}}
        else:
            reply = {"jsonrpc": "2.0", "id": rid, "result": {"address": "t1", "state": "live", "cwd": "/tmp"}}
    else:
        reply = {"jsonrpc": "2.0", "id": rid, "result": {}}
    print(json.dumps(reply), flush=True)
"#,
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();

        let mut child = Command::new(&script)
            .arg("connect")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let mut client = HcClient {
            session: None,
            conn: Some(HcConn {
                child,
                stdin,
                stdout,
                next_id: 0,
            }),
        };

        let attempts = client
            .update_doc("herdr-app", |doc| {
                doc.as_object_mut()
                    .unwrap()
                    .insert("marker".into(), json!("ok"));
                (true, doc["marker"].as_str().unwrap().to_string())
            })
            .unwrap();
        assert_eq!(attempts, "ok");

        let (doc, ver) = client.get_doc("herdr-app").unwrap();
        assert_eq!(ver, 3);
        assert_eq!(doc.unwrap()["marker"], "ok");
        assert!(client.get_terminal("t99").unwrap().is_none());
        assert_eq!(client.get_terminal("t1").unwrap().unwrap().address, "t1");
    }
}
