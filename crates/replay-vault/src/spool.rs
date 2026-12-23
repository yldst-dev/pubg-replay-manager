use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use walkdir::WalkDir;

use crate::backup_tx::backup_match_directory;
use crate::db::VaultDb;
use crate::error::{Result, VaultError};
use crate::fs_retry::{remove_dir_all_with_retry, rename_with_retry};
use crate::hash::{copy_and_hash_file, normalize_rel_path};
use crate::paths::VaultPaths;
use crate::sidecar::SIDECAR_FILENAME;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SpoolDrainReport {
    pub drained_count: usize,
    pub failed: Vec<String>,
}

/// Checks whether the primary Vault root drive/directory is mounted and writable (Scenario 14).
pub fn is_vault_accessible(vault_root: &Path) -> bool {
    if !vault_root.exists() {
        if let Some(parent) = vault_root.parent() {
            if !parent.exists() {
                return false;
            }
        } else {
            return false;
        }
        if fs::create_dir_all(vault_root).is_err() {
            return false;
        }
    }
    let probe = vault_root.join(format!(".vault_probe_{}", uuid::Uuid::new_v4()));
    match fs::write(&probe, b"ok") {
        Ok(()) => {
            let _ = fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

/// Emergency local spool backup when an external Vault drive is disconnected (Scenario 14).
pub fn backup_to_spool(spool_dir: &Path, source_match_dir: &Path) -> Result<PathBuf> {
    fs::create_dir_all(spool_dir)?;
    let folder_name = source_match_dir
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .ok_or_else(|| VaultError::ReplayNotFound(source_match_dir.display().to_string()))?;

    let tmp_dir = spool_dir.join(format!(".spool_tx_{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&tmp_dir)?;

    let copy_res = (|| -> Result<()> {
        for entry in WalkDir::new(source_match_dir).into_iter().flatten() {
            if !entry.file_type().is_file() {
                continue;
            }
            let rel = entry
                .path()
                .strip_prefix(source_match_dir)
                .unwrap_or(entry.path());
            if normalize_rel_path(rel) == SIDECAR_FILENAME {
                continue;
            }
            let dst = tmp_dir.join(rel);
            copy_and_hash_file(entry.path(), &dst)?;
        }
        Ok(())
    })();

    if let Err(e) = copy_res {
        let _ = remove_dir_all_with_retry(&tmp_dir);
        return Err(e);
    }

    let final_dir = spool_dir.join(&folder_name);
    if final_dir.exists() {
        remove_dir_all_with_retry(&final_dir)?;
    }
    rename_with_retry(&tmp_dir, &final_dir)?;
    Ok(final_dir)
}

/// Counts match folders currently waiting in the local emergency spool.
pub fn pending_spool_count(spool_dir: &Path) -> usize {
    if !spool_dir.is_dir() {
        return 0;
    }
    fs::read_dir(spool_dir)
        .ok()
        .map(|rd| {
            rd.flatten()
                .filter(|e| e.path().is_dir() && !e.file_name().to_string_lossy().starts_with('.'))
                .count()
        })
        .unwrap_or(0)
}

/// Merges all locally spooled replays into the primary Vault once it becomes accessible again.
pub fn drain_spool_into_vault(
    spool_dir: &Path,
    vault_paths: &VaultPaths,
    db: &mut VaultDb,
) -> Result<SpoolDrainReport> {
    let mut report = SpoolDrainReport::default();
    if !spool_dir.is_dir() || !is_vault_accessible(&vault_paths.vault_root) {
        return Ok(report);
    }

    for entry in fs::read_dir(spool_dir)?.flatten() {
        let p = entry.path();
        if !p.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        match backup_match_directory(vault_paths, db, &p, None, None) {
            Ok(_) => {
                let _ = remove_dir_all_with_retry(&p);
                report.drained_count += 1;
            }
            Err(e) => {
                report.failed.push(format!("{name}: {e}"));
            }
        }
    }
    Ok(report)
}
