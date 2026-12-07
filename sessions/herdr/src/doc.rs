//! Shared `herdr-app` document (`doc.get` / `doc.set`) layout helpers and
//! Herdr terminal label conventions.
//!
//! All document mutations operate directly on `serde_json::Value` so unknown
//! fields added by `herdr-app` desktop or mobile clients are preserved intact.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::Result;
use serde_json::{Value, json};

use crate::hc::HcClient;

/// Name of the shared layout document read by `herdr-app`.
pub const HERDR_APP_DOC: &str = "herdr-app";
/// Prefix for `herdr-app` space IDs originated by Omarchy Spaces.
pub const HERDR_SPACE_PREFIX: &str = "spaces-";

pub const LABEL_SPACE: &str = "spaces.space";
pub const LABEL_NAME: &str = "spaces.name";
pub const LABEL_WINDOW: &str = "spaces.window";
pub const LABEL_HERDR_SPACE: &str = "herdr.space";
pub const LABEL_HERDR_TAB: &str = "herdr.tab";
pub const LABEL_WHERE: &str = "where";

/// Default `herdr-app` space ID for a Spaces space that isn't already linked
/// to an existing Herdr space via `space.meta["herdr.space"]`.
pub fn default_herdr_space_id(space_id: &str) -> String {
    format!("{HERDR_SPACE_PREFIX}{space_id}")
}

/// Extracts the Spaces space ID if `herdr_space_id` uses our `spaces-` prefix.
pub fn spaces_id_from_herdr(herdr_space_id: &str) -> Option<&str> {
    herdr_space_id
        .strip_prefix(HERDR_SPACE_PREFIX)
        .filter(|s| !s.is_empty())
}

/// Flattened position of one terminal inside the `herdr-app` document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocTerminal {
    pub address: String,
    pub herdr_space_id: String,
    pub space_name: Option<String>,
    pub space_folder: Option<String>,
    pub tab_id: String,
    pub tab_name: Option<String>,
    pub tab_index_1based: usize,
    pub where_label: String,
}

/// Parameters for placing a terminal into a space/tab inside `herdr-app`.
pub struct PlaceInDoc<'a> {
    pub address: &'a str,
    pub herdr_space_id: &'a str,
    pub space_label: &'a str,
    pub folder: &'a str,
    /// Optional sibling terminal address whose Herdr tab `address` should join
    /// (for splits on the same Spaces tab).
    pub join_terminal: Option<&'a str>,
    pub tab_label: &'a str,
    /// Whether to leave a source space in the doc if its last tab became empty.
    pub keep_empty_space: bool,
}

/// Result of [`place_terminal`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaceResult {
    pub changed: bool,
    pub tab_id: String,
    pub where_label: String,
    /// Updated `where` labels for any terminals whose 1-based tab index shifted
    /// after `address` left its previous tab.
    pub shifted_where: BTreeMap<String, String>,
}

/// Lists every terminal referenced in `doc` in document order (spaces → tabs →
/// split blocks), preserving layout grouping and custom names.
pub fn read_doc_terminals(doc: &Value) -> Vec<DocTerminal> {
    let mut out = Vec::new();
    for space in doc
        .get("spaces")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(herdr_space_id) = space
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let space_name = space
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(String::from);
        let space_folder = space
            .get("folder")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(String::from);
        let display = space_display_name(space);

        for (idx, tab) in space
            .get("tabs")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .enumerate()
        {
            let tab_id = tab
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let tab_name = tab
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(String::from);
            let where_label = format_where(&display, tab_name.as_deref().unwrap_or(""), idx + 1);
            let mut addrs = Vec::new();
            if let Some(root) = tab.get("root") {
                collect_node_terminals(root, &mut addrs);
            }
            for address in addrs {
                out.push(DocTerminal {
                    address,
                    herdr_space_id: herdr_space_id.to_string(),
                    space_name: space_name.clone(),
                    space_folder: space_folder.clone(),
                    tab_id: tab_id.clone(),
                    tab_name: tab_name.clone(),
                    tab_index_1based: idx + 1,
                    where_label: where_label.clone(),
                });
            }
        }
    }
    out
}

