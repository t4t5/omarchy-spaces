//! Herdr-specific Spaces metadata keys and re-exports of `space-session`'s CLI
//! client.

pub use space_session::spaces::*;

/// Space metadata key linking a Spaces space to its `herdr-app` space ID.
pub const HERDR_SPACE_META_KEY: &str = "herdr.space";
/// Space metadata key naming the remote `hc` machine a space belongs to (absent for local).
pub const HERDR_MACHINE_META_KEY: &str = "herdr.machine";
/// Herdr's session provider id: its `providers/herdr.json`, and what its
/// sidebar group ids start with.
pub const PROVIDER_ID: &str = "herdr";

/// The sidebar group of remote `hc` machine `machine` (`herdr.box`), its
/// spaces' `meta.group` and its `groups/<id>.json`.
pub fn machine_group(machine: &str) -> String {
    space_session::group_id(PROVIDER_ID, machine)
}

pub fn herdr_space(space: &SpaceInfo) -> Option<&str> {
    space.meta_str(HERDR_SPACE_META_KEY)
}

pub fn herdr_machine(space: &SpaceInfo) -> Option<&str> {
    if space.id == "home" {
        return None;
    }
    space.meta_str(HERDR_MACHINE_META_KEY)
}

/// Extracts the remote `hc` machine name from a terminal address (`box/t7` ->
/// `Some("box")`, local `t7` -> `None`).
pub fn terminal_machine(address: &str) -> Option<&str> {
    address
        .split_once('/')
        .map(|(machine, _)| machine)
        .filter(|m| !m.is_empty())
}

/// How to run a command on remote `hc` machine `machine`, for a space's
/// `meta.exec`.
pub fn machine_exec(machine: &str) -> serde_json::Value {
    serde_json::json!(["space", PROVIDER_ID, "exec", machine])
}

/// Links a Spaces space to `herdr_space_id` (and to its remote `hc` machine,
/// sidebar group and `exec` when `machine` is `Some`).
pub fn tag_space(space_id: &str, herdr_space_id: &str, machine: Option<&str>) {
    let _ = set_meta(space_id, HERDR_SPACE_META_KEY, herdr_space_id);
    if let Some(m) = machine {
        let _ = set_meta(space_id, HERDR_MACHINE_META_KEY, m);
        let _ = set_meta(space_id, GROUP_META_KEY, &machine_group(m));
        let _ = set_meta_json(space_id, EXEC_META_KEY, &machine_exec(m));
    }
}
