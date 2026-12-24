// SPDX-License-Identifier: AGPL-3.0-or-later
//! Error type shared by the device archive.

use std::path::PathBuf;

use thiserror::Error;

/// Errors returned by [`crate::DeviceStore`] and record normalization.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum DeviceError {
    /// A filesystem operation failed.
    #[error("failed to {action} `{path}`: {source}")]
    Io {
        /// Short description of the failed operation (for example `read`).
        action: &'static str,
        /// Path the operation targeted.
        path: PathBuf,
        /// Underlying operating-system error.
        #[source]
        source: std::io::Error,
    },

    /// The file is not valid JSON or does not have the expected top-level shape.
    #[error("corrupt device store `{path}`: {message}")]
    Corrupt {
        /// Path of the unreadable store.
        path: PathBuf,
        /// Parser or schema message.
        message: String,
    },

    /// The file was written by a newer version than this build understands.
    #[error(
        "unsupported device store version {found} in `{path}` (this build supports version {supported})"
    )]
    UnsupportedVersion {
        /// Version found in the file.
        found: u32,
        /// Version supported by this build.
        supported: u32,
        /// Path of the store.
        path: PathBuf,
    },

    /// A record in the file failed validation.
    #[error("invalid device record #{index} in `{path}`: {message}")]
    InvalidRecord {
        /// 1-based position of the record in the `devices` array.
        index: usize,
        /// Path of the store.
        path: PathBuf,
        /// Why the record was rejected.
        message: String,
    },

    /// The same canonical device ID appeared more than once in a file.
    #[error("duplicate device id `{0}` in device store")]
    DuplicateId(String),

    /// The supplied device ID is empty after removing whitespace.
    #[error("device id must not be empty")]
    InvalidId,

    /// `add` was called with an ID that already exists.
    #[error("device `{0}` already exists")]
    AlreadyExists(String),

    /// The requested device ID is not in the store.
    #[error("device `{0}` not found")]
    NotFound(String),

    /// A save operation required a bound path but the store has none.
    #[error("device store has no bound path; call `save_to`, `set_path`, or load from a path")]
    NoPath,

    /// The store could not be serialized to JSON.
    #[error("failed to serialize device store: {0}")]
    Serialize(String),
}