/// Finds the Herdr tab ID holding `address` inside `herdr_space_id`.
pub fn find_tab_id_for_terminal(
    doc: &Value,
    herdr_space_id: &str,
    address: &str,
) -> Option<String> {
    let space = doc
        .get("spaces")
        .and_then(Value::as_array)?
        .iter()
        .find(|s| s.get("id").and_then(Value::as_str) == Some(herdr_space_id))?;
    for tab in space.get("tabs").and_then(Value::as_array)? {
        if tab
            .get("root")
            .is_some_and(|root| node_has_terminal(root, address))
        {
            return tab
                .get("id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(String::from);
        }
    }
    None
}

/// Finds `address`'s current location in `doc`, if present.
pub fn terminal_location(doc: &Value, address: &str) -> Option<DocTerminal> {
    read_doc_terminals(doc)
        .into_iter()
        .find(|t| t.address == address)
}

/// Ensures `address` sits in `req.herdr_space_id` (joining `req.join_terminal`'s
/// tab if given and found, else in its own tab).
///
/// No-ops (with `changed: false`) when `address` is already in the target space
/// and tab.
pub fn place_terminal(doc: &mut Value, req: PlaceInDoc<'_>) -> PlaceResult {
    ensure_spaces_array(doc);

    let target_tab_id = req
        .join_terminal
        .and_then(|tok| find_tab_id_for_terminal(doc, req.herdr_space_id, tok));

    if let Some(tid) = target_tab_id.as_deref()
        && let Some(where_label) =
            doc_terminal_already_at(doc, req.herdr_space_id, tid, req.address)
    {
        return PlaceResult {
            changed: false,
            tab_id: tid.to_string(),
            where_label,
            shifted_where: BTreeMap::new(),
        };
    }

    // If no sibling tab was requested, check whether `address` is already the
    // sole terminal in a tab of `req.herdr_space_id` so repeated syncs don't
    // churn tab IDs.
    if req.join_terminal.is_none()
        && let Some((tid, where_label)) =
            doc_terminal_sole_in_space(doc, req.herdr_space_id, req.address)
    {
        return PlaceResult {
            changed: false,
            tab_id: tid,
            where_label,
            shifted_where: BTreeMap::new(),
        };
    }

    let (_, shifted_where) = remove_terminal(doc, req.address, req.keep_empty_space);
    let space = ensure_doc_space(doc, req.herdr_space_id, req.space_label, req.folder);
    let (tab_id, tab_idx, actual_tab_name) =
        add_terminal_to_space(space, req.address, target_tab_id.as_deref(), req.tab_label);
    let where_label = format_where(&space_display_name(space), &actual_tab_name, tab_idx);

    PlaceResult {
        changed: true,
        tab_id,
        where_label,
        shifted_where,
    }
}

/// Removes `address` from all spaces/tabs in `doc`, dropping emptied tabs (and
/// emptied spaces unless `keep_empty_space` is true). Returns `(changed,
/// shifted_where_updates)`.
pub fn remove_terminal(
    doc: &mut Value,
    address: &str,
    keep_empty_space: bool,
) -> (bool, BTreeMap<String, String>) {
    let Some(spaces) = doc.get_mut("spaces").and_then(Value::as_array_mut) else {
        return (false, BTreeMap::new());
    };
    let mut changed = false;
    let mut where_updates = BTreeMap::new();

    for space in spaces.iter_mut() {
        let Some(tabs) = space.get_mut("tabs").and_then(Value::as_array_mut) else {
            continue;
        };
        let mut space_changed = false;
        let tabs_before = tabs.len();
        let mut kept_tabs = Vec::with_capacity(tabs.len());
        for mut tab in tabs.drain(..) {
            let mut drop_tab = false;
            if let Some(root) = tab.get_mut("root") {
                if is_terminal_block(root, address) {
                    space_changed = true;
                    drop_tab = true;
                } else if remove_terminal_from_node(root, address) {
                    space_changed = true;
                    drop_tab = !node_has_any_content(root);
                }
            }
            if !drop_tab {
                kept_tabs.push(tab);
            }
        }
        *tabs = kept_tabs;

        if space_changed {
            changed = true;
            if tabs.len() != tabs_before && !tabs.is_empty() {
                where_updates.extend(collect_space_where_updates(space));
            }
        }
    }

    if changed && !keep_empty_space {
        spaces.retain(|space| {
            space
                .get("tabs")
                .and_then(Value::as_array)
                .is_some_and(|tabs| !tabs.is_empty())
        });
    }

    (changed, where_updates)
}

/// Renames `herdr_space_id` in `doc` to `label` (an empty string clears its
/// custom name) and returns updated `where` labels for every terminal inside it.
pub fn rename_space(
    doc: &mut Value,
    herdr_space_id: &str,
    label: &str,
) -> (bool, BTreeMap<String, String>) {
    let Some(spaces) = doc.get_mut("spaces").and_then(Value::as_array_mut) else {
        return (false, BTreeMap::new());
    };
    let Some(space) = spaces
        .iter_mut()
        .find(|s| s.get("id").and_then(Value::as_str) == Some(herdr_space_id))
    else {
        return (false, BTreeMap::new());
    };
    let current = space.get("name").and_then(Value::as_str).unwrap_or("");
    let changed = current != label;
    if changed && let Some(obj) = space.as_object_mut() {
        obj.insert("name".into(), json!(label));
    }
    (changed, collect_space_where_updates(space))
}

/// Renames the tab in `herdr_space_id` holding any terminal in `tab_tokens`
/// (locating the space by `herdr_space_id`, or by `tab_tokens` as fallback).
/// Returns `(changed, where_updates)` for the terminals on that tab.
pub fn rename_tab(
    doc: &mut Value,
    herdr_space_id: &str,
    tab_tokens: &[String],
    label: &str,
) -> (bool, BTreeMap<String, String>) {
    if tab_tokens.is_empty() {
        return (false, BTreeMap::new());
    }
    let Some(spaces) = doc.get_mut("spaces").and_then(Value::as_array_mut) else {
        return (false, BTreeMap::new());
    };
    let space_pos = spaces
        .iter()
        .position(|s| s.get("id").and_then(Value::as_str) == Some(herdr_space_id))
        .or_else(|| {
            spaces.iter().position(|s| {
                s.get("tabs").and_then(Value::as_array).is_some_and(|tabs| {
                    tabs.iter().any(|t| {
                        t.get("root")
                            .is_some_and(|r| tab_tokens.iter().any(|tok| node_has_terminal(r, tok)))
                    })
                })
            })
        });
    let Some(pos) = space_pos else {
        return (false, BTreeMap::new());
    };
    let space = &mut spaces[pos];
    let display = space_display_name(space);
    let Some(tabs) = space.get_mut("tabs").and_then(Value::as_array_mut) else {
        return (false, BTreeMap::new());
    };
    let Some(idx) = tabs.iter().position(|t| {
        t.get("root")
            .is_some_and(|r| tab_tokens.iter().any(|tok| node_has_terminal(r, tok)))
    }) else {
        return (false, BTreeMap::new());
    };
    let tab = &mut tabs[idx];
    let current = tab.get("name").and_then(Value::as_str).unwrap_or("");
    let changed = current != label;
    if changed && let Some(obj) = tab.as_object_mut() {
        obj.insert("name".into(), json!(label));
    }
    let w = format_where(&display, label, idx + 1);
    let mut addrs = Vec::new();
    if let Some(root) = tab.get("root") {
        collect_node_terminals(root, &mut addrs);
    }
    let updates = addrs.into_iter().map(|a| (a, w.clone())).collect();
    (changed, updates)
}

/// Removes `herdr_space_id` from `doc`, returning `(changed, terminal_addresses)`.
pub fn remove_space(doc: &mut Value, herdr_space_id: &str) -> (bool, Vec<String>) {
    let Some(spaces) = doc.get_mut("spaces").and_then(Value::as_array_mut) else {
        return (false, Vec::new());
    };
    let Some(pos) = spaces
        .iter()
        .position(|s| s.get("id").and_then(Value::as_str) == Some(herdr_space_id))
    else {
        return (false, Vec::new());
    };
    let removed = spaces.remove(pos);
    let mut addrs = Vec::new();
    for tab in removed
        .get("tabs")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if let Some(root) = tab.get("root") {
            collect_node_terminals(root, &mut addrs);
        }
    }
    (true, addrs)
}

