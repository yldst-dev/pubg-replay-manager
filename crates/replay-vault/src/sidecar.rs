use std::fs::File;
use std::io::Write;
use std::path::Path;

use chrono::{DateTime, Utc};
use replay_core::{IntegrityStatus, PatchSignature, StorageState, TimelineBookmark};
use serde::{Deserialize, Serialize};

use crate::error::Result;
use crate::fs_retry::rename_with_retry;
use crate::hash::FileHashEntry;

pub const SIDECAR_FILENAME: &str = "vault_sidecar.json";
pub const SIDECAR_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VaultSidecar {
    pub schema_version: u32,
    pub match_id: String,
    pub folder_name: String,
    pub patch_signature: PatchSignature,
    pub platform_tag: String,
    pub storage_state: StorageState,
    pub integrity_status: IntegrityStatus,
    pub total_bytes: u64,
    pub tree_blake3: String,
    pub files: Vec<FileHashEntry>,
    pub is_pinned: bool,
    pub needs_video_capture: bool,
    pub user_title: String,
    pub user_note: String,
    pub tags: Vec<String>,
    pub bookmarks: Vec<TimelineBookmark>,
    pub backed_up_at: DateTime<Utc>,
}

impl VaultSidecar {
    pub fn write_synced(&self, match_dir: &Path) -> Result<()> {
        let target = match_dir.join(SIDECAR_FILENAME);
        let tmp = match_dir.join(format!("{SIDECAR_FILENAME}.tmp"));
        let bytes = serde_json::to_vec_pretty(self)?;
        {
            let mut f = File::create(&tmp)?;
            f.write_all(&bytes)?;
            f.sync_all()?;
        }
        rename_with_retry(&tmp, &target)?;
        Ok(())
    }

    pub fn read_from_dir(match_dir: &Path) -> Result<Self> {
        let path = match_dir.join(SIDECAR_FILENAME);
        let bytes = std::fs::read(&path)?;
        let sidecar: Self = serde_json::from_slice(&bytes)?;
        Ok(sidecar)
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        Ok(serde_json::from_slice(bytes)?)
    }
}
