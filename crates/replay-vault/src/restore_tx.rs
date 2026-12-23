use std::collections::HashSet;
use std::fs;
use std::path::Path;

use chrono::Utc;
use replay_core::{
    ActiveDemoSlot, PatchCompatibility, PatchSignature, ReplayInfoDocument, ReplayRecord,
    RequestedRestoreItem, SlotSnapshot, StorageState, SwapPlan, SwapPlanRequest,
    evaluate_patch_compatibility, is_short_session, parse_folder_name, plan_slot_swap,
};
use serde::{Deserialize, Serialize};
use walkdir::WalkDir;

use crate::archive_zst::extract_archive_to_dir;
use crate::backup_tx::backup_match_directory;
use crate::db::VaultDb;
use crate::error::{Result, VaultError};
use crate::fs_retry::{
    hard_link_with_retry, probe_dir_exclusive_handles, remove_demos_dir_preserving_vault_readonly,
    remove_dir_all_with_retry, rename_with_retry,
};
use crate::hash::{hash_file_streaming, normalize_rel_path, verify_directory_hashes};
use crate::paths::{InGameKeepPolicy, VaultPaths, same_ntfs_volume};
use crate::sidecar::SIDECAR_FILENAME;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SwapExecutionReport {
    pub snapshot_id: String,
    pub plan: SwapPlan,
    pub backed_up_count: usize,
    pub evicted_count: usize,
    pub restored_count: usize,
    pub hardlink_restores: usize,
    pub copy_restores: usize,
}

/// Scans `demos_dir` and returns active slot metadata along with whether any folder is currently live (`bIsLive == true`).
pub fn inspect_active_demos_slots(
    demos_dir: &Path,
    db: &VaultDb,
    pinned_in_demos: &HashSet<String>,
) -> Result<(Vec<ActiveDemoSlot>, Vec<String>)> {
    let mut slots = Vec::new();
    let mut live_folders = Vec::new();
    if !demos_dir.is_dir() {
        return Ok((slots, live_folders));
    }

    for entry in fs::read_dir(demos_dir)?.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let folder_name = entry.file_name().to_string_lossy().to_string();
        if folder_name.starts_with('.') {
            continue;
        }
        let ri_path = path.join("PUBG.replayinfo");
        let Ok(doc) = ReplayInfoDocument::from_file(&ri_path) else {
            continue;
        };

        if doc.info.is_live {
            live_folders.push(folder_name.clone());
        }

        let vault_entry = db.get_replay_by_folder(&folder_name)?;
        let is_in_vault = vault_entry.is_some();
        let replayinfo_modified = match &vault_entry {
            Some(rec) => {
                let files = db.list_replay_files(&rec.match_id)?;
                if let Some(expected_ri) = files
                    .iter()
                    .find(|f| f.rel_path.eq_ignore_ascii_case("PUBG.replayinfo"))
                {
                    match hash_file_streaming(&ri_path) {
                        Ok((_, hash)) => hash != expected_ri.file_blake3,
                        Err(_) => true,
                    }
                } else {
                    true
                }
            }
            None => true,
        };

        let tokens = parse_folder_name(&folder_name);
        slots.push(ActiveDemoSlot {
            folder_name: folder_name.clone(),
            match_id: vault_entry
                .as_ref()
                .map(|v| v.match_id.clone())
                .unwrap_or_else(|| folder_name.clone()),
            recorded_at: doc.info.timestamp,
            is_in_vault,
            replayinfo_modified,
            is_pinned_in_demos: pinned_in_demos.contains(&folder_name),
            is_short_or_arcade: is_short_session(doc.info.length_in_ms)
                || tokens.is_arcade_or_custom,
        });
    }

    Ok((slots, live_folders))
}

/// Computes a preview `SwapPlan` without modifying any files.
pub fn preview_slot_swap(
    demos_dir: &Path,
    db: &VaultDb,
    requested_match_ids: &[String],
    max_active_slots: usize,
    pinned_in_demos: &HashSet<String>,
) -> Result<SwapPlan> {
    let (current_demos, _) = inspect_active_demos_slots(demos_dir, db, pinned_in_demos)?;
    let mut requested = Vec::with_capacity(requested_match_ids.len());
    for mid in requested_match_ids {
        let rec = db
            .get_replay(mid)?
            .ok_or_else(|| VaultError::ReplayNotFound(mid.clone()))?;
        requested.push(RequestedRestoreItem {
            match_id: rec.match_id,
            folder_name: rec.folder_name,
        });
    }

    Ok(plan_slot_swap(&SwapPlanRequest {
        current_demos,
        requested,
        max_active_slots,
    })?)
}