/// Updates `where` labels on `herdr-core` for every `(address, where)` entry.
pub fn apply_where_updates(client: &mut HcClient, updates: &BTreeMap<String, String>) {
    for (address, where_label) in updates {
        let mut labels = BTreeMap::new();
        labels.insert(LABEL_WHERE.into(), where_label.clone());
        let _ = client.label_terminal(address, &labels);
    }
}

/// Reads the `herdr-app` document from `client`, returning `{ "spaces": [] }`
/// when absent or malformed.
pub fn fetch_herdr_doc(client: &mut HcClient) -> Result<Value> {
    let (raw, _) = client.get_doc(HERDR_APP_DOC)?;
    Ok(match raw {
        Some(v) if v.is_object() => v,
        _ => json!({ "spaces": [] }),
    })
}

/// Updates the `herdr-app` document via CAS on `client`.
pub fn update_herdr_doc<T>(
    client: &mut HcClient,
    mut mutate: impl FnMut(&mut Value) -> (bool, T),
) -> Result<T> {
    client.update_doc(HERDR_APP_DOC, |doc| {
        ensure_spaces_array(doc);
        mutate(doc)
    })
}

pub fn format_where(space_display: &str, tab_name: &str, tab_idx_1based: usize) -> String {
    if tab_name.is_empty() {
        format!("{space_display} / {tab_idx_1based}")
    } else {
        format!("{space_display} / {tab_name}")
    }
}

