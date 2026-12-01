//! What `session.attach` and `session.view` show of a Rex session: its windows
//! and the blocks in them.

use serde_json::Value;

use crate::types::ViewBlock;

/// The flavor of Rex's terminal shell blocks.
pub const SHELL_FLAVOR: &str = "com.superlogical.terminal.shell";

/// A Rex session's windows and blocks, from [`RexControl::attach_session`] or
/// [`RexControl::view_session`].
///
/// Rex has described views in a few shapes over its revisions (windows with
/// `layers`, `blocks`, `panes` or a `layout` tree), so this reads all of them.
///
/// [`RexControl::attach_session`]: crate::RexControl::attach_session
/// [`RexControl::view_session`]: crate::RexControl::view_session
#[derive(Debug, Clone, PartialEq)]
pub struct SessionView {
    view: Value,
}

impl SessionView {
    /// Reads a `session.attach` or `session.view` reply.
    pub(crate) fn from_response(mut resp: Value) -> Self {
        let view = match resp.get_mut("view") {
            Some(view) => view.take(),
            None => resp,
        };
        Self { view }
    }

    /// Every terminal shell block, in display order, with the window it's in.
    /// Window labels are as Rex reports them, including its default
    /// `Window <id>` ones ([`is_default_window_label`](crate::is_default_window_label)).
    pub fn shell_blocks(&self) -> Vec<ViewBlock> {
        let mut out: Vec<ViewBlock> = Vec::new();

        for win in self.windows() {
            let win_id = window_id(win);
            let win_label = win.get("label").and_then(Value::as_str);
            let before = out.len();
            let layer_blocks = win
                .get("layers")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|layer| layer.get("blocks").and_then(Value::as_array))
                .flatten();
            let other_blocks = ["blocks", "panes"]
                .into_iter()
                .filter_map(|key| win.get(key).and_then(Value::as_array))
                .flatten();
            for block in layer_blocks.chain(other_blocks) {
                if is_shell_block(block)
                    && let Some(bid) = block_id(block)
                {
                    push_view_block(&mut out, bid, win_id, win_label);
                }
            }
            if out.len() == before {
                if let Some(bid) = win.get("focused_block_id").and_then(Value::as_str) {
                    push_view_block(&mut out, bid, win_id, win_label);
                } else if let Some(bid) = win.get("layout").and_then(find_block_in_tree) {
                    push_view_block(&mut out, bid, win_id, win_label);
                }
            }
        }
        if out.is_empty() {
            for block in self.loose_blocks() {
                if is_shell_block(block)
                    && let Some(bid) = block_id(block)
                {
                    push_view_block(&mut out, bid, None, None);
                }
            }
        }
        out
    }

    /// The block to attach to by default: the first window's focused block, or
    /// else the first block of any flavor that Rex lists.
    pub fn first_block(&self) -> Option<&str> {
        for win in self.windows() {
            if let Some(bid) = win.get("focused_block_id").and_then(Value::as_str) {
                return Some(bid);
            }
            let listed = ["blocks", "panes"]
                .into_iter()
                .filter_map(|key| win.get(key).and_then(Value::as_array))
                .flatten()
                .find_map(block_id);
            if let Some(bid) = listed.or_else(|| win.get("layout").and_then(find_block_in_tree)) {
                return Some(bid);
            }
        }
        self.loose_blocks().find_map(block_id)
    }

    /// Whether the session holds `block_id`, of any flavor.
    pub fn contains_block(&self, block_id: &str) -> bool {
        mentions(&self.view, &|s| s == block_id)
    }

    /// Whether the session holds a block, of any flavor, other than `block_id`.
    pub fn has_other_block(&self, block_id: &str) -> bool {
        mentions(&self.view, &|s| s.starts_with("block:") && s != block_id)
    }

    /// The ID of the window holding `block_id`.
    pub fn window_for_block(&self, block_id: &str) -> Option<&str> {
        self.windows()
            .filter(|win| mentions(win, &|s| s == block_id))
            .find_map(window_id)
    }

    fn windows(&self) -> impl Iterator<Item = &Value> {
        self.view
            .get("windows")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
    }

    /// Blocks listed outside any window, as older Rex servers did.
    fn loose_blocks(&self) -> impl Iterator<Item = &Value> {
        self.view
            .get("blocks")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
    }
}

fn window_id(win: &Value) -> Option<&str> {
    win.get("window_id")
        .or_else(|| win.get("id"))
        .and_then(Value::as_str)
}

