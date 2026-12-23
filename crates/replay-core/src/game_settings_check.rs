use std::fs::OpenOptions;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GameReplaySettingsStatus {
    pub ini_path: PathBuf,
    pub exists: bool,
    pub replay_enabled: Option<bool>,
    pub killcam_enabled: Option<bool>,
}

impl GameReplaySettingsStatus {
    pub fn is_replay_explicitly_disabled(&self) -> bool {
        self.replay_enabled == Some(false)
    }
}

/// Strictly read-only inspection of PUBG's `GameUserSettings.ini`.
/// Never opens the file with write access or modifies any client setting.
pub fn inspect_game_user_settings(ini_path: &Path) -> GameReplaySettingsStatus {
    let mut status = GameReplaySettingsStatus {
        ini_path: ini_path.to_path_buf(),
        exists: false,
        replay_enabled: None,
        killcam_enabled: None,
    };

    let Ok(mut file) = OpenOptions::new().read(true).write(false).open(ini_path) else {
        return status;
    };
    status.exists = true;

    let mut raw = Vec::new();
    if file.read_to_end(&mut raw).is_err() {
        return status;
    }

    let content = decode_ini_bytes(&raw);
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with(';') || trimmed.starts_with('[') {
            continue;
        }
        let Some((key, value)) = trimmed.split_once('=') else {
            continue;
        };
        let key_trim = key.trim();
        let val_trim = value.trim();

        if key_trim.eq_ignore_ascii_case("bUseClientReplay")
            || key_trim.eq_ignore_ascii_case("bReplayEnabled")
            || key_trim.eq_ignore_ascii_case("bIsReplayEnabled")
        {
            status.replay_enabled = parse_ini_bool(val_trim);
        } else if key_trim.eq_ignore_ascii_case("bUseKillCam")
            || key_trim.eq_ignore_ascii_case("bUseDeathCam")
        {
            status.killcam_enabled = parse_ini_bool(val_trim);
        }
    }

    status
}

fn decode_ini_bytes(raw: &[u8]) -> String {
    if raw.len() >= 2 && raw[0] == 0xFF && raw[1] == 0xFE {
        let units: Vec<u16> = raw[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&c| u16::from_le_bytes(c))
            .collect();
        String::from_utf16_lossy(&units)
    } else if raw.len() >= 3 && raw[0] == 0xEF && raw[1] == 0xBB && raw[2] == 0xBF {
        String::from_utf8_lossy(&raw[3..]).into_owned()
    } else {
        String::from_utf8_lossy(raw).into_owned()
    }
}

fn parse_ini_bool(v: &str) -> Option<bool> {
    if v.eq_ignore_ascii_case("true") || v == "1" {
        Some(true)
    } else if v.eq_ignore_ascii_case("false") || v == "0" {
        Some(false)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn detects_disabled_and_enabled_replay_settings() {
        let dir = tempdir().unwrap();
        let ini = dir.path().join("GameUserSettings.ini");
        std::fs::write(
            &ini,
            "[TslGameUserSettings]\r\nbUseClientReplay=False\r\nbUseKillCam=True\r\n",
        )
        .unwrap();

        let st = inspect_game_user_settings(&ini);
        assert!(st.exists);
        assert_eq!(st.replay_enabled, Some(false));
        assert_eq!(st.killcam_enabled, Some(true));
        assert!(st.is_replay_explicitly_disabled());
    }

    #[test]
    fn reads_real_local_game_user_settings_if_present() {
        let Ok(local_app_data) = std::env::var("LOCALAPPDATA") else {
            return;
        };
        let ini = PathBuf::from(local_app_data)
            .join("TslGame")
            .join("Saved")
            .join("Config")
            .join("WindowsNoEditor")
            .join("GameUserSettings.ini");
        if ini.is_file() {
            let st = inspect_game_user_settings(&ini);
            assert!(st.exists);
            assert!(st.replay_enabled.is_some());
        }
    }
}
