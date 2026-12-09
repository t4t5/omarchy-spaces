//! Errors returned by `rex-attach`.

use std::io;

/// `Result` with [`Error`] as its default error type.
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Why an attach couldn't start or ended in failure.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The outer terminal couldn't be set up: raw mode or signal handlers.
    #[error("{during}")]
    Terminal {
        during: &'static str,
        #[source]
        source: io::Error,
    },

    /// Rex has no block or session matching the target.
    #[error("{0}")]
    NotFound(String),

    /// Talking to the Rex server failed.
    #[error(transparent)]
    Rex(#[from] rex_client::Error),
}

pub(crate) trait TerminalContext<T> {
    fn during(self, during: &'static str) -> Result<T>;
}

impl<T> TerminalContext<T> for io::Result<T> {
    fn during(self, during: &'static str) -> Result<T> {
        self.map_err(|source| Error::Terminal { during, source })
    }
}
