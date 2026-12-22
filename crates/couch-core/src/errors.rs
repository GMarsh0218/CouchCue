//! Public, credential-free errors from catalog, indexer, and torrent subsystems.

use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IntegrationError {
    pub message: String,
    pub code: String,
    pub status: u16,
}

impl IntegrationError {
    pub fn new(message: impl Into<String>, code: impl Into<String>, status: u16) -> Self {
        Self {
            message: message.into(),
            code: code.into(),
            status,
        }
    }

    pub fn upstream(message: impl Into<String>) -> Self {
        Self::new(message, "upstream_unavailable", 502)
    }
}

impl fmt::Display for IntegrationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for IntegrationError {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TorrentError(pub String);

impl TorrentError {
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for TorrentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for TorrentError {}

#[derive(Clone, Debug)]
pub enum ApiFailure {
    Integration(IntegrationError),
    Torrent(TorrentError),
    BadRequest(String),
    Forbidden(String),
    NotFound(String),
    /// A local failure with a message written for users.
    Failed(&'static str),
    /// Raw diagnostic text. It can hold paths, SQL or panic messages, so it is never shown.
    Internal(String),
}

impl From<IntegrationError> for ApiFailure {
    fn from(e: IntegrationError) -> Self {
        Self::Integration(e)
    }
}

impl From<TorrentError> for ApiFailure {
    fn from(e: TorrentError) -> Self {
        Self::Torrent(e)
    }
}
