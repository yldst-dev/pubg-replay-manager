use std::path::PathBuf;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum VaultError {
    #[error("core error: {0}")]
    Core(#[from] replay_core::CoreError),

    #[error("database error: {0}")]
    Db(#[from] rusqlite::Error),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("TOML serialization error: {0}")]
    TomlSer(#[from] toml::ser::Error),

    #[error("TOML parse error: {0}")]
    TomlDe(#[from] toml::de::Error),

    #[error("replay not found: {0}")]
    ReplayNotFound(String),

    #[error("match directory changed during backup: {0}")]
    SourceMutatedDuringBackup(String),

    #[error("slot swap deferred because Demos is busy: {reason}")]
    SwapDeferredBusy { reason: String },

    #[error("integrity verification failed for {match_id}: mismatched files {mismatched:?}")]
    IntegrityMismatch {
        match_id: String,
        mismatched: Vec<String>,
    },

    #[error("unsafe archive path rejected (Zip Slip protection): {0}")]
    UnsafeArchivePath(String),

    #[error("invalid package archive: {0}")]
    InvalidPackage(String),

    #[error("vault root is not accessible: {0}")]
    VaultUnavailable(PathBuf),

    #[error("no slot snapshot available to undo")]
    NoSnapshotAvailable,

    #[error(
        "patch mismatch blocks normal restore for {match_id}; use experimental copy if desired"
    )]
    PatchMismatchBlocked { match_id: String },
}

pub type Result<T> = std::result::Result<T, VaultError>;