pub fn folder_basename(folder: &str) -> &str {
    Path::new(folder)
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("~")
}

fn ensure_spaces_array(doc: &mut Value) {
    let Some(obj) = doc.as_object_mut() else {
        *doc = json!({ "spaces": [] });
        return;
    };
    if !obj.get("spaces").is_some_and(Value::is_array) {
        obj.insert("spaces".into(), json!([]));
    }
}

fn ensure_doc_space<'a>(
    doc: &'a mut Value,
    herdr_space_id: &str,
    space_label: &str,
    folder: &str,
) -> &'a mut Value {
    ensure_spaces_array(doc);
    let spaces = doc
        .get_mut("spaces")
        .and_then(Value::as_array_mut)
        .expect("spaces array ensured");
    if let Some(pos) = spaces
        .iter()
        .position(|s| s.get("id").and_then(Value::as_str) == Some(herdr_space_id))
    {
        return &mut spaces[pos];
    }
    spaces.push(json!({
        "folder": folder,
        "id": herdr_space_id,
        "name": space_label,
        "tabs": [],
    }));
    spaces.last_mut().expect("pushed space")
}

fn add_terminal_to_space(
    space: &mut Value,
    address: &str,
    tab_ref: Option<&str>,
    tab_name: &str,
) -> (String, usize, String) {
    if !space.get("tabs").is_some_and(Value::is_array)
        && let Some(obj) = space.as_object_mut()
    {
        obj.insert("tabs".into(), json!([]));
    }
    let tabs = space
        .get_mut("tabs")
        .and_then(Value::as_array_mut)
        .expect("tabs array ensured");

    if let Some(wanted_tid) = tab_ref.filter(|t| !t.is_empty())
        && let Some((idx, tab)) = tabs
            .iter_mut()
            .enumerate()
            .find(|(_, t)| t.get("id").and_then(Value::as_str) == Some(wanted_tid))
    {
        append_terminal_to_tab(tab, wanted_tid, address);
        let existing_name = tab
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        return (wanted_tid.to_string(), idx + 1, existing_name);
    }

    let new_tid = unique_tab_id(tabs, address);
    tabs.push(json!({
        "id": new_tid,
        "name": tab_name,
        "root": {
            "children": [
                {
                    "content": { "terminal": address },
                    "id": format!("p-spaces-{address}"),
                    "type": "block",
                }
            ],
            "id": new_tid,
            "type": "row",
        },
    }));
    (new_tid, tabs.len(), tab_name.to_string())
}

