use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use chrono::Utc;
use replay_core::{
    IntegrityStatus, ReplayInfoDocument, ReplayRecord, StorageState, parse_folder_name,
    parse_match_summary_and_events,
};
use walkdir::WalkDir;

use crate::db::VaultDb;
use crate::error::{Result, VaultError};
use crate::fs_retry::{
    clear_readonly_recursive, remove_dir_all_with_retry, rename_with_retry, set_readonly,
};
use crate::hash::{FileHashEntry, compute_tree_blake3, copy_and_hash_file, normalize_rel_path};
use crate::paths::VaultPaths;
use crate::sidecar::{SIDECAR_FILENAME, SIDECAR_SCHEMA_VERSION, VaultSidecar};

#[derive(Debug, Clone)]
pub struct BackupOutcome {
    pub record: ReplayRecord,
    pub was_updated: bool,
    pub summary_parsed: bool,
}

/// Cleans up any unfinished `.staging/tx_*` directories left over from an unexpected crash or power loss.
pub fn cleanup_stale_staging(vault_paths: &VaultPaths) -> Result<usize> {
    let staging = vault_paths.staging_dir();
    if !staging.is_dir() {
        return Ok(0);
    }
    let mut removed = 0usize;
    for entry in fs::read_dir(&staging)?.flatten() {
        let p = entry.path();
        if p.is_dir() {
            remove_dir_all_with_retry(&p)?;
            removed += 1;
        } else if p.is_file() {
            let _ = fs::remove_file(&p);
            removed += 1;
        }
    }
    Ok(removed)
}

fn snapshot_file_sizes(dir: &Path) -> Result<BTreeMap<String, u64>> {
    let mut map = BTreeMap::new();
    for entry in WalkDir::new(dir).into_iter().flatten() {
        if !entry.file_type().is_file() {
            continue;
        }
        let rel = normalize_rel_path(entry.path().strip_prefix(dir).unwrap_or(entry.path()));
        if rel == SIDECAR_FILENAME {
            continue;
        }
        let len = entry.metadata().map(|m| m.len()).unwrap_or(0);
        map.insert(rel, len);
    }
    Ok(map)
}

