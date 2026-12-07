//! Herdr-specific Spaces metadata keys and re-exports of `space-session`'s CLI
//! client.

pub use space_session::spaces::*;

/// Space metadata key linking a Spaces space to its `herdr-app` space ID.
pub const HERDR_SPACE_META_KEY: &str = "herdr.space";
/// Herdr's session provider id.
pub const PROVIDER_ID: &str = "herdr";

pub fn herdr_space(space: &SpaceInfo) -> Option<&str> {
    space.meta_str(HERDR_SPACE_META_KEY)
}
