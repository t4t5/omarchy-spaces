//! Trait and CLI entrypoint for `space-session-*` provider binaries.

use std::io::{self, Read, Write};
use std::process::ExitCode;

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use crate::protocol::{
    AliveRequest, CloseRequest, ListedItem, OpenRequest, OpenResponse, PROTOCOL_VERSION,
    PlaceRequest, RpcRequest, RpcResponse, SpaceCloseRequest, SpaceRenameRequest, TabRenameRequest,
    WatchEvent,
};

/// Interface implemented by every external `space-session-*` provider binary.
pub trait Provider {
    /// Short lowercase provider name (e.g. `tmux`, `ssh`, ...).
    fn name(&self) -> &'static str;

    /// Opens a new session item in a space and returns its opaque token.
    fn open(&self, req: &OpenRequest) -> Result<OpenResponse>;

    /// Returns whether `token` still points to a live item on the provider.
    fn alive(&self, token: &str) -> Result<bool>;

    /// Updates a space's display name on the provider, if applicable.
    fn space_rename(&self, _req: &SpaceRenameRequest) -> Result<()> {
        Ok(())
    }

    /// Updates a tab's display name on the provider, if applicable.
    fn tab_rename(&self, _req: &TabRenameRequest) -> Result<()> {
        Ok(())
    }

    /// Tears down the provider's session/items when `space close` runs.
    fn space_close(&self, _req: &SpaceCloseRequest) -> Result<()> {
        Ok(())
    }

    /// Tears down a single item on the provider (and its container if empty).
    /// Must be idempotent when already gone.
    fn close(&self, _req: &CloseRequest) -> Result<()> {
        Ok(())
    }

    /// Assigns or moves a live item to `req.space_id` (and optional tab) on
    /// the provider. Must be idempotent.
    fn place(&self, _req: &PlaceRequest) -> Result<()> {
        Ok(())
    }

    /// Lists live items or sessions on this provider.
    fn list(&self) -> Result<Vec<ListedItem>>;

    /// Attaches interactively to `token` (or a default live item when `None`),
    /// writing live state to `$XDG_RUNTIME_DIR/omarchy-spaces/attached/<pid>.json`.
    fn attach(&self, token: Option<&str>, close_on_hangup: bool) -> Result<()>;

    /// Streams live lifecycle events to `emit` until the provider connection
    /// drops or `emit` returns an error (such as broken stdout).
    fn watch(&self, _emit: &mut dyn FnMut(WatchEvent) -> Result<()>) -> Result<()> {
        bail!("watch is not supported by provider '{}'", self.name())
    }
}

