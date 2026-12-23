use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use chrono::Utc;
use flume::Sender;
use replay_core::{
    ActiveDemoSlot, DEFAULT_MAX_ACTIVE_SLOTS, HARD_MAX_ACTIVE_SLOTS, IntegrityStatus,
    PatchCompatibility, ReplayRecord, RequestedRestoreItem, SlotPreset, SwapPlan, SwapPlanRequest,
    TimelineBookmark, evaluate_patch_compatibility, is_short_session, map_display_name,
    parse_folder_name, plan_slot_swap,
};
use replay_daemon::{DaemonCommand, DaemonEvent, DaemonSnapshot, ToastLevel};
use replay_vault::{PatchEraRow, RecoveryGrade, RecoveryScanReport};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SidebarFilter {
    CurrentPatchCompatible,
    ActiveInGameSlots,
    NeedsVideoCapture,
    Favorites,
    DamagedAndRepaired,
    OldPatchArchive { era_id: Option<i64> },
    DeletedRecovery,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CenterQuickTab {
    All,
    InGame,
    Favorites,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InspectorTab {
    Properties,
    Timeline,
}

pub const TOAST_FADE_DURATION: Duration = Duration::from_millis(550);

#[derive(Debug, Clone)]
pub struct UiToast {
    pub id: String,
    pub level: ToastLevel,
    pub title: String,
    pub message: String,
    pub created_at: Instant,
    pub lifetime: Duration,
}

impl UiToast {
    pub fn is_expired(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.created_at) >= self.lifetime
    }

    pub fn is_fading(&self, now: Instant) -> bool {
        let elapsed = now.saturating_duration_since(self.created_at);
        let fade_start = self.lifetime.saturating_sub(TOAST_FADE_DURATION);
        elapsed >= fade_start && elapsed < self.lifetime
    }

    /// Smooth cubic ease-out alpha (`1.0` while visible, smoothly fading to `0.0` in the final 550ms).
    pub fn opacity(&self, now: Instant) -> f32 {
        let elapsed = now.saturating_duration_since(self.created_at);
        if elapsed >= self.lifetime {
            return 0.0;
        }
        let fade_start = self.lifetime.saturating_sub(TOAST_FADE_DURATION);
        if elapsed <= fade_start {
            return 1.0;
        }
        let fade_elapsed = (elapsed - fade_start).as_secs_f32();
        let t = (fade_elapsed / TOAST_FADE_DURATION.as_secs_f32()).clamp(0.0, 1.0);
        let inv = 1.0 - t;
        inv * inv
    }

    pub fn remaining_ratio(&self, now: Instant) -> f32 {
        let elapsed = now.saturating_duration_since(self.created_at).as_secs_f32();
        let total = self.lifetime.as_secs_f32().max(0.001);
        (1.0 - elapsed / total).clamp(0.0, 1.0)
    }
}

#[derive(Debug, Clone, Default)]
pub struct FilterCounts {
    pub current_compatible: usize,
    pub active_in_game: usize,
    pub needs_video: usize,
    pub favorites: usize,
    pub damaged_or_repaired: usize,
    pub old_archive: usize,
}

#[derive(Debug, Clone)]
pub struct OldEraSummary {
    pub era: PatchEraRow,
    pub match_count: usize,
}

#[derive(Debug, Clone)]
pub struct ContextMenuState {
    pub target_match_ids: Vec<String>,
    pub position: (f32, f32),
}

pub struct AppStore {
    pub snapshot: DaemonSnapshot,
    pub cmd_tx: Option<Sender<DaemonCommand>>,
    pub filter: SidebarFilter,
    pub center_quick_tab: CenterQuickTab,
    pub inspector_tab: InspectorTab,
    pub account_filter: Option<String>,
    pub account_menu_open: bool,
    pub filter_bar_open: bool,
    pub search_query: String,
    pub selected_match_ids: HashSet<String>,
    pub selection_anchor_match_id: Option<String>,
    pub focused_match_id: Option<String>,
    pub archive_menu_expanded: bool,
    pub preset_creator_open: bool,
    pub custom_tag_input_open: bool,
    pub playhead_ms: i64,
    pub swap_drawer_open: bool,
    pub swap_in_progress: bool,
    pub swap_requested_ids: Vec<String>,
    pub swap_preview: Option<SwapPlan>,
    pub swap_preview_error: Option<String>,
    pub swap_allow_full_20: bool,
    pub settings_modal_open: bool,
    pub context_menu: Option<ContextMenuState>,
    pub experimental_confirm_match_id: Option<String>,
    pub zero_kill_confirm_open: bool,
    pub zero_kill_deleting: bool,
    pub batch_delete_confirm_ids: Vec<String>,
    pub batch_deleting: bool,
    pub scan_in_progress: bool,
    pub preset_name_draft: String,
    pub bookmark_time_draft: String,
    pub bookmark_label_draft: String,
    pub inspector_title_draft: String,
    pub inspector_tags_draft: String,
    pub inspector_note_draft: String,
    pub toasts: Vec<UiToast>,
    pub recovery_scanning: bool,
    pub recovery_in_progress: bool,
    pub recovery_import_to_vault: bool,
    pub recovering_candidate_ids: HashSet<String>,
    pub recovery_report: Option<RecoveryScanReport>,
    pub selected_recovery_ids: HashSet<String>,
    pub selection_anchor_recovery_id: Option<String>,
    pub last_dispatched_commands: Vec<String>,
}

impl AppStore {
    pub fn new(initial: DaemonSnapshot, cmd_tx: Option<Sender<DaemonCommand>>) -> Self {
        let first_focus = initial.replays.first().map(|r| r.match_id.clone());
        let mut store = Self {
            snapshot: initial,
            cmd_tx,
            filter: SidebarFilter::CurrentPatchCompatible,
            center_quick_tab: CenterQuickTab::All,
            inspector_tab: InspectorTab::Properties,
            account_filter: None,
            account_menu_open: false,
            filter_bar_open: false,
            search_query: String::new(),
            selected_match_ids: HashSet::new(),
            selection_anchor_match_id: None,
            focused_match_id: None,
            archive_menu_expanded: false,
            preset_creator_open: false,
            custom_tag_input_open: false,
            playhead_ms: 0,
            swap_drawer_open: false,
            swap_in_progress: false,
            swap_requested_ids: Vec::new(),
            swap_preview: None,
            swap_preview_error: None,
            swap_allow_full_20: false,
            settings_modal_open: false,
            context_menu: None,
            experimental_confirm_match_id: None,
            zero_kill_confirm_open: false,
            zero_kill_deleting: false,
            batch_delete_confirm_ids: Vec::new(),
            batch_deleting: false,
            scan_in_progress: false,
            preset_name_draft: String::new(),
            bookmark_time_draft: "05:00".to_string(),
            bookmark_label_draft: String::new(),
            inspector_title_draft: String::new(),
            inspector_tags_draft: String::new(),
            inspector_note_draft: String::new(),
            toasts: Vec::new(),
            recovery_scanning: false,
            recovery_in_progress: false,
            recovery_import_to_vault: true,
            recovering_candidate_ids: HashSet::new(),
            recovery_report: None,
            selected_recovery_ids: HashSet::new(),
            selection_anchor_recovery_id: None,
            last_dispatched_commands: Vec::new(),
        };
        store.focus_match(first_focus);
        store
    }

    pub fn send_cmd(&mut self, cmd: DaemonCommand) {
        self.last_dispatched_commands.push(format!("{cmd:?}"));
        if let Some(tx) = &self.cmd_tx {
            let _ = tx.send(cmd);
        }
    }

    pub fn apply_daemon_event(&mut self, ev: DaemonEvent) {
        match ev {
            DaemonEvent::StateUpdated(snap) => {
                self.snapshot = *snap;
                self.scan_in_progress = false;
                self.zero_kill_deleting = false;
                self.batch_deleting = false;
                if let Some(fid) = &self.focused_match_id {
                    if !self.snapshot.replays.iter().any(|r| &r.match_id == fid) {
                        let next = self.snapshot.replays.first().map(|r| r.match_id.clone());
                        self.focus_match(next);
                    }
                } else if let Some(first) = self.snapshot.replays.first() {
                    self.focus_match(Some(first.match_id.clone()));
                }
                let existing: HashSet<&str> = self
                    .snapshot
                    .replays
                    .iter()
                    .map(|r| r.match_id.as_str())
                    .collect();
                self.selected_match_ids
                    .retain(|id| existing.contains(id.as_str()));
            }
            DaemonEvent::SwapPreviewReady(plan) => {
                self.swap_preview = Some(plan);
                self.swap_preview_error = None;
                self.swap_drawer_open = true;
            }
            DaemonEvent::RecoveryScanCompleted(report) => {
                self.recovery_scanning = false;
                self.selected_recovery_ids.clear();
                self.selection_anchor_recovery_id = None;
                self.recovery_report = Some(report);
            }
            DaemonEvent::RecoveryCompleted(_) => {
                self.recovery_in_progress = false;
                self.recovering_candidate_ids.clear();
                self.selected_recovery_ids.clear();
            }
            DaemonEvent::Toast {
                level,
                title,
                message,
            } => {
                self.push_toast(level, title, message);
            }
            DaemonEvent::BackupCompleted {
                folder_name,
                via_spool,
                ..
            } => {
                self.push_toast(
                    if via_spool {
                        ToastLevel::Warning
                    } else {
                        ToastLevel::Success
                    },
                    if via_spool {
                        "비상 스풀 백업 완료"
                    } else {
                        "신규 경기 자동 백업 완료"
                    },
                    folder_name,
                );
            }
            DaemonEvent::SwapCompleted(_) => {
                self.swap_in_progress = false;
                self.swap_drawer_open = false;
                self.selected_match_ids.clear();
            }
            DaemonEvent::SwapDeferred { .. } => {
                self.swap_in_progress = false;
                self.swap_drawer_open = false;
            }
            DaemonEvent::Error(msg) => {
                self.scan_in_progress = false;
                self.swap_in_progress = false;
                self.zero_kill_deleting = false;
                self.batch_deleting = false;
                self.recovery_scanning = false;
                self.recovery_in_progress = false;
                self.recovering_candidate_ids.clear();
                if self.swap_drawer_open {
                    self.swap_preview_error = Some(msg.clone());
                }
                self.push_toast(ToastLevel::Error, "작업 오류", msg);
            }
        }
    }

    pub fn push_toast(
        &mut self,
        level: ToastLevel,
        title: impl Into<String>,
        message: impl Into<String>,
    ) {
        let lifetime = match level {
            ToastLevel::Error | ToastLevel::Warning => Duration::from_millis(5500),
            ToastLevel::Success | ToastLevel::Info => Duration::from_millis(4000),
        };
        self.toasts.push(UiToast {
            id: uuid::Uuid::new_v4().to_string(),
            level,
            title: title.into(),
            message: message.into(),
            created_at: Instant::now(),
            lifetime,
        });
        if self.toasts.len() > 4 {
            self.toasts.remove(0);
        }
    }

    pub fn dismiss_toast(&mut self, id: &str) {
        self.toasts.retain(|t| t.id != id);
    }

    /// Removes expired toasts and returns `(needs_redraw, any_currently_fading)`.
    /// Returns `(false, false)` when no toasts exist so idle windows trigger zero repaints.
    pub fn tick_toasts(&mut self, now: Instant) -> (bool, bool) {
        if self.toasts.is_empty() {
            return (false, false);
        }
        let before = self.toasts.len();
        self.toasts.retain(|t| !t.is_expired(now));
        let pruned = self.toasts.len() != before;
        let any_fading = self.toasts.iter().any(|t| t.is_fading(now));
        (pruned || !self.toasts.is_empty(), any_fading)
    }

    pub fn current_baseline(&self) -> Option<replay_core::PatchSignature> {
        self.snapshot
            .current_patch_era
            .as_ref()
            .map(PatchEraRow::signature)
    }

    pub fn compatibility_of(&self, rec: &ReplayRecord) -> PatchCompatibility {
        let base = self.current_baseline();
        evaluate_patch_compatibility(&rec.patch_signature, base.as_ref())
    }

    pub fn filter_counts(&self) -> FilterCounts {
        let base = self.current_baseline();
        let mut c = FilterCounts::default();
        for r in &self.snapshot.replays {
            let compat = evaluate_patch_compatibility(&r.patch_signature, base.as_ref());
            if compat != PatchCompatibility::MajorMismatch {
                c.current_compatible += 1;
            } else {
                c.old_archive += 1;
            }
            if r.is_in_active_demos {
                c.active_in_game += 1;
            }
            if r.needs_video_capture {
                c.needs_video += 1;
            }
            if r.is_pinned {
                c.favorites += 1;
            }
            if matches!(
                r.integrity_status,
                IntegrityStatus::IncompleteCapture
                    | IntegrityStatus::RepairedCopy
                    | IntegrityStatus::HashMismatch
            ) {
                c.damaged_or_repaired += 1;
            }
        }
        c
    }

    pub fn old_patch_eras_with_stats(&self) -> Vec<OldEraSummary> {
        let base = self.current_baseline();
        let mut counts: HashMap<i64, usize> = HashMap::new();
        for r in &self.snapshot.replays {
            if evaluate_patch_compatibility(&r.patch_signature, base.as_ref())
                == PatchCompatibility::MajorMismatch
            {
                *counts.entry(r.patch_era_id).or_insert(0) += 1;
            }
        }
        self.snapshot
            .patch_eras
            .iter()
            .filter_map(|era| {
                let match_count = counts.get(&era.id).copied()?;
                Some(OldEraSummary {
                    era: era.clone(),
                    match_count,
                })
            })
            .collect()
    }

    pub fn distinct_accounts(&self) -> Vec<(String, String, String)> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for r in &self.snapshot.replays {
            let key = format!("{}:{}", r.record_user_id, r.platform_tag);
            if seen.insert(key) {
                out.push((
                    r.record_user_id.clone(),
                    r.record_user_nick.clone(),
                    r.platform_tag.clone(),
                ));
            }
        }
        out.sort_by(|a, b| a.1.cmp(&b.1));
        out
    }

    pub fn active_account_label(&self) -> String {
        if let Some(acc) = &self.account_filter
            && let Some((_, nick, plat)) = self
                .distinct_accounts()
                .into_iter()
                .find(|(uid, _, _)| uid == acc)
        {
            return format!("{nick} ({})", capitalize_platform(&plat));
        }
        let accounts = self.distinct_accounts();
        if accounts.len() == 1 {
            let (_, nick, plat) = &accounts[0];
            format!("{nick} ({})", capitalize_platform(plat))
        } else {
            "전체 계정".to_string()
        }
    }

    pub fn filtered_replays(&self) -> Vec<&ReplayRecord> {
        let base = self.current_baseline();
        let q = self.search_query.trim().to_ascii_lowercase();
        let overrides = &self.snapshot.config.map_name_overrides;

        self.snapshot
            .replays
            .iter()
            .filter(|r| {
                if let Some(acc) = &self.account_filter
                    && &r.record_user_id != acc
                {
                    return false;
                }

                let compat = evaluate_patch_compatibility(&r.patch_signature, base.as_ref());
                let passes_sidebar = match self.filter {
                    SidebarFilter::CurrentPatchCompatible => {
                        compat != PatchCompatibility::MajorMismatch
                    }
                    SidebarFilter::ActiveInGameSlots => r.is_in_active_demos,
                    SidebarFilter::NeedsVideoCapture => r.needs_video_capture,
                    SidebarFilter::Favorites => r.is_pinned,
                    SidebarFilter::DamagedAndRepaired => matches!(
                        r.integrity_status,
                        IntegrityStatus::IncompleteCapture
                            | IntegrityStatus::RepairedCopy
                            | IntegrityStatus::HashMismatch
                    ),
                    SidebarFilter::OldPatchArchive { era_id } => {
                        compat == PatchCompatibility::MajorMismatch
                            && era_id.is_none_or(|id| r.patch_era_id == id)
                    }
                    SidebarFilter::DeletedRecovery => false,
                };
                if !passes_sidebar {
                    return false;
                }

                let passes_quick = match self.center_quick_tab {
                    CenterQuickTab::All => true,
                    CenterQuickTab::InGame => r.is_in_active_demos,
                    CenterQuickTab::Favorites => r.is_pinned,
                };
                if !passes_quick {
                    return false;
                }

                if q.is_empty() {
                    return true;
                }
                let map_ko = map_display_name(&r.map_code, overrides).to_ascii_lowercase();
                r.match_id.to_ascii_lowercase().contains(&q)
                    || r.map_code.to_ascii_lowercase().contains(&q)
                    || map_ko.contains(&q)
                    || r.game_mode.to_ascii_lowercase().contains(&q)
                    || r.record_user_nick.to_ascii_lowercase().contains(&q)
                    || r.user_title.to_ascii_lowercase().contains(&q)
                    || r.user_note.to_ascii_lowercase().contains(&q)
                    || r.friendly_name.to_ascii_lowercase().contains(&q)
                    || r.tags.iter().any(|t| t.to_ascii_lowercase().contains(&q))
            })
            .collect()
    }

    pub fn focused_replay(&self) -> Option<&ReplayRecord> {
        let id = self.focused_match_id.as_deref()?;
        self.snapshot.replays.iter().find(|r| r.match_id == id)
    }

    pub fn focused_bookmarks(&self) -> Vec<TimelineBookmark> {
        let Some(id) = &self.focused_match_id else {
            return Vec::new();
        };
        self.snapshot
            .bookmarks_by_match
            .get(id)
            .cloned()
            .unwrap_or_default()
    }

    pub fn focus_match(&mut self, match_id: Option<String>) {
        self.focused_match_id = match_id;
        if let Some(rec) = self.focused_replay().cloned() {
            self.inspector_title_draft = rec.user_title;
            self.inspector_tags_draft = rec.tags.join(", ");
            self.inspector_note_draft = rec.user_note;
            self.playhead_ms = rec.combat_events.first().map(|e| e.time_ms).unwrap_or(0);
        } else {
            self.inspector_title_draft.clear();
            self.inspector_tags_draft.clear();
            self.inspector_note_draft.clear();
            self.playhead_ms = 0;
        }
    }

    pub fn set_sidebar_filter(&mut self, next: SidebarFilter) {
        self.filter = next;
        self.center_quick_tab = CenterQuickTab::All;
    }

    pub fn toggle_select(&mut self, match_id: &str) {
        if !self.selected_match_ids.remove(match_id) {
            self.selected_match_ids.insert(match_id.to_string());
        }
        self.selection_anchor_match_id = Some(match_id.to_string());
    }

    /// Row block click behavior for match table:
    /// - `Shift+Click`: selects contiguous range from anchor to clicked row (`Ctrl+Shift` extends).
    /// - `Ctrl+Click` or plain row-block click: toggles clicked row (`checked <-> unchecked`) and updates anchor.
    pub fn handle_match_row_click(&mut self, match_id: &str, shift: bool, ctrl: bool) {
        let visible: Vec<String> = self
            .filtered_replays()
            .into_iter()
            .map(|r| r.match_id.clone())
            .collect();

        if shift {
            let anchor = self
                .selection_anchor_match_id
                .as_deref()
                .or(self.focused_match_id.as_deref());
            if let (Some(anchor_id), Some(clicked_idx)) =
                (anchor, visible.iter().position(|id| id == match_id))
                && let Some(anchor_idx) = visible.iter().position(|id| id == anchor_id)
            {
                if !ctrl {
                    self.selected_match_ids.clear();
                }
                let (lo, hi) = if anchor_idx <= clicked_idx {
                    (anchor_idx, clicked_idx)
                } else {
                    (clicked_idx, anchor_idx)
                };
                for id in &visible[lo..=hi] {
                    self.selected_match_ids.insert(id.clone());
                }
                return;
            }
            self.selected_match_ids.insert(match_id.to_string());
            self.selection_anchor_match_id = Some(match_id.to_string());
        } else {
            if !self.selected_match_ids.remove(match_id) {
                self.selected_match_ids.insert(match_id.to_string());
            }
            self.selection_anchor_match_id = Some(match_id.to_string());
        }
    }

    pub fn selected_replays_ordered(&self) -> Vec<&ReplayRecord> {
        self.snapshot
            .replays
            .iter()
            .filter(|r| self.selected_match_ids.contains(&r.match_id))
            .collect()
    }

    pub fn handle_match_checkbox_click(&mut self, match_id: &str, shift: bool) {
        if shift {
            let visible: Vec<String> = self
                .filtered_replays()
                .into_iter()
                .map(|r| r.match_id.clone())
                .collect();
            let anchor = self
                .selection_anchor_match_id
                .as_deref()
                .or(self.focused_match_id.as_deref());
            if let (Some(anchor_id), Some(clicked_idx)) =
                (anchor, visible.iter().position(|id| id == match_id))
                && let Some(anchor_idx) = visible.iter().position(|id| id == anchor_id)
            {
                let (lo, hi) = if anchor_idx <= clicked_idx {
                    (anchor_idx, clicked_idx)
                } else {
                    (clicked_idx, anchor_idx)
                };
                for id in &visible[lo..=hi] {
                    self.selected_match_ids.insert(id.clone());
                }
                self.selection_anchor_match_id = Some(match_id.to_string());
                return;
            }
        }
        self.toggle_select(match_id);
    }

    pub fn toggle_select_all_filtered(&mut self) {
        let filtered_ids: Vec<String> = self
            .filtered_replays()
            .into_iter()
            .map(|r| r.match_id.clone())
            .collect();
        let all_selected = !filtered_ids.is_empty()
            && filtered_ids
                .iter()
                .all(|id| self.selected_match_ids.contains(id));
        if all_selected {
            for id in filtered_ids {
                self.selected_match_ids.remove(&id);
            }
        } else {
            for id in filtered_ids {
                self.selected_match_ids.insert(id);
            }
        }
    }

    pub fn open_swap_drawer_for(&mut self, match_ids: Vec<String>) {
        if match_ids.is_empty() {
            return;
        }
        self.swap_requested_ids = match_ids;
        self.swap_allow_full_20 = self.swap_requested_ids.len() == HARD_MAX_ACTIVE_SLOTS;
        self.recompute_local_swap_preview();
        self.swap_drawer_open = true;

        let cap = self.effective_swap_cap();
        self.send_cmd(DaemonCommand::PreviewSwap {
            match_ids: self.swap_requested_ids.clone(),
            max_active_slots: cap,
            pinned_in_demos: HashSet::new(),
        });
    }

    pub fn toggle_swap_full_20(&mut self) {
        self.swap_allow_full_20 = !self.swap_allow_full_20;
        self.recompute_local_swap_preview();
        let cap = self.effective_swap_cap();
        self.send_cmd(DaemonCommand::PreviewSwap {
            match_ids: self.swap_requested_ids.clone(),
            max_active_slots: cap,
            pinned_in_demos: HashSet::new(),
        });
    }

    pub fn effective_swap_cap(&self) -> usize {
        if self.swap_allow_full_20 {
            HARD_MAX_ACTIVE_SLOTS
        } else {
            self.snapshot
                .config
                .max_active_slots
                .clamp(1, DEFAULT_MAX_ACTIVE_SLOTS)
        }
    }

    pub fn recompute_local_swap_preview(&mut self) {
        let cap = self.effective_swap_cap();
        let current_demos: Vec<ActiveDemoSlot> = self
            .snapshot
            .replays
            .iter()
            .filter(|r| r.is_in_active_demos)
            .map(|r| {
                let tokens = parse_folder_name(&r.folder_name);
                ActiveDemoSlot {
                    folder_name: r.folder_name.clone(),
                    match_id: r.match_id.clone(),
                    recorded_at: r.recorded_at,
                    is_in_vault: true,
                    replayinfo_modified: false,
                    is_pinned_in_demos: false,
                    is_short_or_arcade: is_short_session(r.duration_ms)
                        || tokens.is_arcade_or_custom,
                }
            })
            .collect();

        let requested: Vec<RequestedRestoreItem> = self
            .swap_requested_ids
            .iter()
            .filter_map(|id| {
                let r = self.snapshot.replays.iter().find(|x| &x.match_id == id)?;
                Some(RequestedRestoreItem {
                    match_id: r.match_id.clone(),
                    folder_name: r.folder_name.clone(),
                })
            })
            .collect();

        match plan_slot_swap(&SwapPlanRequest {
            current_demos,
            requested,
            max_active_slots: cap,
        }) {
            Ok(plan) => {
                self.swap_preview = Some(plan);
                self.swap_preview_error = None;
            }
            Err(e) => {
                self.swap_preview = None;
                self.swap_preview_error = Some(e.to_string());
            }
        }
    }

    pub fn confirm_swap_execution(&mut self) {
        if self.swap_in_progress {
            return;
        }
        let cap = self.effective_swap_cap();
        let ids = self.swap_requested_ids.clone();
        self.swap_in_progress = true;
        self.send_cmd(DaemonCommand::ExecuteSwap {
            match_ids: ids,
            max_active_slots: cap,
            pinned_in_demos: HashSet::new(),
            allow_major_mismatch: false,
        });
    }

    pub fn trigger_scan_now(&mut self) {
        if self.scan_in_progress {
            return;
        }
        self.scan_in_progress = true;
        self.send_cmd(DaemonCommand::ScanNow);
    }

    pub fn busy_status_label(&self) -> Option<String> {
        if self.recovery_in_progress {
            let n = self.recovering_candidate_ids.len();
            return Some(if self.recovery_import_to_vault {
                format!("보관소 복구 중 ({n}건)")
            } else {
                format!("폴더 추출 중 ({n}건)")
            });
        }
        if self.recovery_scanning {
            return Some("삭제 경기 스캔 중".to_string());
        }
        if self.swap_in_progress {
            return Some("슬롯 교체 중".to_string());
        }
        if self.zero_kill_deleting {
            return Some("0킬 경기 삭제 중".to_string());
        }
        if self.batch_deleting {
            return Some("리플레이 삭제 중".to_string());
        }
        if self.scan_in_progress {
            return Some("스캔 중".to_string());
        }
        None
    }

    pub fn toggle_pin_focused(&mut self) {
        let Some(rec) = self.focused_replay().cloned() else {
            return;
        };
        let new_pinned = !rec.is_pinned;
        if let Some(r) = self
            .snapshot
            .replays
            .iter_mut()
            .find(|x| x.match_id == rec.match_id)
        {
            r.is_pinned = new_pinned;
        }
        self.send_cmd(DaemonCommand::UpdateMetadata {
            match_id: rec.match_id,
            user_title: self.inspector_title_draft.clone(),
            user_note: self.inspector_note_draft.clone(),
            tags: parse_tags_csv(&self.inspector_tags_draft),
            is_pinned: new_pinned,
            needs_video_capture: rec.needs_video_capture,
        });
    }

    pub fn toggle_video_capture_focused(&mut self) {
        let Some(rec) = self.focused_replay().cloned() else {
            return;
        };
        let new_flag = !rec.needs_video_capture;
        if let Some(r) = self
            .snapshot
            .replays
            .iter_mut()
            .find(|x| x.match_id == rec.match_id)
        {
            r.needs_video_capture = new_flag;
        }
        self.snapshot.needs_video_capture_count = self
            .snapshot
            .replays
            .iter()
            .filter(|r| r.needs_video_capture)
            .count();
        self.send_cmd(DaemonCommand::UpdateMetadata {
            match_id: rec.match_id,
            user_title: self.inspector_title_draft.clone(),
            user_note: self.inspector_note_draft.clone(),
            tags: parse_tags_csv(&self.inspector_tags_draft),
            is_pinned: rec.is_pinned,
            needs_video_capture: new_flag,
        });
    }

    pub fn toggle_quick_tag_focused(&mut self, tag: &str) {
        let mut tags = parse_tags_csv(&self.inspector_tags_draft);
        if let Some(pos) = tags.iter().position(|t| t == tag) {
            tags.remove(pos);
        } else {
            tags.push(tag.to_string());
        }
        self.inspector_tags_draft = tags.join(", ");
        self.save_focused_metadata_silent();
    }

    pub fn save_focused_metadata_silent(&mut self) {
        let Some(rec) = self.focused_replay().cloned() else {
            return;
        };
        let tags = parse_tags_csv(&self.inspector_tags_draft);
        if let Some(r) = self
            .snapshot
            .replays
            .iter_mut()
            .find(|x| x.match_id == rec.match_id)
        {
            r.user_title = self.inspector_title_draft.clone();
            r.user_note = self.inspector_note_draft.clone();
            r.tags = tags.clone();
        }
        self.send_cmd(DaemonCommand::UpdateMetadata {
            match_id: rec.match_id,
            user_title: self.inspector_title_draft.clone(),
            user_note: self.inspector_note_draft.clone(),
            tags,
            is_pinned: rec.is_pinned,
            needs_video_capture: rec.needs_video_capture,
        });
    }

    pub fn add_bookmark_to_focused(&mut self) {
        let Some(match_id) = self.focused_match_id.clone() else {
            return;
        };
        let Some(offset_ms) = parse_mm_ss_to_ms(&self.bookmark_time_draft) else {
            self.push_toast(
                ToastLevel::Warning,
                "시간 형식 오류",
                "북마크 시점은 MM:SS 형식(예: 12:30)으로 입력해 주세요.",
            );
            return;
        };
        let label = if self.bookmark_label_draft.trim().is_empty() {
            format!("북마크 {}", self.bookmark_time_draft.trim())
        } else {
            self.bookmark_label_draft.trim().to_string()
        };
        self.playhead_ms = offset_ms;
        self.send_cmd(DaemonCommand::AddBookmark {
            match_id,
            offset_ms,
            label,
            tag: "bookmark".to_string(),
        });
        self.bookmark_label_draft.clear();
    }

    pub fn save_preset_from_selection(&mut self) {
        let ids: Vec<String> = if !self.selected_match_ids.is_empty() {
            self.selected_match_ids.iter().cloned().collect()
        } else if let Some(f) = &self.focused_match_id {
            vec![f.clone()]
        } else {
            return;
        };
        let name = if self.preset_name_draft.trim().is_empty() {
            format!("프리셋 {}", self.snapshot.presets.len() + 1)
        } else {
            self.preset_name_draft.trim().to_string()
        };
        let preset = SlotPreset {
            id: uuid::Uuid::new_v4().to_string(),
            name,
            description: format!("{}경기 슬롯 묶음", ids.len()),
            match_ids: ids,
            updated_at: Utc::now(),
        };
        self.preset_name_draft.clear();
        self.preset_creator_open = false;
        self.send_cmd(DaemonCommand::SavePreset(preset));
    }

    pub fn export_matches_default_location(&mut self, match_ids: Vec<String>) {
        if match_ids.is_empty() {
            return;
        }
        let stamp = Utc::now().format("%Y%m%d_%H%M%S");
        let file_name = format!("pubg_replay_{stamp}.pubgreplay");
        let out_dir = self.snapshot.config.vault_root.join("exports");
        let output_path = out_dir.join(file_name);
        self.send_cmd(DaemonCommand::ExportPackage {
            match_ids,
            output_path,
        });
    }

    pub fn handle_dropped_paths(&mut self, paths: &[PathBuf]) {
        for path in paths {
            if path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("pubgreplay"))
            {
                self.send_cmd(DaemonCommand::ImportPackage {
                    package_path: path.clone(),
                });
            }
        }
    }

    pub fn deletable_zero_kill_replays(&self) -> Vec<&ReplayRecord> {
        self.snapshot
            .replays
            .iter()
            .filter(|r| {
                if let Some(acc) = &self.account_filter
                    && &r.record_user_id != acc
                {
                    return false;
                }
                r.kills == Some(0) && !r.is_pinned && !r.needs_video_capture
            })
            .collect()
    }

    pub fn protected_zero_kill_count(&self) -> usize {
        self.snapshot
            .replays
            .iter()
            .filter(|r| {
                if let Some(acc) = &self.account_filter
                    && &r.record_user_id != acc
                {
                    return false;
                }
                r.kills == Some(0) && (r.is_pinned || r.needs_video_capture)
            })
            .count()
    }

    pub fn confirm_delete_zero_kill_replays(&mut self) {
        let match_ids: Vec<String> = self
            .deletable_zero_kill_replays()
            .into_iter()
            .map(|r| r.match_id.clone())
            .collect();
        self.zero_kill_confirm_open = false;
        if match_ids.is_empty() || self.zero_kill_deleting {
            return;
        }
        self.zero_kill_deleting = true;
        for id in &match_ids {
            self.selected_match_ids.remove(id);
        }
        self.send_cmd(DaemonCommand::DeleteZeroKillReplays { match_ids });
    }

    /// Opens the floating right-click context menu for a row.
    /// If the right-clicked row is already part of a multi-selection, preserves all selected rows as targets.
    pub fn open_match_context_menu(&mut self, clicked_match_id: &str, x: f32, y: f32) {
        self.account_menu_open = false;
        let target_match_ids: Vec<String> = if self.selected_match_ids.contains(clicked_match_id)
            && self.selected_match_ids.len() > 1
        {
            self.filtered_replays()
                .into_iter()
                .filter(|r| self.selected_match_ids.contains(&r.match_id))
                .map(|r| r.match_id.clone())
                .collect()
        } else {
            self.selected_match_ids.clear();
            self.selection_anchor_match_id = Some(clicked_match_id.to_string());
            vec![clicked_match_id.to_string()]
        };

        self.context_menu = Some(ContextMenuState {
            target_match_ids,
            position: (x, y),
        });
    }

    pub fn batch_set_pin(&mut self, match_ids: &[String], pinned: bool) {
        for id in match_ids {
            let Some(rec) = self.snapshot.replays.iter_mut().find(|r| &r.match_id == id) else {
                continue;
            };
            if rec.is_pinned == pinned {
                continue;
            }
            rec.is_pinned = pinned;
            let cmd = DaemonCommand::UpdateMetadata {
                match_id: rec.match_id.clone(),
                user_title: rec.user_title.clone(),
                user_note: rec.user_note.clone(),
                tags: rec.tags.clone(),
                is_pinned: pinned,
                needs_video_capture: rec.needs_video_capture,
            };
            self.send_cmd(cmd);
        }
    }

    pub fn batch_set_video_capture(&mut self, match_ids: &[String], flag: bool) {
        for id in match_ids {
            let Some(rec) = self.snapshot.replays.iter_mut().find(|r| &r.match_id == id) else {
                continue;
            };
            if rec.needs_video_capture == flag {
                continue;
            }
            rec.needs_video_capture = flag;
            let cmd = DaemonCommand::UpdateMetadata {
                match_id: rec.match_id.clone(),
                user_title: rec.user_title.clone(),
                user_note: rec.user_note.clone(),
                tags: rec.tags.clone(),
                is_pinned: rec.is_pinned,
                needs_video_capture: flag,
            };
            self.send_cmd(cmd);
        }
        self.snapshot.needs_video_capture_count = self
            .snapshot
            .replays
            .iter()
            .filter(|r| r.needs_video_capture)
            .count();
    }

    pub fn batch_toggle_tag(&mut self, match_ids: &[String], tag: &str) {
        let all_have = !match_ids.is_empty()
            && match_ids.iter().all(|id| {
                self.snapshot
                    .replays
                    .iter()
                    .find(|r| &r.match_id == id)
                    .is_some_and(|r| r.tags.iter().any(|t| t == tag))
            });
        for id in match_ids {
            let Some(rec) = self.snapshot.replays.iter_mut().find(|r| &r.match_id == id) else {
                continue;
            };
            if all_have {
                rec.tags.retain(|t| t != tag);
            } else if !rec.tags.iter().any(|t| t == tag) {
                rec.tags.push(tag.to_string());
            } else {
                continue;
            }
            let cmd = DaemonCommand::UpdateMetadata {
                match_id: rec.match_id.clone(),
                user_title: rec.user_title.clone(),
                user_note: rec.user_note.clone(),
                tags: rec.tags.clone(),
                is_pinned: rec.is_pinned,
                needs_video_capture: rec.needs_video_capture,
            };
            self.send_cmd(cmd);
        }
    }

    /// Requests deletion for 1+ matches: executes immediately for a single match,
    /// or opens a confirmation modal for multi-match batches.
    pub fn request_delete_matches(&mut self, match_ids: Vec<String>) {
        if match_ids.is_empty() || self.batch_deleting {
            return;
        }
        self.context_menu = None;
        if match_ids.len() == 1 {
            self.execute_batch_delete(match_ids);
        } else {
            self.batch_delete_confirm_ids = match_ids;
        }
    }

    pub fn confirm_batch_delete(&mut self) {
        let ids = std::mem::take(&mut self.batch_delete_confirm_ids);
        if ids.is_empty() || self.batch_deleting {
            return;
        }
        self.execute_batch_delete(ids);
    }

    fn execute_batch_delete(&mut self, match_ids: Vec<String>) {
        self.batch_deleting = true;
        for id in &match_ids {
            self.selected_match_ids.remove(id);
        }
        self.send_cmd(DaemonCommand::DeleteReplaysBatch {
            match_ids,
            also_delete_from_demos: true,
        });
    }

    pub fn trigger_recovery_scan(&mut self) {
        self.recovery_scanning = true;
        self.send_cmd(DaemonCommand::ScanDeletedReplays);
    }

    pub fn toggle_recovery_select(&mut self, candidate_id: &str) {
        if !self.selected_recovery_ids.remove(candidate_id) {
            self.selected_recovery_ids.insert(candidate_id.to_string());
        }
        self.selection_anchor_recovery_id = Some(candidate_id.to_string());
    }

    /// Standard desktop multi-selection on Deleted Recovery table rows (`Shift` range, `Ctrl` toggle).
    pub fn handle_recovery_row_click(&mut self, candidate_id: &str, shift: bool, ctrl: bool) {
        let visible: Vec<String> = self
            .recovery_report
            .as_ref()
            .map(|r| {
                r.candidates
                    .iter()
                    .map(|c| c.candidate_id.clone())
                    .collect()
            })
            .unwrap_or_default();

        if shift {
            if let (Some(anchor_id), Some(clicked_idx)) = (
                self.selection_anchor_recovery_id.as_deref(),
                visible.iter().position(|id| id == candidate_id),
            ) && let Some(anchor_idx) = visible.iter().position(|id| id == anchor_id)
            {
                if !ctrl {
                    self.selected_recovery_ids.clear();
                }
                let (lo, hi) = if anchor_idx <= clicked_idx {
                    (anchor_idx, clicked_idx)
                } else {
                    (clicked_idx, anchor_idx)
                };
                for id in &visible[lo..=hi] {
                    self.selected_recovery_ids.insert(id.clone());
                }
                return;
            }
            self.selected_recovery_ids.insert(candidate_id.to_string());
            self.selection_anchor_recovery_id = Some(candidate_id.to_string());
        } else {
            if !self.selected_recovery_ids.remove(candidate_id) {
                self.selected_recovery_ids.insert(candidate_id.to_string());
            }
            self.selection_anchor_recovery_id = Some(candidate_id.to_string());
        }
    }

    pub fn handle_recovery_checkbox_click(&mut self, candidate_id: &str, shift: bool) {
        if shift {
            let visible: Vec<String> = self
                .recovery_report
                .as_ref()
                .map(|r| {
                    r.candidates
                        .iter()
                        .map(|c| c.candidate_id.clone())
                        .collect()
                })
                .unwrap_or_default();
            if let (Some(anchor_id), Some(clicked_idx)) = (
                self.selection_anchor_recovery_id.as_deref(),
                visible.iter().position(|id| id == candidate_id),
            ) && let Some(anchor_idx) = visible.iter().position(|id| id == anchor_id)
            {
                let (lo, hi) = if anchor_idx <= clicked_idx {
                    (anchor_idx, clicked_idx)
                } else {
                    (clicked_idx, anchor_idx)
                };
                for id in &visible[lo..=hi] {
                    self.selected_recovery_ids.insert(id.clone());
                }
                self.selection_anchor_recovery_id = Some(candidate_id.to_string());
                return;
            }
        }
        self.toggle_recovery_select(candidate_id);
    }

    pub fn select_all_good_recovery(&mut self) {
        if let Some(rep) = &self.recovery_report {
            for c in &rep.candidates {
                if matches!(c.grade, RecoveryGrade::Excellent | RecoveryGrade::Good)
                    && !c.already_in_vault
                {
                    self.selected_recovery_ids.insert(c.candidate_id.clone());
                }
            }
        }
    }

    pub fn recover_candidates(&mut self, candidate_ids: Vec<String>, import_to_vault: bool) {
        if self.recovery_in_progress || candidate_ids.is_empty() {
            return;
        }
        self.recovery_in_progress = true;
        self.recovery_import_to_vault = import_to_vault;
        self.recovering_candidate_ids = candidate_ids.iter().cloned().collect();
        let output_dir = if import_to_vault {
            None
        } else {
            Some(self.snapshot.config.vault_root.join("recovered_exports"))
        };
        self.send_cmd(DaemonCommand::RecoverDeletedReplays {
            candidate_ids,
            import_to_vault,
            output_dir,
        });
    }
}

fn capitalize_platform(plat: &str) -> String {
    let mut chars = plat.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => "Steam".to_string(),
    }
}

pub fn parse_tags_csv(s: &str) -> Vec<String> {
    s.split(',')
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(ToString::to_string)
        .collect()
}

pub fn parse_mm_ss_to_ms(input: &str) -> Option<i64> {
    let trimmed = input.trim();
    if let Some((m, s)) = trimmed.split_once(':') {
        let mins: i64 = m.trim().parse().ok()?;
        let secs: i64 = s.trim().parse().ok()?;
        if mins >= 0 && (0..60).contains(&secs) {
            return Some((mins * 60 + secs) * 1000);
        }
    } else if let Ok(secs) = trimmed.parse::<i64>()
        && secs >= 0
    {
        return Some(secs * 1000);
    }
    None
}