fn unique_tab_id(tabs: &[Value], address: &str) -> String {
    let base = format!("tb-spaces-{address}");
    let taken = |cand: &str| {
        tabs.iter()
            .any(|t| t.get("id").and_then(Value::as_str) == Some(cand))
    };
    if !taken(&base) {
        return base;
    }
    for n in 2..1000 {
        let cand = format!("{base}-{n}");
        if !taken(&cand) {
            return cand;
        }
    }
    base
}

fn doc_terminal_already_at(
    doc: &Value,
    herdr_space_id: &str,
    tab_id: &str,
    address: &str,
) -> Option<String> {
    let space = doc
        .get("spaces")
        .and_then(Value::as_array)?
        .iter()
        .find(|s| s.get("id").and_then(Value::as_str) == Some(herdr_space_id))?;
    let (idx, tab) = space
        .get("tabs")
        .and_then(Value::as_array)?
        .iter()
        .enumerate()
        .find(|(_, t)| t.get("id").and_then(Value::as_str) == Some(tab_id))?;
    if !node_has_terminal(tab.get("root")?, address) {
        return None;
    }
    let tab_name = tab.get("name").and_then(Value::as_str).unwrap_or("");
    Some(format_where(&space_display_name(space), tab_name, idx + 1))
}

fn doc_terminal_sole_in_space(
    doc: &Value,
    herdr_space_id: &str,
    address: &str,
) -> Option<(String, String)> {
    let space = doc
        .get("spaces")
        .and_then(Value::as_array)?
        .iter()
        .find(|s| s.get("id").and_then(Value::as_str) == Some(herdr_space_id))?;
    for (idx, tab) in space
        .get("tabs")
        .and_then(Value::as_array)?
        .iter()
        .enumerate()
    {
        let mut addrs = Vec::new();
        if let Some(root) = tab.get("root") {
            collect_node_terminals(root, &mut addrs);
        }
        if addrs.len() == 1 && addrs[0] == address {
            let tid = tab.get("id").and_then(Value::as_str)?.to_string();
            let tab_name = tab.get("name").and_then(Value::as_str).unwrap_or("");
            let w = format_where(&space_display_name(space), tab_name, idx + 1);
            return Some((tid, w));
        }
    }
    None
}

fn append_terminal_to_tab(tab: &mut Value, tab_id: &str, address: &str) -> bool {
    let Some(obj) = tab.as_object_mut() else {
        return false;
    };
    let block = json!({
        "content": { "terminal": address },
        "id": format!("p-spaces-{address}"),
        "type": "block",
    });
    match obj.get_mut("root") {
        Some(root) if node_has_terminal(root, address) => false,
        Some(root) if root.get("children").is_some_and(Value::is_array) => {
            root.get_mut("children")
                .and_then(Value::as_array_mut)
                .expect("children array")
                .push(block);
            true
        }
        Some(root) => {
            let existing = root.take();
            *root = json!({
                "children": [existing, block],
                "id": tab_id,
                "type": "row",
            });
            true
        }
        None => {
            obj.insert(
                "root".into(),
                json!({
                    "children": [block],
                    "id": tab_id,
                    "type": "row",
                }),
            );
            true
        }
    }
}

fn collect_space_where_updates(space: &Value) -> BTreeMap<String, String> {
    let display = space_display_name(space);
    let mut out = BTreeMap::new();
    for (idx, tab) in space
        .get("tabs")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .enumerate()
    {
        let tab_name = tab.get("name").and_then(Value::as_str).unwrap_or("");
        let w = format_where(&display, tab_name, idx + 1);
        let mut addrs = Vec::new();
        if let Some(root) = tab.get("root") {
            collect_node_terminals(root, &mut addrs);
        }
        for addr in addrs {
            out.insert(addr, w.clone());
        }
    }
    out
}

