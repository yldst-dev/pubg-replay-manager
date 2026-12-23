use std::fs::{self, File};
use std::path::Path;

use chrono::{DateTime, Utc};
use replay_core::{PatchSignature, StorageState, TimelineBookmark};
use serde::{Deserialize, Serialize};
use tar::Builder;
use walkdir::WalkDir;

use crate::archive_zst::extract_archive_to_dir;
use crate::backup_tx::backup_match_directory;
use crate::db::VaultDb;
use crate::error::{Result, VaultError};
use crate::fs_retry::rename_with_retry;
use crate::hash::{FileHashEntry, normalize_rel_path, verify_directory_hashes};
use crate::paths::VaultPaths;
use crate::sidecar::SIDECAR_FILENAME;

pub const PACKAGE_MANIFEST_FILENAME: &str = "package_manifest.json";
pub const PACKAGE_FORMAT_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackageMatchEntry {
    pub match_id: String,
    pub folder_name: String,
    pub patch_signature: PatchSignature,
    pub user_title: String,
    pub user_note: String,
    pub tags: Vec<String>,
    pub files: Vec<FileHashEntry>,
    pub bookmarks: Vec<TimelineBookmark>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackageManifest {
    pub format_version: u32,
    pub app_version: String,
    pub created_at: DateTime<Utc>,
    pub matches: Vec<PackageMatchEntry>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PackageImportReport {
    pub imported_match_ids: Vec<String>,
    pub imported_bookmarks: usize,
}

/// Exports 1 or more Vault replays into a single verified `.pubgreplay` (`tar.zst`) package (Scenario 9).
pub fn export_pubgreplay_package(
    vault_paths: &VaultPaths,
    db: &VaultDb,
    match_ids: &[String],
    output_path: &Path,
) -> Result<PackageManifest> {
    if match_ids.is_empty() {
        return Err(VaultError::InvalidPackage(
            "at least one match_id is required to export".to_string(),
        ));
    }

    let stage_root = tempfile::tempdir()?;
    let mut entries = Vec::with_capacity(match_ids.len());

    for mid in match_ids {
        let rec = db
            .get_replay(mid)?
            .ok_or_else(|| VaultError::ReplayNotFound(mid.clone()))?;
        let files = db.list_replay_files(mid)?;
        let bookmarks = db.list_bookmarks(mid)?;
        let match_stage = stage_root.path().join(&rec.folder_name);
        fs::create_dir_all(&match_stage)?;

        let vault_src = vault_paths.vault_root.join(&rec.vault_rel_path);
        match rec.storage_state {
            StorageState::RawDirectory => {
                for e in WalkDir::new(&vault_src).into_iter().flatten() {
                    if !e.file_type().is_file() {
                        continue;
                    }
                    let rel = e.path().strip_prefix(&vault_src).unwrap_or(e.path());
                    if normalize_rel_path(rel) == SIDECAR_FILENAME {
                        continue;
                    }
                    let dst = match_stage.join(rel);
                    if let Some(p) = dst.parent() {
                        fs::create_dir_all(p)?;
                    }
                    fs::copy(e.path(), &dst)?;
                }
            }
            StorageState::CompressedArchive => {
                extract_archive_to_dir(&vault_src, &match_stage, true)?;
            }
            _ => {
                return Err(VaultError::ReplayNotFound(format!(
                    "replay {} is not available for export",
                    mid
                )));
            }
        }

        entries.push(PackageMatchEntry {
            match_id: rec.match_id,
            folder_name: rec.folder_name,
            patch_signature: rec.patch_signature,
            user_title: rec.user_title,
            user_note: rec.user_note,
            tags: rec.tags,
            files,
            bookmarks,
        });
    }

    let manifest = PackageManifest {
        format_version: PACKAGE_FORMAT_VERSION,
        app_version: env!("CARGO_PKG_VERSION").to_string(),
        created_at: Utc::now(),
        matches: entries,
    };

    let manifest_bytes = serde_json::to_vec_pretty(&manifest)?;
    fs::write(
        stage_root.path().join(PACKAGE_MANIFEST_FILENAME),
        manifest_bytes,
    )?;

    if let Some(parent) = output_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp_out = output_path.with_extension(format!("pubgreplay.tmp.{}", uuid::Uuid::new_v4()));
    {
        let out_file = File::create(&tmp_out)?;
        let encoder = zstd::stream::Encoder::new(out_file, 6)?;
        let mut tar = Builder::new(encoder);
        tar.append_dir_all(".", stage_root.path())?;
        let encoder = tar.into_inner()?;
        let out_file = encoder.finish()?;
        out_file.sync_all()?;
    }
    rename_with_retry(&tmp_out, output_path)?;

    Ok(manifest)
}

/// Imports a `.pubgreplay` package after validating Zip-Slip safety and every file's BLAKE3 hash.
pub fn import_pubgreplay_package(
    vault_paths: &VaultPaths,
    db: &mut VaultDb,
    package_path: &Path,
) -> Result<PackageImportReport> {
    let extract_dir = tempfile::tempdir()?;
    // Enforces Zip-Slip and symlink rejection during extraction
    extract_archive_to_dir(package_path, extract_dir.path(), false)?;

    let manifest_path = extract_dir.path().join(PACKAGE_MANIFEST_FILENAME);
    if !manifest_path.is_file() {
        return Err(VaultError::InvalidPackage(
            "package_manifest.json missing".to_string(),
        ));
    }
    let manifest: PackageManifest = serde_json::from_slice(&fs::read(&manifest_path)?)?;
    if manifest.format_version != PACKAGE_FORMAT_VERSION {
        return Err(VaultError::InvalidPackage(format!(
            "unsupported package format version {}",
            manifest.format_version
        )));
    }

    // Verify BLAKE3 hashes for EVERY match before registering anything in Vault
    for entry in &manifest.matches {
        // Ensure folder_name is a single safe path segment
        let safe_folder =
            crate::archive_zst::sanitize_archive_rel_path(Path::new(&entry.folder_name))?;
        if safe_folder.components().count() != 1 {
            return Err(VaultError::UnsafeArchivePath(entry.folder_name.clone()));
        }
        let match_dir = extract_dir.path().join(&safe_folder);
        if !match_dir.is_dir() {
            return Err(VaultError::InvalidPackage(format!(
                "missing match directory {}",
                entry.folder_name
            )));
        }
        let mismatched = verify_directory_hashes(&match_dir, &entry.files)?;
        if !mismatched.is_empty() {
            return Err(VaultError::IntegrityMismatch {
                match_id: entry.match_id.clone(),
                mismatched,
            });
        }
    }

    let mut report = PackageImportReport::default();
    for entry in &manifest.matches {
        let match_dir = extract_dir.path().join(&entry.folder_name);
        let outcome = backup_match_directory(vault_paths, db, &match_dir, None, None)?;
        let imported_id = outcome.record.match_id.clone();

        if !entry.user_title.is_empty() || !entry.user_note.is_empty() || !entry.tags.is_empty() {
            db.update_user_metadata(
                Some(vault_paths),
                &imported_id,
                &entry.user_title,
                &entry.user_note,
                &entry.tags,
                outcome.record.is_pinned,
                outcome.record.needs_video_capture,
            )?;
        }

        for bm in &entry.bookmarks {
            let mut bm_copy = bm.clone();
            bm_copy.match_id = imported_id.clone();
            db.add_bookmark(Some(vault_paths), &bm_copy)?;
            report.imported_bookmarks += 1;
        }
        report.imported_match_ids.push(imported_id);
    }

    Ok(report)
}