/// Executes the 7-step `Sync-Before-Swap` safe slot replacement protocol (PLAN Section 5.1).
#[allow(clippy::too_many_arguments)]
pub fn execute_slot_swap(
    vault_paths: &VaultPaths,
    db: &mut VaultDb,
    demos_dir: &Path,
    requested_match_ids: &[String],
    max_active_slots: usize,
    pinned_in_demos: &HashSet<String>,
    keep_policy: InGameKeepPolicy,
    allow_major_mismatch: bool,
) -> Result<SwapExecutionReport> {
    fs::create_dir_all(demos_dir)?;

    // Step 1a: Check live recording state across all active Demos
    let (current_demos, live_folders) = inspect_active_demos_slots(demos_dir, db, pinned_in_demos)?;
    if !live_folders.is_empty() {
        return Err(VaultError::SwapDeferredBusy {
            reason: format!("active recording in progress: {:?}", live_folders),
        });
    }

    // Resolve requested records & enforce patch compatibility safety gate
    let current_baseline = db.get_current_patch_era()?.map(|e| e.signature());
    let mut requested_records = Vec::with_capacity(requested_match_ids.len());
    let mut requested_items = Vec::with_capacity(requested_match_ids.len());
    for mid in requested_match_ids {
        let rec = db
            .get_replay(mid)?
            .ok_or_else(|| VaultError::ReplayNotFound(mid.clone()))?;
        let compat = evaluate_patch_compatibility(&rec.patch_signature, current_baseline.as_ref());
        if compat == PatchCompatibility::MajorMismatch && !allow_major_mismatch {
            return Err(VaultError::PatchMismatchBlocked {
                match_id: rec.match_id,
            });
        }
        requested_items.push(RequestedRestoreItem {
            match_id: rec.match_id.clone(),
            folder_name: rec.folder_name.clone(),
        });
        requested_records.push(rec);
    }

    let plan = plan_slot_swap(&SwapPlanRequest {
        current_demos: current_demos.clone(),
        requested: requested_items,
        max_active_slots,
    })?;

    // Step 1b: Pre-Swap Handle Probe on every folder scheduled for eviction (Scenario 6)
    for evict_folder in &plan.to_evict_from_demos {
        let target = demos_dir.join(evict_folder);
        if !probe_dir_exclusive_handles(&target) {
            return Err(VaultError::SwapDeferredBusy {
                reason: format!("replay is currently open in client: {evict_folder}"),
            });
        }
    }

    // Step 2: Zero Data Loss Gate — back up ALL unbacked-up or modified active Demos first!
    let mut backed_up_count = 0usize;
    for folder_name in &plan.to_backup_first {
        let src = demos_dir.join(folder_name);
        if src.is_dir() {
            backup_match_directory(vault_paths, db, &src, None, None)?;
            backed_up_count += 1;
        }
    }

    // Step 3: Record pre-swap slot snapshot for 1-click Undo
    let snapshot_id = uuid::Uuid::new_v4().to_string();
    let current_folder_names: Vec<String> = current_demos
        .iter()
        .map(|d| d.folder_name.clone())
        .collect();
    db.record_slot_snapshot(&SlotSnapshot {
        id: snapshot_id.clone(),
        reason: format!("Swap {} matches", requested_records.len()),
        folder_names: current_folder_names,
        created_at: Utc::now(),
    })?;

    // Step 5: Evict selected folders from Demos ONLY AFTER verifying Vault backup integrity
    let mut evicted_count = 0usize;
    for evict_folder in &plan.to_evict_from_demos {
        let demos_target = demos_dir.join(evict_folder);
        if !demos_target.is_dir() {
            continue;
        }
        let vault_rec = db
            .get_replay_by_folder(evict_folder)?
            .ok_or_else(|| VaultError::ReplayNotFound(evict_folder.clone()))?;
        let vault_full = vault_paths.vault_root.join(&vault_rec.vault_rel_path);

        // Scenario 15: Verify vault copy integrity before deleting Demos link/copy
        if vault_rec.storage_state == StorageState::RawDirectory {
            let expected_files = db.list_replay_files(&vault_rec.match_id)?;
            let mismatched = verify_directory_hashes(&vault_full, &expected_files)?;
            if !mismatched.is_empty() {
                return Err(VaultError::IntegrityMismatch {
                    match_id: vault_rec.match_id,
                    mismatched,
                });
            }
            remove_demos_dir_preserving_vault_readonly(&demos_target, Some(&vault_full))?;
        } else {
            if !vault_full.is_file() {
                return Err(VaultError::ReplayNotFound(vault_rec.match_id));
            }
            remove_dir_all_with_retry(&demos_target)?;
        }
        evicted_count += 1;
    }

    // Step 6: Hybrid fast restore (NTFS hardlinks for immutable files + independent PUBG.replayinfo copy)
    let mut restored_count = 0usize;
    let mut hardlink_restores = 0usize;
    let mut copy_restores = 0usize;

    let restore_set: HashSet<&str> = plan
        .to_restore_into_demos
        .iter()
        .map(String::as_str)
        .collect();

    for rec in &requested_records {
        if !restore_set.contains(rec.folder_name.as_str()) {
            continue;
        }
        let used_hl =
            restore_single_match_to_demos(vault_paths, rec, demos_dir, keep_policy, None)?;
        restored_count += 1;
        if used_hl {
            hardlink_restores += 1;
        } else {
            copy_restores += 1;
        }
    }

    Ok(SwapExecutionReport {
        snapshot_id,
        plan,
        backed_up_count,
        evicted_count,
        restored_count,
        hardlink_restores,
        copy_restores,
    })
}