fn block_id(block: &Value) -> Option<&str> {
    block
        .get("block_id")
        .or_else(|| block.get("id"))
        .and_then(Value::as_str)
}

/// Whether any string anywhere in `node` matches.
fn mentions(node: &Value, matches: &dyn Fn(&str) -> bool) -> bool {
    match node {
        Value::String(s) => matches(s),
        Value::Array(items) => items.iter().any(|v| mentions(v, matches)),
        Value::Object(map) => map.values().any(|v| mentions(v, matches)),
        _ => false,
    }
}

fn find_block_in_tree(node: &Value) -> Option<&str> {
    match node {
        Value::Object(map) => {
            if let Some(bid) = map.get("block_id").and_then(Value::as_str)
                && bid.starts_with("block:")
            {
                return Some(bid);
            }
            map.values().find_map(find_block_in_tree)
        }
        Value::Array(items) => items.iter().find_map(find_block_in_tree),
        _ => None,
    }
}

fn is_shell_block(block: &Value) -> bool {
    match block.get("flavor").and_then(Value::as_str) {
        Some(flavor) => flavor == SHELL_FLAVOR,
        None => true,
    }
}

fn push_view_block(
    out: &mut Vec<ViewBlock>,
    bid: &str,
    window_id: Option<&str>,
    label: Option<&str>,
) {
    if !bid.starts_with("block:") || out.iter().any(|existing| existing.block_id == bid) {
        return;
    }
    out.push(ViewBlock {
        block_id: bid.to_string(),
        window_id: window_id.map(String::from),
        window_label: label
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(String::from),
    });
}

/// Whether `label` is the `Window <8 hex chars>` name Rex gives windows it
/// creates, rather than one someone chose.
pub fn is_default_window_label(label: &str) -> bool {
    let Some(suffix) = label.strip_prefix("Window ") else {
        return false;
    };
    suffix.len() == 8 && suffix.bytes().all(|b| b.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn shell_blocks_have_their_window_ids_and_labels() {
        let view = SessionView::from_response(json!({
            "view": {
                "windows": [
                    {
                        "window_id": "window:w1",
                        "label": "Window 0d8c2049",
                        "focused_block_id": "block:b1",
                        "layers": [{
                            "blocks": [
                                {"block_id": "block:b1", "flavor": SHELL_FLAVOR},
                                {"block_id": "block:b_split", "flavor": SHELL_FLAVOR},
                                {"block_id": "block:b_non_shell", "flavor": "com.example.browser"}
                            ]
                        }]
                    },
                    {
                        "window_id": "window:w2",
                        "label": "server",
                        "focused_block_id": "block:b2"
                    }
                ]
            }
        }));
        assert_eq!(
            view.shell_blocks(),
            vec![
                ViewBlock {
                    block_id: "block:b1".into(),
                    window_id: Some("window:w1".into()),
                    window_label: Some("Window 0d8c2049".into()),
                },
                ViewBlock {
                    block_id: "block:b_split".into(),
                    window_id: Some("window:w1".into()),
                    window_label: Some("Window 0d8c2049".into()),
                },
                ViewBlock {
                    block_id: "block:b2".into(),
                    window_id: Some("window:w2".into()),
                    window_label: Some("server".into()),
                },
            ]
        );
        assert_eq!(view.first_block(), Some("block:b1"));
        assert!(view.contains_block("block:b_non_shell"));
        assert!(!view.contains_block("block:gone"));
        assert!(view.has_other_block("block:b1"));
        assert_eq!(view.window_for_block("block:b_split"), Some("window:w1"));
        assert_eq!(view.window_for_block("block:b2"), Some("window:w2"));
        assert_eq!(view.window_for_block("block:gone"), None);

        assert!(is_default_window_label("Window 0d8c2049"));
        assert!(!is_default_window_label("Window server"));
        assert!(!is_default_window_label("server"));
    }

    #[test]
    fn reads_layout_trees_and_loose_blocks() {
        let view = SessionView::from_response(json!({
            "windows": [{
                "id": "window:w1",
                "layout": {"split": [{"leaf": {"block_id": "block:b1"}}]}
            }]
        }));
        assert_eq!(view.first_block(), Some("block:b1"));
        assert_eq!(view.shell_blocks()[0].block_id, "block:b1");
        assert!(!view.has_other_block("block:b1"));

        let view = SessionView::from_response(json!({
            "view": {"blocks": [{"id": "block:b9"}]}
        }));
        assert_eq!(view.first_block(), Some("block:b9"));
        assert_eq!(view.shell_blocks()[0].window_id, None);
    }
}
