use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::Result;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AppMode {
    Portable,
    Installed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum InGameKeepPolicy {
    /// Clear `bShouldKeep` when restoring to Demos so PUBG's 20-locked-replay freeze never triggers.
    #[default]
    ClearOnRestore,
    /// Preserve the original `bShouldKeep` flag from the vault.
    PreserveOriginal,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    pub vault_root: PathBuf,
    pub demos_paths: Vec<PathBuf>,
    pub max_active_slots: usize,
    pub quota_max_bytes: Option<u64>,
    pub min_free_disk_bytes: u64,
    pub auto_compress_old_patches: bool,
    pub auto_evict_short_sessions: bool,
    pub short_session_threshold_ms: i64,
    pub map_name_overrides: HashMap<String, String>,
    pub start_minimized: bool,
    pub auto_start_on_login: bool,
    pub in_game_keep_policy: InGameKeepPolicy,
    pub zstd_compression_level: i32,
}

impl Default for AppConfig {
    fn default() -> Self {
        let local_root = default_installed_app_dir();
        let demos = default_pubg_demos_dir();
        Self {
            vault_root: local_root.join("Vault"),
            demos_paths: vec![demos],
            max_active_slots: replay_core::DEFAULT_MAX_ACTIVE_SLOTS,
            quota_max_bytes: None,
            min_free_disk_bytes: 5 * 1024 * 1024 * 1024, // 5 GiB
            auto_compress_old_patches: false,
            auto_evict_short_sessions: true,
            short_session_threshold_ms: 60_000,
            map_name_overrides: HashMap::new(),
            start_minimized: false,
            auto_start_on_login: false,
            in_game_keep_policy: InGameKeepPolicy::ClearOnRestore,
            zstd_compression_level: 6,
        }
    }
}

impl AppConfig {
    pub fn primary_demos_dir(&self) -> PathBuf {
        self.demos_paths
            .first()
            .cloned()
            .unwrap_or_else(default_pubg_demos_dir)
    }

    pub fn load_or_default(path: &Path, default_vault_root: PathBuf) -> Result<Self> {
        if path.is_file() {
            let content = std::fs::read_to_string(path)?;
            let mut cfg: AppConfig = toml::from_str(&content)?;
            if cfg.demos_paths.is_empty() {
                cfg.demos_paths.push(default_pubg_demos_dir());
            }
            if cfg.max_active_slots == 0 || cfg.max_active_slots > 20 {
                cfg.max_active_slots = replay_core::DEFAULT_MAX_ACTIVE_SLOTS;
            }
            return Ok(cfg);
        }
        let cfg = Self {
            vault_root: default_vault_root,
            ..Self::default()
        };
        Ok(cfg)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let content = toml::to_string_pretty(self)?;
        std::fs::write(path, content)?;
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct VaultPaths {
    pub mode: AppMode,
    pub config_path: PathBuf,
    pub vault_root: PathBuf,
    pub spool_dir: PathBuf,
}

impl VaultPaths {
    /// Detects Portable Mode (`portable.toml` beside executable) vs Installed Mode.
    pub fn detect() -> Result<(Self, AppConfig)> {
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf));
        Self::detect_from_exe_dir(exe_dir.as_deref())
    }

    pub fn detect_from_exe_dir(exe_dir: Option<&Path>) -> Result<(Self, AppConfig)> {
        if let Some(dir) = exe_dir {
            let portable_marker = dir.join("portable.toml");
            if portable_marker.is_file() {
                let vault_root = dir.join("Vault");
                let config_path = vault_root.join("config.toml");
                let spool_dir = vault_root.join("spool");
                let cfg = AppConfig::load_or_default(&config_path, vault_root.clone())?;
                let paths = Self {
                    mode: AppMode::Portable,
                    config_path,
                    vault_root: cfg.vault_root.clone(),
                    spool_dir,
                };
                return Ok((paths, cfg));
            }
        }

        let app_dir = default_installed_app_dir();
        let config_path = app_dir.join("config.toml");
        let default_vault = app_dir.join("Vault");
        let spool_dir = app_dir.join("Spool");
        let cfg = AppConfig::load_or_default(&config_path, default_vault)?;
        let paths = Self {
            mode: AppMode::Installed,
            config_path,
            vault_root: cfg.vault_root.clone(),
            spool_dir,
        };
        Ok((paths, cfg))
    }

    pub fn for_custom_roots(vault_root: PathBuf, spool_dir: PathBuf, mode: AppMode) -> Self {
        let config_path = vault_root.join("config.toml");
        Self {
            mode,
            config_path,
            vault_root,
            spool_dir,
        }
    }

    pub fn db_path(&self) -> PathBuf {
        self.vault_root.join("vault.db")
    }

    pub fn staging_dir(&self) -> PathBuf {
        self.vault_root.join(".staging")
    }

    pub fn active_patch_dir(&self) -> PathBuf {
        self.vault_root.join("active_patch")
    }

    pub fn archived_patches_dir(&self) -> PathBuf {
        self.vault_root.join("archived_patches")
    }

    pub fn ensure_layout(&self) -> Result<()> {
        std::fs::create_dir_all(&self.vault_root)?;
        std::fs::create_dir_all(self.staging_dir())?;
        std::fs::create_dir_all(self.active_patch_dir())?;
        std::fs::create_dir_all(self.archived_patches_dir())?;
        std::fs::create_dir_all(&self.spool_dir)?;
        Ok(())
    }
}

pub fn default_installed_app_dir() -> PathBuf {
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        PathBuf::from(local).join("PubgReplayBackup")
    } else {
        std::env::temp_dir().join("PubgReplayBackup")
    }
}