/// Restores a single match from Vault into `demos_dir`.
/// Returns `true` if NTFS hardlinks were used for immutable binary payloads.
pub fn restore_single_match_to_demos(
    vault_paths: &VaultPaths,
    record: &ReplayRecord,
    demos_dir: &Path,
    keep_policy: InGameKeepPolicy,
    experimental_patch_override: Option<&PatchSignature>,
) -> Result<bool> {
    let dest_final = demos_dir.join(&record.folder_name);
    if dest_final.exists() {
        return Ok(false);
    }

    let tmp_restore = demos_dir.join(format!(".restore_tmp_{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&tmp_restore)?;

    let vault_src = vault_paths.vault_root.join(&record.vault_rel_path);
    let mut used_hardlinks = false;

    let work = (|| -> Result<()> {
        match record.storage_state {
            StorageState::RawDirectory => {
                if !vault_src.is_dir() {
                    return Err(VaultError::ReplayNotFound(record.match_id.clone()));
                }
                let can_hardlink = same_ntfs_volume(&vault_src, demos_dir);
                for entry in WalkDir::new(&vault_src).into_iter().flatten() {
                    let rel = entry
                        .path()
                        .strip_prefix(&vault_src)
                        .unwrap_or(entry.path());
                    if rel.as_os_str().is_empty() {
                        continue;
                    }
                    let rel_norm = normalize_rel_path(rel);
                    if rel_norm == SIDECAR_FILENAME {
                        continue;
                    }
                    let dst = tmp_restore.join(rel);
                    if entry.file_type().is_dir() {
                        fs::create_dir_all(&dst)?;
                        continue;
                    }
                    if let Some(p) = dst.parent() {
                        fs::create_dir_all(p)?;
                    }
                    // PUBG.replayinfo is ALWAYS copied independently (never hardlinked!)
                    if rel_norm.eq_ignore_ascii_case("PUBG.replayinfo") {
                        copy_and_adjust_replayinfo(
                            entry.path(),
                            &dst,
                            keep_policy,
                            experimental_patch_override,
                        )?;
                    } else if can_hardlink && hard_link_with_retry(entry.path(), &dst).is_ok() {
                        used_hardlinks = true;
                    } else {
                        fs::copy(entry.path(), &dst)?;
                    }
                }
            }
            StorageState::CompressedArchive => {
                if !vault_src.is_file() {
                    return Err(VaultError::ReplayNotFound(record.match_id.clone()));
                }
                extract_archive_to_dir(&vault_src, &tmp_restore, true)?;
                let ri_path = tmp_restore.join("PUBG.replayinfo");
                if ri_path.is_file() {
                    copy_and_adjust_replayinfo(
                        &ri_path,
                        &ri_path,
                        keep_policy,
                        experimental_patch_override,
                    )?;
                }
            }
            _ => {
                return Err(VaultError::ReplayNotFound(format!(
                    "replay {} is in state {:?} and cannot be restored yet",
                    record.match_id, record.storage_state
                )));
            }
        }
        Ok(())
    })();

    if let Err(e) = work {
        let _ = remove_dir_all_with_retry(&tmp_restore);
        return Err(e);
    }

    rename_with_retry(&tmp_restore, &dest_final)?;
    Ok(used_hardlinks)
}

fn copy_and_adjust_replayinfo(
    src_ri: &Path,
    dst_ri: &Path,
    keep_policy: InGameKeepPolicy,
    experimental_patch_override: Option<&PatchSignature>,
) -> Result<()> {
    let mut doc = ReplayInfoDocument::from_file(src_ri)?;
    let mut modified = false;

    if keep_policy == InGameKeepPolicy::ClearOnRestore && doc.info.is_keep {
        doc.set_keep(false);
        modified = true;
    }
    if let Some(override_sig) = experimental_patch_override {
        doc.set_patch_signature(override_sig);
        modified = true;
    }

    if modified || src_ri == dst_ri {
        doc.write_to_file(dst_ri)?;
    } else {
        fs::copy(src_ri, dst_ri)?;
    }
    Ok(())
}

/// Experimental isolated copy restore for MajorMismatch old-patch replays (Section 5.2).
/// Never modifies the original Vault files; writes an isolated copy with patched version header into Demos.
pub fn restore_experimental_copy(
    vault_paths: &VaultPaths,
    db: &mut VaultDb,
    demos_dir: &Path,
    match_id: &str,
    target_baseline: &PatchSignature,
) -> Result<bool> {
    let rec = db
        .get_replay(match_id)?
        .ok_or_else(|| VaultError::ReplayNotFound(match_id.to_string()))?;
    restore_single_match_to_demos(
        vault_paths,
        &rec,
        demos_dir,
        InGameKeepPolicy::ClearOnRestore,
        Some(target_baseline),
    )
}

/// Safely removes specific folders from Demos while ensuring each is backed up in Vault first.
pub fn evict_folders_from_demos(
    vault_paths: &VaultPaths,
    db: &mut VaultDb,
    demos_dir: &Path,
    folder_names: &[String],
) -> Result<usize> {
    let mut evicted = 0usize;
    for folder in folder_names {
        let target = demos_dir.join(folder);
        if !target.is_dir() {
            continue;
        }
        let ri_path = target.join("PUBG.replayinfo");
        if let Ok(doc) = ReplayInfoDocument::from_file(&ri_path)
            && doc.info.is_live
        {
            return Err(VaultError::SwapDeferredBusy {
                reason: format!("cannot evict live recording {folder}"),
            });
        }
        if !probe_dir_exclusive_handles(&target) {
            return Err(VaultError::SwapDeferredBusy {
                reason: format!("replay is currently open: {folder}"),
            });
        }
        // Guarantee Vault backup exists before removing from Demos
        let vault_rec = match db.get_replay_by_folder(folder)? {
            Some(r) => r,
            None => backup_match_directory(vault_paths, db, &target, None, None)?.record,
        };
        let vault_full = vault_paths.vault_root.join(&vault_rec.vault_rel_path);
        if vault_rec.storage_state == StorageState::RawDirectory {
            remove_demos_dir_preserving_vault_readonly(&target, Some(&vault_full))?;
        } else {
            remove_dir_all_with_retry(&target)?;
        }
        evicted += 1;
    }
    Ok(evicted)
}

/// 1-click Undo of the latest slot swap using the last saved `slot_snapshots` record.
pub fn undo_last_swap(
    vault_paths: &VaultPaths,
    db: &mut VaultDb,
    demos_dir: &Path,
    keep_policy: InGameKeepPolicy,
) -> Result<SwapExecutionReport> {
    let snapshot = db
        .latest_slot_snapshot()?
        .ok_or(VaultError::NoSnapshotAvailable)?;

    let mut target_match_ids = Vec::new();
    for folder in &snapshot.folder_names {
        if let Some(rec) = db.get_replay_by_folder(folder)? {
            target_match_ids.push(rec.match_id);
        }
    }

    let cap = target_match_ids.len().clamp(1, 20);
    execute_slot_swap(
        vault_paths,
        db,
        demos_dir,
        &target_match_ids,
        cap,
        &HashSet::new(),
        keep_policy,
        true,
    )
}
