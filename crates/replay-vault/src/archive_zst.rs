use std::fs::{self, File};
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use replay_core::{ReplayInfoDocument, StorageState};
use tar::{Archive, Builder};

use crate::db::VaultDb;
use crate::error::{Result, VaultError};
use crate::fs_retry::{remove_dir_all_with_retry, rename_with_retry};
use crate::hash::normalize_rel_path;
use crate::paths::VaultPaths;
use crate::sidecar::{SIDECAR_FILENAME, VaultSidecar};

/// Validates an archive entry path to completely block Zip-Slip traversal (`..`, root, drive prefixes).
pub fn sanitize_archive_rel_path(raw: &Path) -> Result<PathBuf> {
    let mut clean = PathBuf::new();
    for comp in raw.components() {
        match comp {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(VaultError::UnsafeArchivePath(
                    raw.to_string_lossy().to_string(),
                ));
            }
        }
    }
    if clean.as_os_str().is_empty() {
        return Err(VaultError::UnsafeArchivePath(
            raw.to_string_lossy().to_string(),
        ));
    }
    Ok(clean)
}

/// Compresses a raw replay directory in `active_patch/` into `archived_patches/.../<folder>.tar.zst`,
/// including `vault_sidecar.json` inside the archive root for self-healing DB rebuilds.
pub fn compress_replay_to_archive(
    vault_paths: &VaultPaths,
    db: &VaultDb,
    match_id: &str,
    zstd_level: i32,
) -> Result<u64> {
    let record = db
        .get_replay(match_id)?
        .ok_or_else(|| VaultError::ReplayNotFound(match_id.to_string()))?;
    if record.storage_state == StorageState::CompressedArchive {
        return Ok(record.total_bytes);
    }

    // Ensure sidecar on disk is completely synchronized before packing
    db.sync_sidecar_on_disk(vault_paths, match_id)?;

    let src_dir = vault_paths.vault_root.join(&record.vault_rel_path);
    if !src_dir.is_dir() {
        return Err(VaultError::ReplayNotFound(format!(
            "raw directory missing on disk: {:?}",
            src_dir
        )));
    }

    let era_dir = vault_paths
        .archived_patches_dir()
        .join(record.patch_signature.dir_key());
    fs::create_dir_all(&era_dir)?;

    let archive_name = format!("{}.tar.zst", record.folder_name);
    let final_archive = era_dir.join(&archive_name);
    let tmp_archive = era_dir.join(format!("{archive_name}.tmp.{}", uuid::Uuid::new_v4()));

    pack_directory_to_tar_zst(&src_dir, &tmp_archive, zstd_level)?;

    // Verify readability of sidecar and replayinfo before removing raw copy
    let (sc, ri) = read_sidecar_and_replayinfo_from_archive(&tmp_archive)?;
    if sc.is_none() || ri.is_none() {
        let _ = fs::remove_file(&tmp_archive);
        return Err(VaultError::InvalidPackage(
            "compressed archive self-check failed".to_string(),
        ));
    }

    if final_archive.exists() {
        let _ = fs::remove_file(&final_archive);
    }
    rename_with_retry(&tmp_archive, &final_archive)?;
    let archive_size = fs::metadata(&final_archive)?.len();

    let rel_path = normalize_rel_path(
        final_archive
            .strip_prefix(&vault_paths.vault_root)
            .unwrap_or(&final_archive),
    );
    db.update_storage_state(
        match_id,
        StorageState::CompressedArchive,
        &rel_path,
        archive_size,
    )?;

    remove_dir_all_with_retry(&src_dir)?;
    Ok(archive_size)
}

pub fn pack_directory_to_tar_zst(
    src_dir: &Path,
    dest_archive: &Path,
    zstd_level: i32,
) -> Result<()> {
    let out_file = File::create(dest_archive)?;
    let encoder = zstd::stream::Encoder::new(out_file, zstd_level)?;
    let mut tar_builder = Builder::new(encoder);
    tar_builder.append_dir_all(".", src_dir)?;
    let encoder = tar_builder.into_inner()?;
    let out_file = encoder.finish()?;
    out_file.sync_all()?;
    Ok(())
}

/// Extracts a `.tar.zst` archive safely into `dest_dir` with Zip-Slip enforcement.
pub fn extract_archive_to_dir(
    archive_path: &Path,
    dest_dir: &Path,
    exclude_sidecar: bool,
) -> Result<()> {
    fs::create_dir_all(dest_dir)?;
    let file = File::open(archive_path)?;
    let decoder = zstd::stream::Decoder::new(file)?;
    let mut archive = Archive::new(decoder);

    for entry_res in archive.entries()? {
        let mut entry = entry_res?;
        if entry.header().entry_type().is_symlink() || entry.header().entry_type().is_hard_link() {
            return Err(VaultError::UnsafeArchivePath(
                "symlinks/hardlinks are prohibited in archives".to_string(),
            ));
        }
        let raw_path = entry.path()?.into_owned();
        if raw_path == Path::new(".") {
            continue;
        }
        let safe_rel = sanitize_archive_rel_path(&raw_path)?;
        if exclude_sidecar && safe_rel == Path::new(SIDECAR_FILENAME) {
            continue;
        }
        let target = dest_dir.join(&safe_rel);
        if entry.header().entry_type().is_dir() {
            fs::create_dir_all(&target)?;
        } else if entry.header().entry_type().is_file() {
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            entry.unpack(&target)?;
        }
    }
    Ok(())
}

/// Reads `vault_sidecar.json` and `PUBG.replayinfo` directly from a `.tar.zst` archive stream
/// without extracting the entire match payload to disk.
pub fn read_sidecar_and_replayinfo_from_archive(
    archive_path: &Path,
) -> Result<(Option<VaultSidecar>, Option<ReplayInfoDocument>)> {
    let file = File::open(archive_path)?;
    let decoder = zstd::stream::Decoder::new(file)?;
    let mut archive = Archive::new(decoder);

    let mut sidecar = None;
    let mut replayinfo = None;

    for entry_res in archive.entries()? {
        let mut entry = entry_res?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let raw_path = entry.path()?.into_owned();
        let Ok(safe_rel) = sanitize_archive_rel_path(&raw_path) else {
            continue;
        };
        let norm = normalize_rel_path(&safe_rel);
        if norm == SIDECAR_FILENAME {
            let mut buf = Vec::new();
            entry.read_to_end(&mut buf)?;
            sidecar = VaultSidecar::from_bytes(&buf).ok();
        } else if norm.eq_ignore_ascii_case("PUBG.replayinfo") {
            let mut buf = Vec::new();
            entry.read_to_end(&mut buf)?;
            replayinfo = ReplayInfoDocument::from_bytes(&buf).ok();
        }
        if sidecar.is_some() && replayinfo.is_some() {
            break;
        }
    }
    Ok((sidecar, replayinfo))
}

/// Updates `vault_sidecar.json` inside an existing `.tar.zst` archive atomically
/// when a user edits notes/tags/bookmarks on an already-compressed replay.
pub fn rewrite_archive_sidecar(archive_path: &Path, updated_sidecar: &VaultSidecar) -> Result<()> {
    let tmp_dir = tempfile::tempdir()?;
    extract_archive_to_dir(archive_path, tmp_dir.path(), false)?;
    updated_sidecar.write_synced(tmp_dir.path())?;

    let tmp_archive = archive_path.with_extension(format!("zst.tmp.{}", uuid::Uuid::new_v4()));
    pack_directory_to_tar_zst(tmp_dir.path(), &tmp_archive, 3)?;
    rename_with_retry(&tmp_archive, archive_path)?;
    Ok(())
}
