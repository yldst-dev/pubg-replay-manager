use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};

const PUBG_STEAM_APP_ID: &str = "578080";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SteamClientInfo {
    pub steam_root: PathBuf,
    pub pubg_library_root: PathBuf,
    pub build_id: Option<String>,
    pub tsl_exe_mtime_secs: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SteamUpdateStatus {
    Unknown,
    UpToDate {
        build_id: String,
    },
    NewClientUpdateDetected {
        previous_build_id: Option<String>,
        new_build_id: String,
    },
}

/// Read-only probe of Steam installation registry, `libraryfolders.vdf`, and `appmanifest_578080.acf`
/// for early detection of PUBG updates prior to playing the first post-patch match (Section 5.2).
pub fn probe_steam_pubg_build() -> Option<SteamClientInfo> {
    let steam_root = find_steam_install_root()?;
    let library_paths = parse_library_folders(&steam_root);
    for lib_root in library_paths {
        let acf_path = lib_root
            .join("steamapps")
            .join(format!("appmanifest_{PUBG_STEAM_APP_ID}.acf"));
        if !acf_path.is_file() {
            continue;
        }
        let content = fs::read_to_string(&acf_path).ok()?;
        let build_id = extract_vdf_value(&content, "buildid");
        let install_dir =
            extract_vdf_value(&content, "installdir").unwrap_or_else(|| "PUBG".to_string());
        let exe_path = lib_root
            .join("steamapps")
            .join("common")
            .join(install_dir)
            .join("TslGame")
            .join("Binaries")
            .join("Win64")
            .join("TslGame.exe");
        let tsl_exe_mtime_secs = fs::metadata(&exe_path)
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs());

        return Some(SteamClientInfo {
            steam_root,
            pubg_library_root: lib_root,
            build_id,
            tsl_exe_mtime_secs,
        });
    }
    None
}

pub fn evaluate_steam_update(
    known_era_build_id: Option<&str>,
    probed: Option<&SteamClientInfo>,
) -> SteamUpdateStatus {
    let Some(info) = probed else {
        return SteamUpdateStatus::Unknown;
    };
    let Some(current_build) = &info.build_id else {
        return SteamUpdateStatus::Unknown;
    };
    match known_era_build_id {
        Some(prev) if !prev.is_empty() && prev != current_build => {
            SteamUpdateStatus::NewClientUpdateDetected {
                previous_build_id: Some(prev.to_string()),
                new_build_id: current_build.clone(),
            }
        }
        _ => SteamUpdateStatus::UpToDate {
            build_id: current_build.clone(),
        },
    }
}

#[cfg(windows)]
fn find_steam_install_root() -> Option<PathBuf> {
    use winreg::RegKey;
    use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};

    if let Ok(key) =
        RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey("SOFTWARE\\WOW6432Node\\Valve\\Steam")
        && let Ok(path) = key.get_value::<String, _>("InstallPath")
    {
        let p = PathBuf::from(path);
        if p.is_dir() {
            return Some(p);
        }
    }
    if let Ok(key) = RegKey::predef(HKEY_CURRENT_USER).open_subkey("Software\\Valve\\Steam")
        && let Ok(path) = key.get_value::<String, _>("SteamPath")
    {
        let p = PathBuf::from(path.replace('/', "\\"));
        if p.is_dir() {
            return Some(p);
        }
    }
    None
}

#[cfg(not(windows))]
fn find_steam_install_root() -> Option<PathBuf> {
    None
}

pub fn parse_library_folders(steam_root: &Path) -> Vec<PathBuf> {
    let mut roots = vec![steam_root.to_path_buf()];
    let vdf = steam_root.join("steamapps").join("libraryfolders.vdf");
    let Ok(content) = fs::read_to_string(&vdf) else {
        return roots;
    };
    for line in content.lines() {
        let trimmed = line.trim();
        if let Some(val) = parse_vdf_kv_line(trimmed, "path") {
            let normalized = PathBuf::from(val.replace("\\\\", "\\"));
            if !roots.contains(&normalized) {
                roots.push(normalized);
            }
        }
    }
    roots
}

pub fn extract_vdf_value(content: &str, key: &str) -> Option<String> {
    for line in content.lines() {
        if let Some(val) = parse_vdf_kv_line(line.trim(), key) {
            return Some(val);
        }
    }
    None
}

fn parse_vdf_kv_line(line: &str, target_key: &str) -> Option<String> {
    let mut parts = Vec::new();
    let mut in_quotes = false;
    let mut current = String::new();
    for ch in line.chars() {
        if ch == '"' {
            if in_quotes {
                parts.push(std::mem::take(&mut current));
                in_quotes = false;
            } else {
                in_quotes = true;
            }
        } else if in_quotes {
            current.push(ch);
        }
    }
    if parts.len() >= 2 && parts[0].eq_ignore_ascii_case(target_key) {
        Some(parts[1].clone())
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_vdf_buildid_and_library_paths() {
        let acf = r#"
"AppState"
{
	"appid"		"578080"
	"installdir"		"PUBG"
	"buildid"		"27400265"
}
"#;
        assert_eq!(
            extract_vdf_value(acf, "buildid").as_deref(),
            Some("27400265")
        );
        assert_eq!(
            extract_vdf_value(acf, "installdir").as_deref(),
            Some("PUBG")
        );
    }
}
