pub mod archive_zst;
pub mod backup_tx;
pub mod db;
pub mod error;
pub mod fs_retry;
pub mod hash;
pub mod ntfs_recovery;
pub mod package_io;
pub mod paths;
pub mod quota_gc;
pub mod restore_tx;
pub mod sidecar;
pub mod spool;

pub use archive_zst::{
    compress_replay_to_archive, extract_archive_to_dir, read_sidecar_and_replayinfo_from_archive,
};
pub use backup_tx::{
    BackupOutcome, backup_match_directory, cleanup_stale_staging, create_repaired_copy,
};
pub use db::{PatchEraRow, PendingSwapRow, RebuildReport, VaultDb, rebuild_index_from_disk};
pub use error::{Result, VaultError};
pub use fs_retry::{probe_dir_exclusive_handles, retry_io};
pub use hash::{FileHashEntry, compute_tree_blake3, copy_and_hash_file, verify_directory_hashes};
pub use ntfs_recovery::{
    DeletedReplayCandidate, RecoveryBatchReport, RecoveryGrade, RecoveryScanReport,
    RecoverySourceKind, recover_deleted_candidates, scan_deleted_replays,
};
pub use package_io::{
    PackageImportReport, PackageManifest, export_pubgreplay_package, import_pubgreplay_package,
};
pub use paths::{
    AppConfig, AppMode, InGameKeepPolicy, VaultPaths, default_game_user_settings_ini,
    default_pubg_demos_dir, disk_free_bytes, is_onedrive_path, same_ntfs_volume,
};
pub use quota_gc::{QuotaGcReport, run_quota_gc};
pub use restore_tx::{
    SwapExecutionReport, evict_folders_from_demos, execute_slot_swap, restore_experimental_copy,
    undo_last_swap,
};
pub use sidecar::{SIDECAR_FILENAME, VaultSidecar};
pub use spool::{SpoolDrainReport, backup_to_spool, drain_spool_into_vault, is_vault_accessible};
