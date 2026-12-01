//! What `session.attach` and `session.view` show of a Rex session: its
//! windows, their layers and layouts, and the blocks in them.
//!
//! The types follow the schema the server publishes (`rex api describe
//! session.view`). Fields Rex may send as `null` read as empty, and values
//! Rex may add later (a new layer kind, say) read as the fallback its schema
//! names, so a newer server doesn't break an older client.

use serde::{Deserialize, Deserializer};

use crate::types::ViewBlock;

/// The flavor of Rex's terminal shell blocks.
pub const SHELL_FLAVOR: &str = "com.superlogical.terminal.shell";

/// A Rex session's windows and blocks, from [`RexControl::attach_session`] or
/// [`RexControl::view_session`].
///
/// It holds only blocks that are in a window: detached blocks aren't in it.
///
/// [`RexControl::attach_session`]: crate::RexControl::attach_session
/// [`RexControl::view_session`]: crate::RexControl::view_session
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct SessionView {
    /// The session's ID.
    #[serde(deserialize_with = "nullable")]
    pub session_id: String,
    /// The view's revision. A larger one is a newer view of the same session,
    /// even across a server restart, so keep the view with the highest.
    pub revision: u64,
    /// The session's label.
    #[serde(default)]
    pub label: Option<String>,
    /// The window the session shows, if it has any.
    #[serde(default)]
    pub active_window_id: Option<String>,
    /// The session's windows, in tab order.
    #[serde(default, deserialize_with = "nullable")]
    pub windows: Vec<Window>,
}

/// A window in a [`SessionView`]: a tab in Rex.app.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Window {
    /// The window's ID.
    #[serde(deserialize_with = "nullable")]
    pub window_id: String,
    /// The window's label, which is `Window <id>` until someone names it
    /// ([`is_default_window_label`]).
    #[serde(default)]
    pub label: Option<String>,
    /// The block that receives typing while the window is active.
    #[serde(default)]
    pub focused_block_id: Option<String>,
    /// The focused block, if it's zoomed to fill the window.
    #[serde(default)]
    pub zoomed_block_id: Option<String>,
    /// The tiled layer's block zoomed to fill the window, if any.
    #[serde(default)]
    pub tiled_zoomed_block_id: Option<String>,
    /// The window's layers, from back to front. The first is the tiled layer.
    #[serde(deserialize_with = "nullable")]
    pub layers: Vec<Layer>,
}

/// A layer of a [`Window`]: the tiled layer that fills it, or a floating one.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Layer {
    /// The layer's ID.
    #[serde(deserialize_with = "nullable")]
    pub layer_id: String,
    /// How the layer is placed.
    pub kind: LayerKind,
    /// How the layer is presented.
    #[serde(default, deserialize_with = "nullable")]
    pub state: LayerState,
    /// Where the layer sits, as `[x, y, w, h]` fractions of the window.
    pub bounds: [f64; 4],
    /// How the layer divides its space between blocks. `None` when it's empty.
    pub layout: Option<LayoutNode>,
    /// The layer's blocks, in layout order.
    #[serde(deserialize_with = "nullable")]
    pub blocks: Vec<Block>,
}

/// How a [`Layer`] is placed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LayerKind {
    /// The layer that holds the window's layout and fills it.
    Tiled,
    /// A floating layer. Kinds this crate doesn't know read as this, as Rex
    /// asks.
    #[serde(other)]
    Floating,
}

/// How a [`Layer`] is presented.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LayerState {
    /// Not drawn, though its blocks keep running. Only a floating layer can be
    /// minimized.
    Minimized,
    /// Drawn as usual. States this crate doesn't know read as this, as Rex
    /// asks.
    #[default]
    #[serde(other)]
    Normal,
}