/// Runs the standard `space-session-<name>` CLI (`rpc`, `attach`, and `watch`).
pub fn run_cli(provider: &dyn Provider, version: &str) -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let bin = format!("space-session-{}", provider.name());
    match dispatch(provider, version, &bin, &args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{bin}: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn dispatch(provider: &dyn Provider, version: &str, bin: &str, args: &[String]) -> Result<()> {
    match args.first().map(String::as_str) {
        Some("rpc") => run_rpc(provider),
        Some("attach") => run_attach(provider, &args[1..]),
        Some("watch") => run_watch(provider),
        Some("--version" | "-V") => {
            println!("{bin} {version}");
            Ok(())
        }
        Some("--help" | "-h") | None => {
            println!(
                "Usage:\n  {bin} rpc\n  {bin} attach [--close-on-hangup] [TOKEN]\n  {bin} watch"
            );
            Ok(())
        }
        Some(other) => bail!("unknown command '{other}' (expected 'rpc', 'attach', or 'watch')"),
    }
}

fn run_attach(provider: &dyn Provider, args: &[String]) -> Result<()> {
    let mut close_on_hangup = false;
    let mut positional: Vec<&str> = Vec::new();
    let mut after_sep = false;
    for arg in args {
        if !after_sep {
            if arg == "--" {
                after_sep = true;
                continue;
            }
            if arg == "--close-on-hangup" {
                close_on_hangup = true;
                continue;
            }
            if arg == "-h" || arg == "--help" {
                println!(
                    "Usage: space-session-{} attach [--close-on-hangup] [TOKEN]",
                    provider.name()
                );
                return Ok(());
            }
            if arg.starts_with('-') {
                bail!("unknown flag '{arg}'");
            }
        }
        positional.push(arg.as_str());
    }
    if positional.len() > 1 {
        bail!("expected at most 1 positional argument ([TOKEN])");
    }
    let token = positional.first().copied();
    provider.attach(token, close_on_hangup)
}

fn run_watch(provider: &dyn Provider) -> Result<()> {
    let mut stdout = io::stdout().lock();
    let mut broken = false;
    let res = provider.watch(&mut |event| {
        let line = serde_json::to_string(&event)?;
        if let Err(err) = writeln!(stdout, "{line}").and_then(|()| stdout.flush()) {
            if err.kind() == io::ErrorKind::BrokenPipe {
                broken = true;
                return Err(err.into());
            }
            return Err(err.into());
        }
        Ok(())
    });
    if broken { Ok(()) } else { res }
}

fn run_rpc(provider: &dyn Provider) -> Result<()> {
    let mut input = String::new();
    io::stdin()
        .read_to_string(&mut input)
        .context("reading RPC request from stdin")?;
    let response = match handle_rpc_str(provider, &input) {
        Ok(val) => RpcResponse::ok(val),
        Err(e) => RpcResponse::err(format!("{e:#}")),
    };
    let line = serde_json::to_string(&response)?;
    let mut stdout = io::stdout().lock();
    writeln!(stdout, "{line}")?;
    stdout.flush()?;
    Ok(())
}

/// Parses and dispatches one JSON RPC request string against `provider`.
pub fn handle_rpc_str(provider: &dyn Provider, raw: &str) -> Result<Value> {
    let req: RpcRequest = serde_json::from_str(raw.trim()).context("invalid RPC request JSON")?;
    if req.version != PROTOCOL_VERSION {
        bail!(
            "unsupported space-session RPC version {} (expected {PROTOCOL_VERSION})",
            req.version
        );
    }
    match req.method.as_str() {
        "open" => {
            let params: OpenRequest =
                serde_json::from_value(req.params).context("invalid params for open")?;
            let resp = provider.open(&params)?;
            Ok(serde_json::to_value(resp)?)
        }
        "alive" => {
            let params: AliveRequest =
                serde_json::from_value(req.params).context("invalid params for alive")?;
            let live = provider.alive(&params.token)?;
            Ok(json!(live))
        }
        "space_rename" => {
            let params: SpaceRenameRequest =
                serde_json::from_value(req.params).context("invalid params for space_rename")?;
            provider.space_rename(&params)?;
            Ok(json!({}))
        }
        "tab_rename" => {
            let params: TabRenameRequest =
                serde_json::from_value(req.params).context("invalid params for tab_rename")?;
            provider.tab_rename(&params)?;
            Ok(json!({}))
        }
        "space_close" => {
            let params: SpaceCloseRequest =
                serde_json::from_value(req.params).context("invalid params for space_close")?;
            provider.space_close(&params)?;
            Ok(json!({}))
        }
        "close" => {
            let params: CloseRequest =
                serde_json::from_value(req.params).context("invalid params for close")?;
            provider.close(&params)?;
            Ok(json!({}))
        }
        "place" => {
            let params: PlaceRequest =
                serde_json::from_value(req.params).context("invalid params for place")?;
            provider.place(&params)?;
            Ok(json!({}))
        }
        "list" => {
            let items = provider.list()?;
            Ok(serde_json::to_value(items)?)
        }
        other => bail!("unknown RPC method '{other}'"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeProvider;

    impl Provider for FakeProvider {
        fn name(&self) -> &'static str {
            "fake"
        }

        fn open(&self, req: &OpenRequest) -> Result<OpenResponse> {
            Ok(OpenResponse {
                token: format!("tok:{}", req.placement.space_id),
            })
        }

        fn alive(&self, token: &str) -> Result<bool> {
            Ok(token == "live")
        }

        fn list(&self) -> Result<Vec<ListedItem>> {
            Ok(vec![ListedItem {
                token: "tok:1".into(),
                label: Some("demo".into()),
            }])
        }

        fn attach(&self, _t: Option<&str>, _c: bool) -> Result<()> {
            Ok(())
        }
    }

    #[test]
    fn dispatches_all_rpc_methods() {
        let open_req = json!({
            "version": PROTOCOL_VERSION,
            "method": "open",
            "params": {
                "space_id": "s1",
                "space_label": "Demo",
                "tab_peers": ["tok:0"],
                "dir": "/tmp",
                "command": [],
                "env": []
            }
        });
        let resp: OpenResponse =
            serde_json::from_value(handle_rpc_str(&FakeProvider, &open_req.to_string()).unwrap())
                .unwrap();
        assert_eq!(resp.token, "tok:s1");

        let place_req = json!({
            "version": PROTOCOL_VERSION,
            "method": "place",
            "params": {
                "token": "tok:s1",
                "space_id": "s2",
                "space_label": "Other",
                "tab": 2,
                "tab_peers": ["tok:a", "tok:b"]
            }
        });
        assert_eq!(
            handle_rpc_str(&FakeProvider, &place_req.to_string()).unwrap(),
            json!({})
        );

        let alive_req = json!({
            "version": PROTOCOL_VERSION,
            "method": "alive",
            "params": { "token": "live" }
        });
        assert_eq!(
            handle_rpc_str(&FakeProvider, &alive_req.to_string()).unwrap(),
            json!(true)
        );

        let close_req = json!({
            "version": PROTOCOL_VERSION,
            "method": "space_close",
            "params": { "space_id": "s1", "tokens": ["tok:a", "tok:b"] }
        });
        assert_eq!(
            handle_rpc_str(&FakeProvider, &close_req.to_string()).unwrap(),
            json!({})
        );

        let rename_req = json!({
            "version": PROTOCOL_VERSION,
            "method": "space_rename",
            "params": { "space_id": "s1", "label": "Demo" }
        });
        assert_eq!(
            handle_rpc_str(&FakeProvider, &rename_req.to_string()).unwrap(),
            json!({})
        );

        let list_req = json!({"version": PROTOCOL_VERSION, "method": "list", "params": {}});
        let items: Vec<ListedItem> =
            serde_json::from_value(handle_rpc_str(&FakeProvider, &list_req.to_string()).unwrap())
                .unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].token, "tok:1");

        let bad_ver = json!({"version": 99, "method": "list", "params": {}});
        assert!(handle_rpc_str(&FakeProvider, &bad_ver.to_string()).is_err());
    }
}