fn collect_node_terminals(node: &Value, out: &mut Vec<String>) {
    if node.get("type").and_then(Value::as_str) == Some("block") {
        if let Some(addr) = node
            .get("content")
            .and_then(|c| c.get("terminal"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            out.push(addr.to_string());
        }
        return;
    }
    if let Some(children) = node.get("children").and_then(Value::as_array) {
        for child in children {
            collect_node_terminals(child, out);
        }
    }
}

fn is_terminal_block(node: &Value, address: &str) -> bool {
    node.get("type").and_then(Value::as_str) == Some("block")
        && node
            .get("content")
            .and_then(|c| c.get("terminal"))
            .and_then(Value::as_str)
            == Some(address)
}

fn node_has_terminal(node: &Value, address: &str) -> bool {
    if node.get("type").and_then(Value::as_str) == Some("block") {
        return is_terminal_block(node, address);
    }
    node.get("children")
        .and_then(Value::as_array)
        .is_some_and(|children| children.iter().any(|c| node_has_terminal(c, address)))
}

fn node_has_any_content(node: &Value) -> bool {
    if node.get("type").and_then(Value::as_str) == Some("block") {
        return true;
    }
    node.get("children")
        .and_then(Value::as_array)
        .is_some_and(|children| children.iter().any(node_has_any_content))
}

fn remove_terminal_from_node(node: &mut Value, address: &str) -> bool {
    let Some(children) = node.get_mut("children").and_then(Value::as_array_mut) else {
        return false;
    };
    let mut removed = false;
    let mut kept = Vec::with_capacity(children.len());
    for mut child in children.drain(..) {
        if child.get("type").and_then(Value::as_str) == Some("block") {
            if is_terminal_block(&child, address) {
                removed = true;
                continue;
            }
            kept.push(child);
        } else {
            if remove_terminal_from_node(&mut child, address) {
                removed = true;
            }
            if node_has_any_content(&child) {
                kept.push(child);
            }
        }
    }
    *children = kept;
    removed
}

fn space_display_name(space: &Value) -> String {
    if let Some(name) = space
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        return name.to_string();
    }
    let folder = space.get("folder").and_then(Value::as_str).unwrap_or("");
    folder_basename(folder).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_splits_moves_renames_and_removes_terminals() {
        let mut doc = json!({
            "spaces": [
                {
                    "id": "sp-existing",
                    "name": "mobile",
                    "folder": "/srv/mobile",
                    "customField": 42,
                    "tabs": [
                        {
                            "id": "tb-mobile",
                            "name": "logs",
                            "root": {
                                "type": "block",
                                "id": "p-mobile",
                                "content": { "terminal": "t9" }
                            }
                        }
                    ]
                }
            ]
        });

        // 1. Add t1 to spaces-s1 (tab 1).
        let r1 = place_terminal(
            &mut doc,
            PlaceInDoc {
                address: "t1",
                herdr_space_id: "spaces-s1",
                space_label: "app",
                folder: "/p/app",
                join_terminal: None,
                tab_label: "",
                keep_empty_space: false,
            },
        );
        assert!(r1.changed);
        assert_eq!(r1.where_label, "app / 1");

        // Idempotent re-place in same space without sibling.
        let r1_again = place_terminal(
            &mut doc,
            PlaceInDoc {
                address: "t1",
                herdr_space_id: "spaces-s1",
                space_label: "app",
                folder: "/p/app",
                join_terminal: None,
                tab_label: "",
                keep_empty_space: false,
            },
        );
        assert!(!r1_again.changed);
        assert_eq!(r1_again.tab_id, r1.tab_id);

        // 2. Split t2 beside t1 on tab 1.
        let r2 = place_terminal(
            &mut doc,
            PlaceInDoc {
                address: "t2",
                herdr_space_id: "spaces-s1",
                space_label: "app",
                folder: "/p/app",
                join_terminal: Some("t1"),
                tab_label: "",
                keep_empty_space: false,
            },
        );
        assert!(r2.changed);
        assert_eq!(r2.tab_id, r1.tab_id);
        assert_eq!(r2.where_label, "app / 1");

        // 3. Open t3 on tab 2 ("tests").
        let r3 = place_terminal(
            &mut doc,
            PlaceInDoc {
                address: "t3",
                herdr_space_id: "spaces-s1",
                space_label: "app",
                folder: "/p/app",
                join_terminal: None,
                tab_label: "tests",
                keep_empty_space: false,
            },
        );
        assert!(r3.changed);
        assert_ne!(r3.tab_id, r1.tab_id);
        assert_eq!(r3.where_label, "app / tests");

        // 4. Rename space and tab 1.
        let (changed, updates) = rename_space(&mut doc, "spaces-s1", "renCal");
        assert!(changed);
        assert_eq!(updates["t1"], "renCal / 1");
        assert_eq!(updates["t3"], "renCal / tests");

        let (changed, tab_updates) =
            rename_tab(&mut doc, "spaces-s1", &["t1".into(), "t2".into()], "editor");
        assert!(changed);
        assert_eq!(tab_updates["t1"], "renCal / editor");
        assert_eq!(tab_updates["t2"], "renCal / editor");

        // 5. Move t2 to a new space spaces-s2.
        let mv = place_terminal(
            &mut doc,
            PlaceInDoc {
                address: "t2",
                herdr_space_id: "spaces-s2",
                space_label: "other",
                folder: "/p/other",
                join_terminal: None,
                tab_label: "",
                keep_empty_space: false,
            },
        );
        assert!(mv.changed);
        assert_eq!(mv.where_label, "other / 1");
        assert_eq!(
            terminal_location(&doc, "t2").unwrap().herdr_space_id,
            "spaces-s2"
        );

        // 6. Remove t1 -> tab 1 drops, t3 shifts to tab index 1.
        let (changed, shifted) = remove_terminal(&mut doc, "t1", false);
        assert!(changed);
        assert_eq!(shifted["t3"], "renCal / tests");
        assert_eq!(terminal_location(&doc, "t3").unwrap().tab_index_1based, 1);

        // 7. Remove a single-block root terminal (t9 in sp-existing).
        let (changed, _) = remove_terminal(&mut doc, "t9", false);
        assert!(changed);
        assert!(terminal_location(&doc, "t9").is_none());

        // 8. Remove spaces-s1; spaces-s2 remains intact.
        let (changed, removed_addrs) = remove_space(&mut doc, "spaces-s1");
        assert!(changed);
        assert_eq!(removed_addrs, vec!["t3"]);
        let remaining: Vec<String> = read_doc_terminals(&doc)
            .into_iter()
            .map(|t| t.address)
            .collect();
        assert_eq!(remaining, vec!["t2"]);
    }

    #[test]
    fn preserves_unknown_herdr_app_fields_when_appending_to_single_block_tab() {
        let mut doc = json!({
            "version": 1,
            "spaces": [{
                "id": "sp-1",
                "name": "demo",
                "folder": "/tmp",
                "pinned": true,
                "tabs": [{
                    "id": "tb-1",
                    "name": "main",
                    "root": {
                        "type": "block",
                        "id": "p-1",
                        "content": { "terminal": "t1" }
                    }
                }]
            }]
        });

        let res = place_terminal(
            &mut doc,
            PlaceInDoc {
                address: "t2",
                herdr_space_id: "sp-1",
                space_label: "demo",
                folder: "/tmp",
                join_terminal: Some("t1"),
                tab_label: "",
                keep_empty_space: false,
            },
        );
        assert!(res.changed);
        assert_eq!(res.tab_id, "tb-1");
        assert_eq!(doc["spaces"][0]["pinned"], true);
        let terms: Vec<String> = read_doc_terminals(&doc)
            .into_iter()
            .map(|t| t.address)
            .collect();
        assert_eq!(terms, vec!["t1", "t2"]);
    }
}
