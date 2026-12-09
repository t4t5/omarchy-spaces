//! Errors returned by `rex-client`.

use std::io;

use crate::data::DataRejectReason;
use crate::types::ApiError;

/// `Result` with [`Error`] as its default error type.
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// A Rex server address that [`Endpoint`](crate::Endpoint) can't accept.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct InvalidEndpoint(pub(crate) String);

/// Why a Rex operation failed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The server address is malformed or unsupported.
    #[error(transparent)]
    InvalidEndpoint(#[from] InvalidEndpoint),

    /// The server couldn't be reached, or it refused the WebSocket upgrade.
    /// The source says why, for example `ConnectionRefused` or `NotFound` when
    /// no server is listening on a local socket, or `TimedOut`.
    #[error("can't connect to Rex server at {endpoint}")]
    Connect {
        endpoint: String,
        #[source]
        source: io::Error,
    },

    /// ssh can't log in to the server until someone answers it: their key
    /// agent refused the key or nobody approved it in time, or ssh needs a
    /// passphrase or a new host key. Connecting fails with this, without
    /// asking again, until [`ssh_login`](crate::ssh_login) succeeds.
    #[error("can't log in to {endpoint}: {reason}")]
    SshRefused { endpoint: String, reason: String },

    /// Reading from or writing to an open connection failed, including
    /// timeouts. `during` says what the client was doing.
    #[error("{during}")]
    Io {
        during: &'static str,
        #[source]
        source: io::Error,
    },

    /// The server closed the connection.
    #[error("Rex closed the connection")]
    Closed,

    /// The server answered a request with an error.
    #[error(transparent)]
    Api(#[from] ApiError),

    /// The server refused to open a terminal data stream.
    #[error("Rex data stream rejected: {0}")]
    DataRejected(DataRejectReason),

    /// The server sent something this client doesn't understand: an
    /// unexpected frame, invalid JSON, or a reply missing a required field.
    #[error("{0}")]
    Protocol(String),
}

impl Error {
    /// The server's error, if it answered a request with one.
    pub fn api(&self) -> Option<&ApiError> {
        match self {
            Self::Api(err) => Some(err),
            _ => None,
        }
    }

    pub(crate) fn protocol(message: impl Into<String>) -> Self {
        Self::Protocol(message.into())
    }
}

/// Attaches what the client was doing to an I/O error.
pub(crate) trait IoContext<T> {
    fn during(self, during: &'static str) -> Result<T>;
}

impl<T> IoContext<T> for io::Result<T> {
    fn during(self, during: &'static str) -> Result<T> {
        self.map_err(|source| Error::Io { during, source })
    }
}
