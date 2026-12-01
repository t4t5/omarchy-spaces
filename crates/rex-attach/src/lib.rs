//! Transparent VT pass-through TTY bridge for attaching any Unix terminal to a
//! Rex shell block.

pub mod attach;
pub mod error;
pub mod queries;
pub mod tty;

pub use attach::{AttachHooks, AttachOptions, BlockState, NoopHooks, run, run_with_hooks};
pub use error::{Error, Result};
pub use queries::{ApcStripper, QueryFilter, SnapshotSkipper};
pub use tty::ExitReason;
