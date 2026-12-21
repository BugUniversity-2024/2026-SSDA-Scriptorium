//! Model layer: persistent data and every business rule of Scriptorium.
//!
//! The Model knows nothing about HTTP or HTML. Controllers call the functions in these modules
//! and hand the returned data to the View.

pub mod account;
pub mod build;
pub mod compiler;
pub mod entity;
pub mod file;
pub mod live;
pub mod membership;
pub mod migration;
pub mod objects;
pub mod project;
pub mod revision;
pub mod toolchain;

use std::fmt;

/// Errors of the Model layer. Controllers map them to HTTP responses.
#[derive(Debug, thiserror::Error)]
pub enum ModelError {
    /// The requested record does not exist.
    #[error("{0} not found")]
    NotFound(&'static str),
    /// The input breaks a business rule; the message is safe to show to the user.
    #[error("{0}")]
    Invalid(String),
    /// The operation conflicts with the current state; the message is safe to show to the user.
    #[error("{0}")]
    Conflict(String),
    /// The account may see the project but not do this; the message is safe to show to the user.
    #[error("{0}")]
    Forbidden(String),
    /// A database failure.
    #[error("database error: {0}")]
    Database(String),
    /// A filesystem failure while handling artifacts.
    #[error("storage error: {0}")]
    Storage(#[from] std::io::Error),
}

impl ModelError {
    pub(crate) fn invalid(message: impl fmt::Display) -> Self {
        Self::Invalid(message.to_string())
    }
}

impl From<aster_forge_db::DbError> for ModelError {
    fn from(error: aster_forge_db::DbError) -> Self {
        Self::Database(error.to_string())
    }
}

impl From<sea_orm::DbErr> for ModelError {
    fn from(error: sea_orm::DbErr) -> Self {
        Self::Database(error.to_string())
    }
}

/// Result type of the Model layer.
pub type ModelResult<T> = Result<T, ModelError>;

pub use aster_forge_utils::time::{Clock, SystemClock};

/// Reads `clock` the way every stored timestamp is taken: whole microseconds, inside the storable
/// range. Called inside a transaction, so the reading follows the write lock.
pub(crate) fn now(clock: &dyn Clock) -> ModelResult<chrono::DateTime<chrono::Utc>> {
    aster_forge_utils::time::stored_now(clock)
        .map_err(|problem| ModelError::Database(format!("system clock: {problem}")))
}

/// Hex-encoded SHA-256 of `bytes`.
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest;
    let digest = sha2::Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}