pub fn default_pubg_demos_dir() -> PathBuf {
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        PathBuf::from(local)
            .join("TslGame")
            .join("Saved")
            .join("Demos")
    } else {
        PathBuf::from("Demos")
    }
}

pub fn default_game_user_settings_ini() -> PathBuf {
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        PathBuf::from(local)
            .join("TslGame")
            .join("Saved")
            .join("Config")
            .join("WindowsNoEditor")
            .join("GameUserSettings.ini")
    } else {
        PathBuf::from("GameUserSettings.ini")
    }
}

/// Detects whether a directory resides under a OneDrive sync root (Scenario 19 warning).
pub fn is_onedrive_path(path: &Path) -> bool {
    let lower = path.to_string_lossy().to_ascii_lowercase();
    if lower.contains("\\onedrive") || lower.contains("/onedrive") {
        return true;
    }
    for env_key in ["OneDrive", "OneDriveConsumer", "OneDriveCommercial"] {
        if let Ok(root) = std::env::var(env_key) {
            let root_lower = root.to_ascii_lowercase();
            if !root_lower.is_empty() && lower.starts_with(&root_lower) {
                return true;
            }
        }
    }
    false
}

/// Returns true if paths `a` and `b` reside on the exact same filesystem volume (supporting NTFS junctions/symlinks).
pub fn same_ntfs_volume(a: &Path, b: &Path) -> bool {
    let Ok(ca) = std::fs::canonicalize(a) else {
        return false;
    };
    let Ok(cb) = std::fs::canonicalize(b) else {
        return false;
    };

    #[cfg(windows)]
    {
        match (windows_volume_serial(&ca), windows_volume_serial(&cb)) {
            (Some(sa), Some(sb)) => sa == sb,
            _ => {
                // Fallback to drive prefix comparison after canonicalization
                ca.components().next() == cb.components().next()
            }
        }
    }

    #[cfg(not(windows))]
    {
        ca.components().next() == cb.components().next()
    }
}

#[cfg(windows)]
fn windows_volume_serial(canonical_path: &Path) -> Option<u32> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{GetVolumeInformationW, GetVolumePathNameW};

    let wide_path: Vec<u16> = canonical_path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut vol_root = vec![0u16; 512];
    let ok = unsafe {
        GetVolumePathNameW(
            wide_path.as_ptr(),
            vol_root.as_mut_ptr(),
            vol_root.len() as u32,
        )
    };
    if ok == 0 {
        return None;
    }

    let mut serial: u32 = 0;
    let mut max_comp_len: u32 = 0;
    let mut fs_flags: u32 = 0;
    let info_ok = unsafe {
        GetVolumeInformationW(
            vol_root.as_ptr(),
            std::ptr::null_mut(),
            0,
            &mut serial,
            &mut max_comp_len,
            &mut fs_flags,
            std::ptr::null_mut(),
            0,
        )
    };
    if info_ok != 0 && serial != 0 {
        Some(serial)
    } else {
        None
    }
}

/// Returns available free bytes on the volume hosting `path`.
pub fn disk_free_bytes(path: &Path) -> Option<u64> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

        let target = if path.exists() {
            path
        } else {
            path.parent().unwrap_or(path)
        };
        let wide: Vec<u16> = target
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut free_avail: u64 = 0;
        let mut total: u64 = 0;
        let mut total_free: u64 = 0;
        let ok = unsafe {
            GetDiskFreeSpaceExW(wide.as_ptr(), &mut free_avail, &mut total, &mut total_free)
        };
        if ok != 0 { Some(free_avail) } else { None }
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        None
    }
}