/// A node of a [`Layer`]'s layout tree: either a block or a split in two.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct LayoutNode {
    /// Where the node sits, as `[x, y, w, h]` fractions of the window.
    pub rect: [f64; 4],
    /// The block at this node. Set only when `split` isn't.
    #[serde(default)]
    pub block_id: Option<String>,
    /// How this node divides in two. Set only when `block_id` isn't.
    #[serde(default)]
    pub split: Option<Box<Split>>,
}

/// A split in a [`LayoutNode`] tree.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Split {
    /// The split's ID, which stays the same while the split exists.
    #[serde(deserialize_with = "nullable")]
    pub split_id: String,
    /// Which way the space is divided.
    pub direction: SplitDirection,
    /// The fraction of the space that `before` gets, between 0 and 1.
    pub ratio: f64,
    /// The node on the left or top.
    pub before: LayoutNode,
    /// The node on the right or bottom.
    pub after: LayoutNode,
}

/// Which way a [`Split`] divides its space.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SplitDirection {
    /// `before` above `after`.
    Vertical,
    /// `before` on the left, `after` on the right. Directions this crate
    /// doesn't know read as this, as Rex asks.
    #[serde(other)]
    Horizontal,
}

/// A block in a [`Layer`].
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Block {
    /// The block's ID.
    #[serde(deserialize_with = "nullable")]
    pub block_id: String,
    /// The block's label.
    #[serde(default)]
    pub label: Option<String>,
    /// The creator that made the block, such as `com.superlogical.terminal`.
    #[serde(default)]
    pub creator_name: Option<String>,
    /// The flavor the block was made from, such as [`SHELL_FLAVOR`].
    #[serde(default)]
    pub flavor: Option<String>,
    /// The machine and account the block runs as. A block whose `host_id`
    /// differs from the local server's is remote.
    #[serde(default)]
    pub host_id: Option<String>,
    /// The client that owns the block, if any.
    #[serde(default)]
    pub owner: Option<String>,
}

impl SessionView {
    /// Every block in every window, in window order and then layout order,
    /// with the window it's in.
    pub fn blocks(&self) -> impl Iterator<Item = (&Window, &Block)> {
        self.windows
            .iter()
            .flat_map(|win| win.blocks().map(move |block| (win, block)))
    }

    /// Every terminal shell block, in display order, with the window it's in.
    /// Window labels are as Rex reports them, including its default
    /// `Window <id>` ones ([`is_default_window_label`]).
    pub fn shell_blocks(&self) -> Vec<ViewBlock> {
        self.blocks()
            .filter(|(_, block)| block.is_shell())
            .map(|(win, block)| ViewBlock {
                block_id: block.block_id.clone(),
                window_id: Some(win.window_id.clone()),
                window_label: win
                    .label
                    .as_deref()
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .map(String::from),
            })
            .collect()
    }

    /// The block to attach to by default: the first window's focused block, or
    /// else its first block of any flavor.
    pub fn first_block(&self) -> Option<&str> {
        self.windows.iter().find_map(|win| {
            win.focused_block_id
                .as_deref()
                .or_else(|| win.blocks().next().map(|b| b.block_id.as_str()))
        })
    }

    /// Whether the session holds `block_id` in one of its windows.
    pub fn contains_block(&self, block_id: &str) -> bool {
        self.window_for_block(block_id).is_some()
    }

    /// Whether the session holds a block other than `block_id` in one of its
    /// windows.
    pub fn has_other_block(&self, block_id: &str) -> bool {
        self.blocks().any(|(_, block)| block.block_id != block_id)
    }

    /// The window holding `block_id`.
    pub fn window_for_block(&self, block_id: &str) -> Option<&Window> {
        self.windows.iter().find(|win| win.contains_block(block_id))
    }
}

impl Window {
    /// The window's blocks, layer by layer from back to front.
    pub fn blocks(&self) -> impl Iterator<Item = &Block> {
        self.layers.iter().flat_map(|layer| &layer.blocks)
    }

    /// Whether `block_id` is in this window.
    pub fn contains_block(&self, block_id: &str) -> bool {
        self.blocks().any(|block| block.block_id == block_id)
    }
}

