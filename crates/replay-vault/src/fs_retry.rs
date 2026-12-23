use std::fs::{self, OpenOptions};
use std::io::ErrorKind;
use std::path::Path;
use std::thread;
use std::time::Duration;

use walkdir::WalkDir;

use crate::error::Result;

const BACKOFF_MS: [u64; 4] = [100, 300, 900, 2000];

fn is_transient_lock_error(err: &std::io::Error) -> bool {
    if matches!(
        err.kind(),
        ErrorKind::PermissionDenied | ErrorKind::WouldBlock | ErrorKind::Interrupted
    ) {
        return true;
    }
    #[cfg(windows)]
    {
        if let Some(code) = err.raw_os_error() {
            // ERROR_ACCESS_DENIED (5), ERROR_SHARING_VIOLATION (32), ERROR_LOCK_VIOLATION (33)
            return matches!(code, 5 | 32 | 33);
        }
    }
    false
}

/// Retries fallible filesystem operations up to 5 times with exponential backoff
/// (`100ms`, `300ms`, `900ms`, `2000ms`) to handle Windows Defender & OneDrive transient locks.
pub fn retry_io<T, F>(mut op: F) -> std::io::Result<T>
where
    F: FnMut() -> std::io::Result<T>,
{
    let mut attempt = 0usize;
    loop {
        match op() {
            Ok(v) => return Ok(v),
            Err(e) if attempt < BACKOFF_MS.len() && is_transient_lock_error(&e) => {
                thread::sleep(Duration::from_millis(BACKOFF_MS[attempt]));
                attempt += 1;
            }
            Err(e) => return Err(e),
        }
    }
}

pub fn rename_with_retry(from: &Path, to: &Path) -> Result<()> {
    retry_io(|| fs::rename(from, to))?;
    Ok(())
}

pub fn hard_link_with_retry(original: &Path, link: &Path) -> Result<()> {
    retry_io(|| fs::hard_link(original, link))?;
    Ok(())
}

pub fn set_readonly(path: &Path, readonly: bool) -> std::io::Result<()> {
    retry_io(|| {
        let mut perms = fs::metadata(path)?.permissions();
        perms.set_readonly(readonly);
        fs::set_permissions(path, perms)
    })
}

pub fn clear_readonly_recursive(dir: &Path) {
    for entry in WalkDir::new(dir).into_iter().flatten() {
        let _ = set_readonly(entry.path(), false);
    }
}

pub fn remove_dir_all_with_retry(dir: &Path) -> Result<()> {
    if !dir.exists() {
        return Ok(());
    }
    clear_readonly_recursive(dir);
    retry_io(|| fs::remove_dir_all(dir))?;
    Ok(())
}

/// Removes a directory in Demos safely while preserving the read-only attribute on
/// any corresponding hardlinked files that still live in the Vault.
pub fn remove_demos_dir_preserving_vault_readonly(
    demos_match_dir: &Path,
    vault_match_dir: Option<&Path>,
) -> Result<()> {
    if !demos_match_dir.exists() {
        return Ok(());
    }
    let mut rel_files = Vec::new();
    for entry in WalkDir::new(demos_match_dir).into_iter().flatten() {
        if entry.file_type().is_file() {
            if let Ok(rel) = entry.path().strip_prefix(demos_match_dir) {
                rel_files.push(rel.to_path_buf());
            }
            let _ = set_readonly(entry.path(), false);
        }
    }
    retry_io(|| fs::remove_dir_all(demos_match_dir))?;

    // Re-apply read-only on immutable vault originals if NTFS cleared the shared inode attribute.
    if let Some(vault_dir) = vault_match_dir
        && vault_dir.is_dir()
    {
        for rel in rel_files {
            let rel_str = rel.to_string_lossy();
            if rel_str.eq_ignore_ascii_case("PUBG.replayinfo")
                || rel_str.eq_ignore_ascii_case("vault_sidecar.json")
            {
                continue;
            }
            let vault_file = vault_dir.join(&rel);
            if vault_file.is_file() {
                let _ = set_readonly(&vault_file, true);
            }
        }
    }
    Ok(())
}

/// Pre-Swap Handle Probe (Scenario 6):
/// Tests whether any file inside `match_dir` is currently held open by another process
/// (such as `TslGame.exe` playing back a replay) by attempting an exclusive-share open
/// without modifying file contents or timestamps.
pub fn probe_dir_exclusive_handles(match_dir: &Path) -> bool {
    if !match_dir.is_dir() {
        return true;
    }
    for entry in WalkDir::new(match_dir).into_iter().flatten() {
        if !entry.file_type().is_file() {
            continue;
        }
        if !probe_file_exclusive_handle(entry.path()) {
            return false;
        }
    }
    true
}

#[cfg(windows)]
fn probe_file_exclusive_handle(path: &Path) -> bool {
    use std::os::windows::fs::OpenOptionsExt;

    // share_mode(0) requests exclusive sharing (no other open handle allowed) while opening read-only.
    OpenOptions::new()
        .read(true)
        .write(false)
        .share_mode(0)
        .open(path)
        .is_ok()
}

#[cfg(not(windows))]
fn probe_file_exclusive_handle(path: &Path) -> bool {
    OpenOptions::new().read(true).open(path).is_ok()
}
