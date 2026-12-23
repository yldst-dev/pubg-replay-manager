use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::Result;
use crate::fs_retry::retry_io;

const BUF_SIZE: usize = 128 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileHashEntry {
    pub rel_path: String,
    pub size_bytes: u64,
    pub file_blake3: String,
}

pub fn normalize_rel_path(rel: &Path) -> String {
    rel.to_string_lossy().replace('\\', "/")
}

pub fn hash_file_streaming(path: &Path) -> Result<(u64, String)> {
    retry_io(|| {
        let mut f = File::open(path)?;
        let mut hasher = blake3::Hasher::new();
        let mut buf = vec![0u8; BUF_SIZE];
        let mut total = 0u64;
        loop {
            let n = f.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
            total += n as u64;
        }
        Ok((total, hasher.finalize().to_hex().to_string()))
    })
    .map_err(Into::into)
}

/// Copies `src` to `dst` while computing its BLAKE3 hash in a single streaming pass.
pub fn copy_and_hash_file(src: &Path, dst: &Path) -> Result<(u64, String)> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    retry_io(|| {
        let mut reader = File::open(src)?;
        let mut writer = File::create(dst)?;
        let mut hasher = blake3::Hasher::new();
        let mut buf = vec![0u8; BUF_SIZE];
        let mut total = 0u64;
        loop {
            let n = reader.read(&mut buf)?;
            if n == 0 {
                break;
            }
            writer.write_all(&buf[..n])?;
            hasher.update(&buf[..n]);
            total += n as u64;
        }
        writer.flush()?;
        Ok((total, hasher.finalize().to_hex().to_string()))
    })
    .map_err(Into::into)
}

/// Computes a deterministic directory tree BLAKE3 hash over sorted `(rel_path, size_bytes, file_blake3)`.
pub fn compute_tree_blake3(entries: &[FileHashEntry]) -> String {
    let mut sorted = entries.to_vec();
    sorted.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    let mut hasher = blake3::Hasher::new();
    for e in &sorted {
        hasher.update(e.rel_path.as_bytes());
        hasher.update(&[0u8]);
        hasher.update(&e.size_bytes.to_le_bytes());
        hasher.update(e.file_blake3.as_bytes());
        hasher.update(&[0xFFu8]);
    }
    hasher.finalize().to_hex().to_string()
}

/// Verifies every file listed in `expected` under `dir`, returning a list of mismatched or missing paths.
pub fn verify_directory_hashes(dir: &Path, expected: &[FileHashEntry]) -> Result<Vec<String>> {
    let mut mismatched = Vec::new();
    for entry in expected {
        let file_path = dir.join(&entry.rel_path);
        if !file_path.is_file() {
            mismatched.push(entry.rel_path.clone());
            continue;
        }
        match hash_file_streaming(&file_path) {
            Ok((size, hash)) if size == entry.size_bytes && hash == entry.file_blake3 => {}
            _ => mismatched.push(entry.rel_path.clone()),
        }
    }
    Ok(mismatched)
}
