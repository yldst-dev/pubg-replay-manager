pub mod error;
pub mod folder_token;
pub mod game_settings_check;
pub mod model;
pub mod patch_compat;
pub mod replay_info;
pub mod slot_planner;
pub mod summary_parser;

pub use error::{CoreError, Result};
pub use folder_token::{FolderTokens, parse_folder_name};
pub use game_settings_check::{GameReplaySettingsStatus, inspect_game_user_settings};
pub use model::{
    CombatEvent, CombatEventKind, IntegrityStatus, PatchCompatibility, PatchSignature,
    ReplayRecord, ReplaySummaryData, SlotPreset, SlotSnapshot, StorageState, StringEncoding,
    SummaryParseStatus, SwapPlan, TeammateStats, TimelineBookmark, is_short_session,
    map_display_name, mode_display_name,
};
pub use patch_compat::{determine_baseline, evaluate_patch_compatibility};
pub use replay_info::{ReplayInfo, ReplayInfoDocument, decode_fstring, encode_fstring};
pub use slot_planner::{
    ActiveDemoSlot, DEFAULT_MAX_ACTIVE_SLOTS, HARD_MAX_ACTIVE_SLOTS, RequestedRestoreItem,
    SwapPlanRequest, plan_slot_swap,
};
pub use summary_parser::{SummaryParseResult, parse_match_summary_and_events};
