//! Rex-specific Spaces metadata keys and re-exports of `space-session`'s CLI
//! client.

pub use space_session::spaces::*;

/// Space metadata key linking a Spaces space to its Rex session ID.
pub const REX_SESSION_META_KEY: &str = "rex.session";
/// Space metadata key naming the remote Rex host a space belongs to (absent for local).
pub const REX_HOST_META_KEY: &str = "rex.host";
/// Rex's session provider id: its `providers/rex.json`, and what its sidebar
/// group ids start with.
pub const PROVIDER_ID: &str = "rex";

/// The sidebar group of remote Rex host `host` (`rex.hal-1`), its spaces'
/// `meta.group` and its `groups/<id>.json`.
pub fn host_group(host: &str) -> String {
    space_session::group_id(PROVIDER_ID, host)
}

/// How to run a command on remote Rex host `host`, for a space's `meta.exec`.
pub fn host_exec(host: &str) -> serde_json::Value {
    serde_json::json!(["space", PROVIDER_ID, "exec", host])
}

/// Puts a space on remote Rex host `host`: its `rex.host`, sidebar group and
/// `exec`.
pub fn tag_host(space_id: &str, host: &str) {
    let _ = set_meta(space_id, REX_HOST_META_KEY, host);
    let _ = set_meta(space_id, GROUP_META_KEY, &host_group(host));
    let _ = set_meta_json(space_id, EXEC_META_KEY, &host_exec(host));
}

/// Takes a space off its remote Rex host (see [`tag_host`]).
pub fn untag_host(space_id: &str) {
    let _ = remove_meta(space_id, REX_HOST_META_KEY);
    let _ = remove_meta(space_id, GROUP_META_KEY);
    let _ = remove_meta(space_id, EXEC_META_KEY);
}

pub fn rex_session(space: &SpaceInfo) -> Option<&str> {
    space.meta_str(REX_SESSION_META_KEY)
}

pub fn rex_host(space: &SpaceInfo) -> Option<&str> {
    if space.id == "home" {
        return None;
    }
    space.meta_str(REX_HOST_META_KEY)
}