/// Crash-safe atomic incremental backup of a single PUBG match folder into the Vault.
pub fn backup_match_directory(
    vault_paths: &VaultPaths,
    db: &mut VaultDb,
    source_match_dir: &Path,
    integrity_override: Option<IntegrityStatus>,
    steam_build_id: Option<&str>,
) -> Result<BackupOutcome> {
    vault_paths.ensure_layout()?;

    let folder_name = source_match_dir
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .ok_or_else(|| VaultError::ReplayNotFound(source_match_dir.display().to_string()))?;

    let pre_snapshot = snapshot_file_sizes(source_match_dir)?;
    if !pre_snapshot
        .keys()
        .any(|k| k.eq_ignore_ascii_case("PUBG.replayinfo"))
    {
        return Err(VaultError::ReplayNotFound(format!(
            "PUBG.replayinfo missing in {:?}",
            source_match_dir
        )));
    }

    let tx_dir = vault_paths
        .staging_dir()
        .join(format!("tx_{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&tx_dir)?;

    let copy_result = (|| -> Result<(Vec<FileHashEntry>, u64)> {
        let mut hashed_files = Vec::with_capacity(pre_snapshot.len());
        let mut total_bytes = 0u64;
        for rel in pre_snapshot.keys() {
            let src_file = source_match_dir.join(rel);
            let dst_file = tx_dir.join(rel);
            let (sz, hash) = copy_and_hash_file(&src_file, &dst_file)?;
            total_bytes += sz;
            hashed_files.push(FileHashEntry {
                rel_path: rel.clone(),
                size_bytes: sz,
                file_blake3: hash,
            });
        }
        Ok((hashed_files, total_bytes))
    })();

    let (hashed_files, total_bytes) = match copy_result {
        Ok(res) => res,
        Err(e) => {
            let _ = remove_dir_all_with_retry(&tx_dir);
            return Err(e);
        }
    };

    // Re-verify source did not mutate mid-copy
    let post_snapshot = snapshot_file_sizes(source_match_dir)?;
    if pre_snapshot != post_snapshot {
        let _ = remove_dir_all_with_retry(&tx_dir);
        return Err(VaultError::SourceMutatedDuringBackup(folder_name));
    }

    let staged_ri = tx_dir.join("PUBG.replayinfo");
    let doc = match ReplayInfoDocument::from_file(&staged_ri) {
        Ok(d) => d,
        Err(e) => {
            let _ = remove_dir_all_with_retry(&tx_dir);
            return Err(e.into());
        }
    };

    let summary_res = parse_match_summary_and_events(&tx_dir, &doc.info.record_user_nick_name);
    let summary_parsed = summary_res.status == replay_core::SummaryParseStatus::Parsed;
    let tokens = parse_folder_name(&folder_name);
    let sig = doc.info.patch_signature();
    let tree_blake3 = compute_tree_blake3(&hashed_files);

    // Preserve any existing user metadata/bookmarks if re-backing up an existing match
    let existing = db.get_replay_by_folder(&folder_name)?;
    let was_updated = existing.is_some();
    let existing_bookmarks = if let Some(ex) = &existing {
        db.list_bookmarks(&ex.match_id)?
    } else {
        Vec::new()
    };

    let integrity_status = integrity_override.unwrap_or({
        if doc.info.is_live || doc.info.is_incomplete {
            IntegrityStatus::IncompleteCapture
        } else {
            IntegrityStatus::Verified
        }
    });

    let match_id = existing
        .as_ref()
        .map(|e| e.match_id.clone())
        .unwrap_or_else(|| folder_name.clone());

    let era_dir = vault_paths.active_patch_dir().join(sig.dir_key());
    fs::create_dir_all(&era_dir)?;
    let final_dir = era_dir.join(&folder_name);
    let vault_rel_path = normalize_rel_path(
        final_dir
            .strip_prefix(&vault_paths.vault_root)
            .unwrap_or(&final_dir),
    );

    let now = Utc::now();
    let user_title = existing
        .as_ref()
        .map(|e| e.user_title.clone())
        .unwrap_or_default();
    let user_note = existing
        .as_ref()
        .map(|e| e.user_note.clone())
        .unwrap_or_default();
    let tags = existing
        .as_ref()
        .map(|e| e.tags.clone())
        .unwrap_or_default();
    let is_pinned = existing.as_ref().is_some_and(|e| e.is_pinned);
    let needs_video_capture = existing.as_ref().is_some_and(|e| e.needs_video_capture);

    let sidecar = VaultSidecar {
        schema_version: SIDECAR_SCHEMA_VERSION,
        match_id: match_id.clone(),
        folder_name: folder_name.clone(),
        patch_signature: sig.clone(),
        platform_tag: tokens.platform_tag.clone(),
        storage_state: StorageState::RawDirectory,
        integrity_status,
        total_bytes,
        tree_blake3: tree_blake3.clone(),
        files: hashed_files.clone(),
        is_pinned,
        needs_video_capture,
        user_title: user_title.clone(),
        user_note: user_note.clone(),
        tags: tags.clone(),
        bookmarks: existing_bookmarks,
        backed_up_at: now,
    };
    sidecar.write_synced(&tx_dir)?;

    // Protect immutable vault binary files as read-only before committing into final Vault location
    mark_immutable_vault_files_readonly(&tx_dir);

    // Atomic replacement into active_patch/<era>/<folder_name>
    let backup_old_dir: Option<PathBuf> = if final_dir.exists() {
        let old_tmp = vault_paths
            .staging_dir()
            .join(format!("old_{}", uuid::Uuid::new_v4()));
        clear_readonly_recursive(&final_dir);
        rename_with_retry(&final_dir, &old_tmp)?;
        Some(old_tmp)
    } else {
        None
    };

    if let Err(e) = rename_with_retry(&tx_dir, &final_dir) {
        // Roll back old directory if rename failed
        if let Some(old_tmp) = backup_old_dir {
            let _ = rename_with_retry(&old_tmp, &final_dir);
        }
        let _ = remove_dir_all_with_retry(&tx_dir);
        return Err(e);
    }

    if let Some(old_tmp) = backup_old_dir {
        let _ = remove_dir_all_with_retry(&old_tmp);
    }

    let patch_era_id = db.upsert_patch_era(&sig, doc.info.timestamp, steam_build_id)?;

    let record = ReplayRecord {
        match_id,
        folder_name,
        patch_era_id,
        patch_signature: sig,
        platform_tag: tokens.platform_tag,
        record_user_id: doc.info.record_user_id,
        record_user_nick: doc.info.record_user_nick_name,
        map_code: doc.info.map_name,
        game_mode: doc.info.mode,
        recorded_at: doc.info.timestamp,
        duration_ms: doc.info.length_in_ms,
        all_dead_or_win: doc.info.all_dead_or_win,
        in_game_keep: doc.info.is_keep,
        friendly_name: doc.info.friendly_name,
        rank: summary_res.summary.as_ref().and_then(|s| s.rank),
        kills: summary_res.summary.as_ref().and_then(|s| s.kills),
        headshots: summary_res.summary.as_ref().and_then(|s| s.headshots),
        damage: summary_res.summary.as_ref().and_then(|s| s.damage),
        teammates: summary_res
            .summary
            .as_ref()
            .map(|s| s.teammates.clone())
            .unwrap_or_default(),
        combat_events: summary_res.combat_events,
        storage_state: StorageState::RawDirectory,
        integrity_status,
        vault_rel_path,
        total_bytes,
        tree_blake3,
        is_pinned,
        needs_video_capture,
        user_title,
        user_note,
        tags,
        backed_up_at: now,
        is_in_active_demos: false,
    };

    db.upsert_replay_with_files(&record, &hashed_files)?;
    db.recompute_current_patch_era()?;

    Ok(BackupOutcome {
        record,
        was_updated,
        summary_parsed,
    })
}

pub fn mark_immutable_vault_files_readonly(match_dir: &Path) {
    for entry in WalkDir::new(match_dir).into_iter().flatten() {
        if !entry.file_type().is_file() {
            continue;
        }
        let rel = normalize_rel_path(entry.path().strip_prefix(match_dir).unwrap_or(entry.path()));
        if rel.eq_ignore_ascii_case("PUBG.replayinfo") || rel == SIDECAR_FILENAME {
            continue;
        }
        let _ = set_readonly(entry.path(), true);
    }
}

/// Scenario 4: Creates a repaired copy of a crashed/incomplete replay (`bIsLive: true` stuck)
/// without mutating the original archived capture.
pub fn create_repaired_copy(
    vault_paths: &VaultPaths,
    db: &mut VaultDb,
    source_match_id: &str,
) -> Result<ReplayRecord> {
    let source = db
        .get_replay(source_match_id)?
        .ok_or_else(|| VaultError::ReplayNotFound(source_match_id.to_string()))?;

    let tmp_dir = tempfile::tempdir()?;
    let repaired_folder_name = format!("{}_repaired", source.folder_name);
    let repaired_src = tmp_dir.path().join(&repaired_folder_name);
    fs::create_dir_all(&repaired_src)?;

    let vault_src = vault_paths.vault_root.join(&source.vault_rel_path);
    match source.storage_state {
        StorageState::RawDirectory => {
            for entry in WalkDir::new(&vault_src).into_iter().flatten() {
                if !entry.file_type().is_file() {
                    continue;
                }
                let rel = entry
                    .path()
                    .strip_prefix(&vault_src)
                    .unwrap_or(entry.path());
                if normalize_rel_path(rel) == SIDECAR_FILENAME {
                    continue;
                }
                let dst = repaired_src.join(rel);
                if let Some(p) = dst.parent() {
                    fs::create_dir_all(p)?;
                }
                fs::copy(entry.path(), &dst)?;
                let _ = set_readonly(&dst, false);
            }
        }
        StorageState::CompressedArchive => {
            crate::archive_zst::extract_archive_to_dir(&vault_src, &repaired_src, true)?;
        }
        _ => {
            return Err(VaultError::ReplayNotFound(format!(
                "source not locally available for repair: {}",
                source_match_id
            )));
        }
    }

    // Patch PUBG.replayinfo on the isolated copy only: bIsLive = false, bIncomplete = false
    let ri_path = repaired_src.join("PUBG.replayinfo");
    let mut doc = ReplayInfoDocument::from_file(&ri_path)?;
    doc.set_is_live(false);
    doc.set_incomplete(false);
    if !doc.info.friendly_name.ends_with(" [복구본]") {
        let new_name = format!("{} [복구본]", doc.info.friendly_name);
        doc.set_friendly_name(new_name);
    }
    doc.write_to_file(&ri_path)?;

    // Ensure PUBG.final sentinel exists on repaired copy
    let final_sentinel = repaired_src.join("PUBG.final");
    if !final_sentinel.exists() {
        let _ = fs::write(&final_sentinel, []);
    }

    let outcome = backup_match_directory(
        vault_paths,
        db,
        &repaired_src,
        Some(IntegrityStatus::RepairedCopy),
        None,
    )?;
    Ok(outcome.record)
}
