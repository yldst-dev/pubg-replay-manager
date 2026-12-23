use std::fs;

use replay_core::{PatchCompatibility, StorageState, evaluate_patch_compatibility};
use serde::{Deserialize, Serialize};

use crate::archive_zst::compress_replay_to_archive;
use crate::db::VaultDb;
use crate::error::Result;
use crate::fs_retry::remove_dir_all_with_retry;
use crate::paths::{AppConfig, VaultPaths, disk_free_bytes};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct QuotaGcReport {
    pub compressed_count: usize,
    pub pruned_count: usize,
    pub bytes_freed: u64,
    pub remaining_vault_bytes: u64,
}

/// Smart Storage Quota & Free-Space Garbage Collector (Scenario 17):
/// - Permanently protects: current-patch replays, pinned (`is_pinned`), video-capture-flagged
///   (`needs_video_capture`), and replays that have any `timeline_bookmarks`.
/// - Pass 1: Compress unprotected old-patch raw directories with `zstd`.
/// - Pass 2: If still exceeding quota or below minimum free space, prune oldest unprotected old-patch archives.
pub fn run_quota_gc(
    vault_paths: &VaultPaths,
    db: &VaultDb,
    config: &AppConfig,
) -> Result<QuotaGcReport> {
    let mut report = QuotaGcReport::default();
    let baseline = db.get_current_patch_era()?.map(|e| e.signature());
    let bookmarked_ids = db.all_bookmarked_match_ids()?;

    let mut replays = db.list_replays()?;
    let mut total_vault_bytes: u64 = replays.iter().map(|r| r.total_bytes).sum();

    let needs_reclaim = |current_used: u64| -> bool {
        let over_quota = config.quota_max_bytes.is_some_and(|cap| current_used > cap);
        let low_disk = disk_free_bytes(&vault_paths.vault_root)
            .is_some_and(|free| free < config.min_free_disk_bytes);
        over_quota || low_disk
    };

    if !needs_reclaim(total_vault_bytes) && !config.auto_compress_old_patches {
        report.remaining_vault_bytes = total_vault_bytes;
        return Ok(report);
    }

    // Oldest first for both compression and pruning
    replays.sort_by_key(|r| r.recorded_at);

    // Pass 1: Compress unprotected old-patch RawDirectory replays
    for rec in &replays {
        if !needs_reclaim(total_vault_bytes) && !config.auto_compress_old_patches {
            break;
        }
        if rec.storage_state != StorageState::RawDirectory {
            continue;
        }
        let compat = evaluate_patch_compatibility(&rec.patch_signature, baseline.as_ref());
        let is_current_patch = compat != PatchCompatibility::MajorMismatch;
        let has_bookmarks = bookmarked_ids.contains(&rec.match_id);
        if rec.is_protected(is_current_patch, has_bookmarks) {
            continue;
        }

        let before = rec.total_bytes;
        if let Ok(after) = compress_replay_to_archive(
            vault_paths,
            db,
            &rec.match_id,
            config.zstd_compression_level,
        ) {
            let freed = before.saturating_sub(after);
            total_vault_bytes = total_vault_bytes.saturating_sub(freed);
            report.compressed_count += 1;
            report.bytes_freed += freed;
        }
    }

    // Pass 2: Prune unprotected old-patch replays ONLY if still over quota / low disk space
    if needs_reclaim(total_vault_bytes) {
        let mut refreshed = db.list_replays()?;
        refreshed.sort_by_key(|r| r.recorded_at);
        for rec in &refreshed {
            if !needs_reclaim(total_vault_bytes) {
                break;
            }
            let compat = evaluate_patch_compatibility(&rec.patch_signature, baseline.as_ref());
            let is_current_patch = compat != PatchCompatibility::MajorMismatch;
            let has_bookmarks = bookmarked_ids.contains(&rec.match_id);
            if rec.is_protected(is_current_patch, has_bookmarks) {
                continue;
            }

            let target = vault_paths.vault_root.join(&rec.vault_rel_path);
            let removed_ok = match rec.storage_state {
                StorageState::CompressedArchive => {
                    !target.exists() || fs::remove_file(&target).is_ok()
                }
                StorageState::RawDirectory => remove_dir_all_with_retry(&target).is_ok(),
                _ => true,
            };
            if removed_ok {
                db.delete_replay(&rec.match_id)?;
                total_vault_bytes = total_vault_bytes.saturating_sub(rec.total_bytes);
                report.pruned_count += 1;
                report.bytes_freed += rec.total_bytes;
            }
        }
    }

    report.remaining_vault_bytes = total_vault_bytes;
    Ok(report)
}
