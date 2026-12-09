//! Transparent VT pass-through TTY bridge for attaching any Unix terminal to a
//! Rex shell block.

pub mod attach;
pub mod error;
pub mod lookup;
pub mod queries;

pub use attach::{
    AttachHooks, AttachOptions, BlockState, ExitReason, NoopHooks, open_with_system, run,
    run_with_hooks,
};
pub use error::{Error, Result};
pub use lookup::{AttachLookup, connect_for_attach, destroy_if_empty, find_block_session};
pub use queries::{ApcStripper, QueryFilter, SnapshotSkipper};