impl Block {
    /// Whether this is a terminal shell block ([`SHELL_FLAVOR`]).
    pub fn is_shell(&self) -> bool {
        self.flavor.as_deref() == Some(SHELL_FLAVOR)
    }
}

/// Whether `label` is the `Window <8 hex chars>` name Rex gives windows it
/// creates, rather than one someone chose.
pub fn is_default_window_label(label: &str) -> bool {
    let Some(suffix) = label.strip_prefix("Window ") else {
        return false;
    };
    suffix.len() == 8 && suffix.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Reads a value Rex may send as `null` (Go's nil slices and strings) as its
/// default.
fn nullable<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn shell(id: &str) -> serde_json::Value {
        json!({
            "block_id": id,
            "label": "shell",
            "creator_name": "com.superlogical.terminal",
            "flavor": SHELL_FLAVOR,
            "host_id": "0e9d6c1f-4a3b-4a52-9c85-2f6d3f6f2f10"
        })
    }

    /// A view as Rex 0.1.0-preview25 sends it: a window split three ways with
    /// a minimized floating layer, and a window with one block.
    fn view() -> SessionView {
        serde_json::from_value(json!({
            "revision": 109,
            "session_id": "session:s1",
            "label": "work",
            "active_window_id": "window:w1",
            "windows": [
                {
                    "window_id": "window:w1",
                    "label": "Window 0d8c2049",
                    "focused_block_id": "block:b2",
                    "layers": [
                        {
                            "layer_id": "layer:l1",
                            "kind": "tiled",
                            "bounds": [0, 0, 1, 1],
                            "layout": {
                                "rect": [0, 0, 1, 1],
                                "split": {
                                    "split_id": "split:s1",
                                    "direction": "horizontal",
                                    "ratio": 0.5,
                                    "before": {"rect": [0, 0, 0.5, 1], "block_id": "block:b1"},
                                    "after": {
                                        "rect": [0.5, 0, 0.5, 1],
                                        "split": {
                                            "split_id": "split:s2",
                                            "direction": "vertical",
                                            "ratio": 0.5,
                                            "before": {"rect": [0.5, 0, 0.5, 0.5], "block_id": "block:b2"},
                                            "after": {"rect": [0.5, 0.5, 0.5, 0.5], "block_id": "block:browser"}
                                        }
                                    }
                                }
                            },
                            "blocks": [
                                shell("block:b1"),
                                shell("block:b2"),
                                {"block_id": "block:browser", "flavor": "com.example.browser"}
                            ]
                        },
                        {
                            "layer_id": "layer:l2",
                            "kind": "floating",
                            "state": "minimized",
                            "bounds": [0.1, 0.1, 0.8, 0.8],
                            "layout": {"rect": [0.1, 0.1, 0.8, 0.8], "block_id": "block:float"},
                            "blocks": [shell("block:float")]
                        }
                    ]
                },
                {
                    "window_id": "window:w2",
                    "label": " server ",
                    "focused_block_id": "block:b3",
                    "layers": [{
                        "layer_id": "layer:l3",
                        "kind": "tiled",
                        "bounds": [0, 0, 1, 1],
                        "layout": {"rect": [0, 0, 1, 1], "block_id": "block:b3"},
                        "blocks": [shell("block:b3")]
                    }]
                }
            ]
        }))
        .unwrap()
    }

    #[test]
    fn reads_layers_layouts_and_blocks() {
        let view = view();
        assert_eq!(view.revision, 109);
        assert_eq!(view.active_window_id.as_deref(), Some("window:w1"));

        let layers = &view.windows[0].layers;
        assert_eq!(layers[0].kind, LayerKind::Tiled);
        assert_eq!(layers[0].state, LayerState::Normal);
        assert_eq!(layers[1].kind, LayerKind::Floating);
        assert_eq!(layers[1].state, LayerState::Minimized);
        assert_eq!(layers[1].bounds, [0.1, 0.1, 0.8, 0.8]);

        let split = layers[0].layout.as_ref().unwrap().split.as_ref().unwrap();
        assert_eq!(split.direction, SplitDirection::Horizontal);
        assert_eq!(split.before.block_id.as_deref(), Some("block:b1"));
        let inner = split.after.split.as_ref().unwrap();
        assert_eq!(inner.direction, SplitDirection::Vertical);
        assert_eq!(inner.after.block_id.as_deref(), Some("block:browser"));
    }

    #[test]
    fn shell_blocks_have_their_window_ids_and_labels() {
        let blocks = view().shell_blocks();
        let summary: Vec<_> = blocks
            .iter()
            .map(|b| {
                (
                    b.block_id.as_str(),
                    b.window_id.as_deref(),
                    b.window_label.as_deref(),
                )
            })
            .collect();
        assert_eq!(
            summary,
            [
                ("block:b1", Some("window:w1"), Some("Window 0d8c2049")),
                ("block:b2", Some("window:w1"), Some("Window 0d8c2049")),
                ("block:float", Some("window:w1"), Some("Window 0d8c2049")),
                ("block:b3", Some("window:w2"), Some("server")),
            ]
        );
    }

    #[test]
    fn finds_blocks_and_their_windows() {
        let view = view();
        assert_eq!(view.first_block(), Some("block:b2"));
        assert!(view.contains_block("block:browser"));
        assert!(!view.contains_block("block:gone"));
        // Only blocks count, not other fields that name one.
        assert!(!view.contains_block("window:w1"));
        assert!(view.has_other_block("block:b1"));
        let window_id = |id| view.window_for_block(id).map(|w| w.window_id.as_str());
        assert_eq!(window_id("block:float"), Some("window:w1"));
        assert_eq!(window_id("block:b3"), Some("window:w2"));
        assert_eq!(window_id("block:gone"), None);
    }

    #[test]
    fn first_block_falls_back_to_the_first_listed_block() {
        let mut view = view();
        view.windows[0].focused_block_id = None;
        assert_eq!(view.first_block(), Some("block:b1"));
    }

    #[test]
    fn reads_nulls_and_unknown_values_as_rex_asks() {
        let view: SessionView = serde_json::from_value(json!({
            "revision": 0,
            "session_id": "session:s1",
            "windows": [{
                "window_id": "window:w1",
                "layers": [{
                    "layer_id": "layer:l1",
                    "kind": "docked",
                    "state": "shaded",
                    "bounds": [0, 0, 1, 1],
                    "layout": {
                        "rect": [0, 0, 1, 1],
                        "split": {
                            "split_id": null,
                            "direction": "diagonal",
                            "ratio": 0.5,
                            "before": {"rect": [0, 0, 1, 1], "block_id": "block:b1"},
                            "after": {"rect": [0, 0, 1, 1], "block_id": "block:b2"}
                        }
                    },
                    "blocks": null
                }]
            }]
        }))
        .unwrap();
        let layer = &view.windows[0].layers[0];
        assert_eq!(layer.kind, LayerKind::Floating);
        assert_eq!(layer.state, LayerState::Normal);
        assert!(layer.blocks.is_empty());
        let split = layer.layout.as_ref().unwrap().split.as_ref().unwrap();
        assert_eq!(split.split_id, "");
        assert_eq!(split.direction, SplitDirection::Horizontal);
        assert!(!view.has_other_block("block:b1"));

        let empty: SessionView =
            serde_json::from_value(json!({"revision": 0, "session_id": null, "windows": null}))
                .unwrap();
        assert!(empty.windows.is_empty());
        assert_eq!(empty.first_block(), None);
    }

    #[test]
    fn default_window_labels() {
        assert!(is_default_window_label("Window 0d8c2049"));
        assert!(!is_default_window_label("Window server"));
        assert!(!is_default_window_label("server"));
    }
}
