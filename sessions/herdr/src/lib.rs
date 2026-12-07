//! `space-herdr`: Herdr (`herdr-core` / `hc`) session provider for Omarchy Spaces.
//!
//! Composes purely on Spaces' public primitives (`space new/tab/terminal --exec`,
//! `--beside`, `space meta`, `space events`, OSC 7501/7577 via `space shell`,
//! and `windows/<pid>.json`) and reuses the `hc` CLI (`hc connect`, `hc events`,
//! `hc attach`) instead of implementing `herdr-core`'s binary wire framing.

pub mod attach;
pub mod commands;
pub mod daemon;
pub mod doc;
pub mod hc;
pub mod spaces;
