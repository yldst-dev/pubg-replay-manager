use std::collections::HashMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

pub const SHORT_SESSION_THRESHOLD_MS: i64 = 60_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StringEncoding {
    Utf8,
    Utf16Le,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PatchCompatibility {
    ExactMatch,
    MinorHotfixCompatible,
    MajorMismatch,
    UnknownBaseline,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StorageState {
    RawDirectory,
    CompressedArchive,
    SpoolPending,
    MissingOnDisk,
}

impl StorageState {
    pub fn as_db_str(self) -> &'static str {
        match self {
            Self::RawDirectory => "RawDirectory",
            Self::CompressedArchive => "CompressedArchive",
            Self::SpoolPending => "SpoolPending",
            Self::MissingOnDisk => "MissingOnDisk",
        }
    }

    pub fn from_db_str(s: &str) -> Self {
        match s {
            "RawDirectory" => Self::RawDirectory,
            "CompressedArchive" => Self::CompressedArchive,
            "SpoolPending" => Self::SpoolPending,
            "MissingOnDisk" => Self::MissingOnDisk,
            _ => Self::MissingOnDisk,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum IntegrityStatus {
    Verified,
    IncompleteCapture,
    RepairedCopy,
    HashMismatch,
}

impl IntegrityStatus {
    pub fn as_db_str(self) -> &'static str {
        match self {
            Self::Verified => "Verified",
            Self::IncompleteCapture => "IncompleteCapture",
            Self::RepairedCopy => "RepairedCopy",
            Self::HashMismatch => "HashMismatch",
        }
    }

    pub fn from_db_str(s: &str) -> Self {
        match s {
            "Verified" => Self::Verified,
            "IncompleteCapture" => Self::IncompleteCapture,
            "RepairedCopy" => Self::RepairedCopy,
            "HashMismatch" => Self::HashMismatch,
            _ => Self::IncompleteCapture,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SummaryParseStatus {
    Parsed,
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PatchSignature {
    pub network_version: u32,
    pub changelist: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub game_version: Option<String>,
}

impl PatchSignature {
    pub fn new(network_version: u32, changelist: u32) -> Self {
        Self {
            network_version,
            changelist,
            game_version: None,
        }
    }

    pub fn with_game_version(
        network_version: u32,
        changelist: u32,
        game_version: Option<String>,
    ) -> Self {
        Self {
            network_version,
            changelist,
            game_version: game_version.filter(|s| !s.trim().is_empty()),
        }
    }

    pub fn dir_key(&self) -> String {
        format!("net_{}_cl_{}", self.network_version, self.changelist)
    }

    pub fn display_label(&self) -> String {
        match &self.game_version {
            Some(gv) if self.changelist == 0 => {
                format!("Network {} / v{}", self.network_version, gv)
            }
            Some(gv) => format!(
                "Network {} / CL {} (v{})",
                self.network_version, self.changelist, gv
            ),
            None => format!("Network {} / CL {}", self.network_version, self.changelist),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SwapPlan {
    pub to_backup_first: Vec<String>,
    pub to_evict_from_demos: Vec<String>,
    pub to_restore_into_demos: Vec<String>,
    pub resulting_active_count: usize,
    pub free_recording_slots: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TeammateStats {
    pub unique_id: String,
    pub player_name: String,
    pub team_number: Option<i32>,
    pub ranking: Option<i32>,
    pub kills: i32,
    pub headshots: i32,
    pub knocks: i32,
    pub damage: f64,
    pub longest_kill_m: f64,
    pub moved_distance_m: f64,
    pub is_recorder: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CombatEventKind {
    Kill,
    Dbno,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CombatEvent {
    pub event_id: String,
    pub kind: CombatEventKind,
    pub time_ms: i64,
    pub instigator_name: String,
    pub instigator_net_id: String,
    pub victim_name: String,
    pub victim_net_id: String,
    pub weapon: String,
    pub damage_category: String,
    pub is_headshot: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReplaySummaryData {
    pub rank: Option<i32>,
    pub kills: Option<i32>,
    pub headshots: Option<i32>,
    pub knocks: Option<i32>,
    pub damage: Option<f64>,
    pub num_players: Option<i32>,
    pub num_teams: Option<i32>,
    pub weather_name: Option<String>,
    pub region_name: Option<String>,
    pub teammates: Vec<TeammateStats>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimelineBookmark {
    pub id: String,
    pub match_id: String,
    pub offset_ms: i64,
    pub label: String,
    pub tag: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlotPreset {
    pub id: String,
    pub name: String,
    pub description: String,
    pub match_ids: Vec<String>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlotSnapshot {
    pub id: String,
    pub reason: String,
    pub folder_names: Vec<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReplayRecord {
    pub match_id: String,
    pub folder_name: String,
    pub patch_era_id: i64,
    pub patch_signature: PatchSignature,
    pub platform_tag: String,
    pub record_user_id: String,
    pub record_user_nick: String,
    pub map_code: String,
    pub game_mode: String,
    pub recorded_at: DateTime<Utc>,
    pub duration_ms: i64,
    pub all_dead_or_win: bool,
    pub in_game_keep: bool,
    pub friendly_name: String,
    pub rank: Option<i32>,
    pub kills: Option<i32>,
    pub headshots: Option<i32>,
    pub damage: Option<f64>,
    pub teammates: Vec<TeammateStats>,
    pub combat_events: Vec<CombatEvent>,
    pub storage_state: StorageState,
    pub integrity_status: IntegrityStatus,
    pub vault_rel_path: String,
    pub total_bytes: u64,
    pub tree_blake3: String,
    pub is_pinned: bool,
    pub needs_video_capture: bool,
    pub user_title: String,
    pub user_note: String,
    pub tags: Vec<String>,
    pub backed_up_at: DateTime<Utc>,
    pub is_in_active_demos: bool,
}

impl ReplayRecord {
    pub fn display_title(&self) -> &str {
        if !self.user_title.trim().is_empty() {
            &self.user_title
        } else {
            &self.friendly_name
        }
    }

    pub fn is_protected(&self, is_current_patch: bool, has_bookmarks: bool) -> bool {
        is_current_patch || self.is_pinned || self.needs_video_capture || has_bookmarks
    }
}

pub fn is_short_session(duration_ms: i64) -> bool {
    duration_ms < SHORT_SESSION_THRESHOLD_MS
}

pub fn map_display_name(map_code: &str, custom_overrides: &HashMap<String, String>) -> String {
    if let Some(custom) = custom_overrides.get(map_code) {
        return custom.clone();
    }
    match map_code {
        "Baltic_Main" | "Erangel_Main" => "에란겔".to_string(),
        "Desert_Main" => "미라마".to_string(),
        "Savage_Main" => "사녹".to_string(),
        "DihorOtok_Main" => "비켄디".to_string(),
        "Tiger_Main" => "태이고".to_string(),
        "Kiki_Main" => "데스턴".to_string(),
        "Neon_Main" => "론도".to_string(),
        "Summerland_Main" => "카라킨".to_string(),
        "Chimera_Main" => "파라모".to_string(),
        "Heaven_Main" => "헤이븐".to_string(),
        "Range_Main" => "훈련장".to_string(),
        other => other.to_string(),
    }
}

pub fn mode_display_name(mode: &str) -> String {
    match mode.to_ascii_lowercase().as_str() {
        "solo" => "솔로 TPP".to_string(),
        "duo" => "듀오 TPP".to_string(),
        "squad" => "스쿼드 TPP".to_string(),
        "solo-fpp" => "솔로 FPP".to_string(),
        "duo-fpp" => "듀오 FPP".to_string(),
        "squad-fpp" => "스쿼드 FPP".to_string(),
        "tdm" => "팀 데스매치".to_string(),
        "ibr" => "인텐스 배틀로얄".to_string(),
        _ if mode.is_empty() => "알 수 없음".to_string(),
        _ => mode.to_string(),
    }
}

pub fn format_duration_mm_ss(duration_ms: i64) -> String {
    let total_secs = (duration_ms.max(0)) / 1000;
    let mins = total_secs / 60;
    let secs = total_secs % 60;
    format!("{mins:02}:{secs:02}")
}
