pub mod governor;
pub mod pending_swap;
pub mod platform;
pub mod single_instance;
pub mod steam_probe;
pub mod watcher_fsm;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use chrono::Utc;
use flume::{Receiver, Sender};
use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};
use replay_core::{
    GameReplaySettingsStatus, IntegrityStatus, ReplayInfoDocument, ReplayRecord, SlotPreset,
    SwapPlan, TimelineBookmark, inspect_game_user_settings,
};
use replay_vault::fs_retry::remove_dir_all_with_retry;
use replay_vault::hash::hash_file_streaming;
use replay_vault::restore_tx::preview_slot_swap;
use replay_vault::spool::pending_spool_count;
use replay_vault::{
    AppConfig, AppMode, DeletedReplayCandidate, PatchEraRow, RecoveryBatchReport,
    RecoveryScanReport, SwapExecutionReport, VaultDb, VaultError, VaultPaths,
    backup_match_directory, backup_to_spool, cleanup_stale_staging, compress_replay_to_archive,
    create_repaired_copy, default_game_user_settings_ini, drain_spool_into_vault,
    evict_folders_from_demos, execute_slot_swap, export_pubgreplay_package,
    import_pubgreplay_package, is_onedrive_path, is_vault_accessible, rebuild_index_from_disk,
    recover_deleted_candidates, restore_experimental_copy, run_quota_gc, scan_deleted_replays,
    undo_last_swap,
};
use serde::{Deserialize, Serialize};

use crate::governor::GovernorState;
use crate::pending_swap::try_drain_pending_swaps;
use crate::platform::{
    ProcessMonitor, configure_auto_start, set_current_thread_below_normal_priority,
};
use crate::steam_probe::{SteamUpdateStatus, evaluate_steam_update, probe_steam_pubg_build};
use crate::watcher_fsm::{FolderWatcherFsm, WatcherAction};

pub use governor::GovernorMode;
pub use single_instance::{
    IpcCommand, SingleInstanceGuard, SingleInstanceOutcome, acquire_single_instance,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToastLevel {
    Info,
    Success,
    Warning,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DaemonSnapshot {
    pub app_mode: AppMode,
    pub config: AppConfig,
    pub replays: Vec<ReplayRecord>,
    pub patch_eras: Vec<PatchEraRow>,
    pub current_patch_era: Option<PatchEraRow>,
    pub presets: Vec<SlotPreset>,
    pub bookmarks_by_match: HashMap<String, Vec<TimelineBookmark>>,
    pub active_demos_folders: Vec<String>,
    pub active_demos_count: usize,
    pub locked_demos_count: usize,
    pub governor: GovernorState,
    pub game_settings: GameReplaySettingsStatus,
    pub steam_update_status: SteamUpdateStatus,
    pub spool_pending_count: usize,
    pub vault_accessible: bool,
    pub onedrive_warning: bool,
    pub pending_swaps_count: usize,
    pub has_undo_snapshot: bool,
    pub needs_video_capture_count: usize,
}

#[derive(Debug, Clone)]
pub enum DaemonCommand {
    RefreshState,
    ScanNow,
    PreviewSwap {
        match_ids: Vec<String>,
        max_active_slots: usize,
        pinned_in_demos: HashSet<String>,
    },
    ExecuteSwap {
        match_ids: Vec<String>,
        max_active_slots: usize,
        pinned_in_demos: HashSet<String>,
        allow_major_mismatch: bool,
    },
    UndoLastSwap,
    EvictFromDemos {
        folder_names: Vec<String>,
    },
    UpdateMetadata {
        match_id: String,
        user_title: String,
        user_note: String,
        tags: Vec<String>,
        is_pinned: bool,
        needs_video_capture: bool,
    },
    AddBookmark {
        match_id: String,
        offset_ms: i64,
        label: String,
        tag: String,
    },
    DeleteBookmark {
        match_id: String,
        bookmark_id: String,
    },
    SavePreset(SlotPreset),
    DeletePreset(String),
    ExportPackage {
        match_ids: Vec<String>,
        output_path: PathBuf,
    },
    ImportPackage {
        package_path: PathBuf,
    },
    RepairIncomplete {
        match_id: String,
    },
    RestoreExperimental {
        match_id: String,
    },
    CompressOldPatches,
    RunQuotaGc,
    RebuildDbFromDisk,
    DeleteReplay {
        match_id: String,
        also_delete_from_demos: bool,
    },
    DeleteReplaysBatch {
        match_ids: Vec<String>,
        also_delete_from_demos: bool,
    },
    DeleteZeroKillReplays {
        match_ids: Vec<String>,
    },
    ScanDeletedReplays,
    RecoverDeletedReplays {
        candidate_ids: Vec<String>,
        import_to_vault: bool,
        output_dir: Option<PathBuf>,
    },
    UpdateConfig(AppConfig),
    Shutdown,
}

#[derive(Debug, Clone)]
pub enum DaemonEvent {
    StateUpdated(Box<DaemonSnapshot>),
    SwapPreviewReady(SwapPlan),
    RecoveryScanCompleted(RecoveryScanReport),
    RecoveryCompleted(RecoveryBatchReport),
    Toast {
        level: ToastLevel,
        title: String,
        message: String,
    },
    BackupCompleted {
        match_id: String,
        folder_name: String,
        via_spool: bool,
    },
    SwapCompleted(SwapExecutionReport),
    SwapDeferred {
        reason: String,
    },
    Error(String),
}

pub struct DaemonHandle {
    pub cmd_tx: Sender<DaemonCommand>,
    pub event_rx: Receiver<DaemonEvent>,
    stop_flag: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl DaemonHandle {
    pub fn send(&self, cmd: DaemonCommand) {
        let _ = self.cmd_tx.send(cmd);
    }

    pub fn shutdown_and_join(&mut self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        let _ = self.cmd_tx.send(DaemonCommand::Shutdown);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for DaemonHandle {
    fn drop(&mut self) {
        self.shutdown_and_join();
    }
}

#[derive(Debug, Clone)]
pub struct DaemonOptions {
    pub settle_duration: Duration,
    pub incomplete_crash_duration: Duration,
    pub tick_interval: Duration,
    pub game_user_settings_ini: PathBuf,
    pub enable_process_monitor: bool,
    pub enable_steam_probe: bool,
}

impl Default for DaemonOptions {
    fn default() -> Self {
        Self {
            settle_duration: Duration::from_secs(watcher_fsm::DEFAULT_SETTLE_SECS),
            incomplete_crash_duration: Duration::from_secs(
                watcher_fsm::DEFAULT_INCOMPLETE_CRASH_SECS,
            ),
            tick_interval: Duration::from_millis(1000),
            game_user_settings_ini: default_game_user_settings_ini(),
            enable_process_monitor: true,
            enable_steam_probe: true,
        }
    }
}

pub fn start_daemon(
    vault_paths: VaultPaths,
    config: AppConfig,
    options: DaemonOptions,
) -> DaemonHandle {
    let (cmd_tx, cmd_rx) = flume::unbounded();
    let (event_tx, event_rx) = flume::unbounded();
    let stop_flag = Arc::new(AtomicBool::new(false));
    let stop_clone = stop_flag.clone();

    let worker = thread::Builder::new()
        .name("replay-daemon-worker".to_string())
        .spawn(move || {
            set_current_thread_below_normal_priority();
            let mut runtime = DaemonRuntime::new(vault_paths, config, options, event_tx);
            runtime.run_loop(cmd_rx, stop_clone);
        })
        .expect("failed to spawn replay-daemon worker thread");

    DaemonHandle {
        cmd_tx,
        event_rx,
        stop_flag,
        worker: Some(worker),
    }
}

struct DaemonRuntime {
    vault_paths: VaultPaths,
    config: AppConfig,
    options: DaemonOptions,
    event_tx: Sender<DaemonEvent>,
    db: Option<VaultDb>,
    fsm: FolderWatcherFsm,
    proc_mon: ProcessMonitor,
    governor: GovernorState,
    steam_status: SteamUpdateStatus,
    latest_steam_build_id: Option<String>,
    game_settings: GameReplaySettingsStatus,
    active_demos_folders: Vec<String>,
    locked_demos_count: usize,
    last_heavy_maintenance: Instant,
    last_env_probe: Instant,
    last_recovery_candidates: Vec<DeletedReplayCandidate>,
    _watchers: Vec<RecommendedWatcher>,
    fs_notify_rx: Receiver<()>,
}

impl DaemonRuntime {
    fn new(
        vault_paths: VaultPaths,
        config: AppConfig,
        options: DaemonOptions,
        event_tx: Sender<DaemonEvent>,
    ) -> Self {
        let vault_ok = is_vault_accessible(&vault_paths.vault_root);
        let db = if vault_ok {
            let _ = vault_paths.ensure_layout();
            let _ = cleanup_stale_staging(&vault_paths);
            match VaultDb::open(&vault_paths.db_path()) {
                Ok(mut db) => {
                    // Self-heal check: if DB has 0 replays but active_patch or archived_patches has data, auto-rebuild!
                    let empty_db = db.list_replays().map(|r| r.is_empty()).unwrap_or(true);
                    if empty_db && vault_has_on_disk_replays(&vault_paths) {
                        let _ = rebuild_index_from_disk(&vault_paths, &mut db);
                    }
                    Some(db)
                }
                Err(e) => {
                    tracing::error!("Failed to open vault DB: {e}");
                    None
                }
            }
        } else {
            let _ = std::fs::create_dir_all(&vault_paths.spool_dir);
            None
        };

        let (fs_tx, fs_rx) = flume::bounded(16);
        let watchers = setup_fs_watchers(&config.demos_paths, fs_tx);
        let game_settings = inspect_game_user_settings(&options.game_user_settings_ini);

        let mut rt = Self {
            vault_paths,
            config,
            options: options.clone(),
            event_tx,
            db,
            fsm: FolderWatcherFsm::with_durations(
                options.settle_duration,
                options.incomplete_crash_duration,
            ),
            proc_mon: ProcessMonitor::new(),
            governor: GovernorState::default(),
            steam_status: SteamUpdateStatus::Unknown,
            latest_steam_build_id: None,
            game_settings,
            active_demos_folders: Vec::new(),
            locked_demos_count: 0,
            last_heavy_maintenance: Instant::now() - Duration::from_secs(300),
            last_env_probe: Instant::now() - Duration::from_secs(60),
            last_recovery_candidates: Vec::new(),
            _watchers: watchers,
            fs_notify_rx: fs_rx,
        };

        rt.probe_environment();
        // Immediate startup scan (essential for Portable USB collection & zero-miss startup!)
        rt.scan_all_completed_now();
        rt.emit_snapshot();
        rt
    }

    fn run_loop(&mut self, cmd_rx: Receiver<DaemonCommand>, stop: Arc<AtomicBool>) {
        while !stop.load(Ordering::SeqCst) {
            let tick_deadline = Instant::now() + self.options.tick_interval;

            // Drain any pending commands immediately
            while let Ok(cmd) = cmd_rx.try_recv() {
                if matches!(cmd, DaemonCommand::Shutdown) {
                    return;
                }
                self.handle_command(cmd);
            }

            // Wait up to tick_interval for either a command or a filesystem change notification
            let wait = tick_deadline.saturating_duration_since(Instant::now());
            if !wait.is_zero() {
                let selector = flume::Selector::new()
                    .recv(&cmd_rx, |res| res.ok().map(WakeReason::Command))
                    .recv(&self.fs_notify_rx, |_| Some(WakeReason::FsEvent));
                if let Ok(Some(WakeReason::Command(cmd))) = selector.wait_timeout(wait) {
                    if matches!(cmd, DaemonCommand::Shutdown) {
                        return;
                    }
                    self.handle_command(cmd);
                }
            }

            // Periodic tick: probe environment, poll FSM, drain spool/swaps, run GC when quiet
            self.on_tick();
        }
    }

    fn on_tick(&mut self) {
        if self.last_env_probe.elapsed() >= Duration::from_secs(10) {
            self.probe_environment();
            self.last_env_probe = Instant::now();
        }

        // Reconnect Vault DB if an external drive was reattached (Scenario 14)
        self.ensure_vault_connected_and_drain_spool();

        let tsl_running = if self.options.enable_process_monitor {
            self.proc_mon.is_tsl_game_running()
        } else {
            false
        };

        let poll_summary = self.fsm.poll(
            &self.config.demos_paths,
            self.db.as_ref(),
            tsl_running,
            self.config.short_session_threshold_ms,
            Instant::now(),
        );

        let prev_active = self.active_demos_folders.clone();
        let prev_gov = self.governor.clone();
        self.active_demos_folders = poll_summary.active_demos_folders;
        self.locked_demos_count = poll_summary.locked_demos_count;
        self.governor = GovernorState::evaluate(tsl_running, poll_summary.active_live_folders);

        let mut state_changed =
            prev_active != self.active_demos_folders || prev_gov != self.governor;

        for action in poll_summary.actions {
            if self.execute_watcher_action(action) {
                state_changed = true;
            }
        }

        // Drain pending swaps as soon as Demos is no longer live/locked (Scenario 6)
        if self.governor.active_live_folders.is_empty()
            && let Some(db) = self.db.as_mut()
        {
            let primary_demos = self.config.primary_demos_dir();
            let outcomes = try_drain_pending_swaps(
                &self.vault_paths,
                db,
                &primary_demos,
                self.config.in_game_keep_policy,
            );
            for outcome in outcomes {
                state_changed = true;
                match outcome.result {
                    Ok(report) => {
                        let _ = self.event_tx.send(DaemonEvent::SwapCompleted(report));
                        self.emit_toast(
                                ToastLevel::Success,
                                "예약 슬롯 교체 완료",
                                "매치 또는 시청 종료 후 대기 중이던 리플레이 교체가 자동 반영되었습니다.",
                            );
                    }
                    Err(msg) => {
                        let _ = self.event_tx.send(DaemonEvent::Error(msg));
                    }
                }
            }
        }

        // Periodic Quota GC only when Game-Aware Governor is NOT in InMatchQuiet mode (Section 7.2)
        if self.governor.allow_heavy_background_work()
            && self.last_heavy_maintenance.elapsed() >= Duration::from_secs(120)
        {
            self.last_heavy_maintenance = Instant::now();
            if let Some(db) = self.db.as_ref()
                && let Ok(gc) = run_quota_gc(&self.vault_paths, db, &self.config)
                && (gc.compressed_count > 0 || gc.pruned_count > 0)
            {
                state_changed = true;
            }
        }

        if state_changed {
            self.emit_snapshot();
        }
    }

    fn execute_watcher_action(&mut self, action: WatcherAction) -> bool {
        match action {
            WatcherAction::BackupCompleted {
                path,
                folder_name,
                is_short_or_arcade,
            } => {
                let ok = self.backup_single_with_spool_fallback(
                    &path,
                    &folder_name,
                    None,
                    is_short_or_arcade,
                );
                if !ok {
                    self.fsm.reset_folder(&folder_name);
                }
                ok
            }
            WatcherAction::BackupIncompleteCrash { path, folder_name } => {
                let ok = self.backup_single_with_spool_fallback(
                    &path,
                    &folder_name,
                    Some(IntegrityStatus::IncompleteCapture),
                    false,
                );
                if ok {
                    self.emit_toast(
                        ToastLevel::Warning,
                        "비정상 종료 매치 격리 백업",
                        format!(
                            "{folder_name} 매치가 녹화 중 중단되어 손상 격리함으로 보관되었습니다."
                        ),
                    );
                } else {
                    self.fsm.reset_folder(&folder_name);
                }
                ok
            }
            WatcherAction::SyncInGameMetadata {
                path,
                match_id,
                folder_name,
                friendly_name,
                in_game_keep,
            } => {
                if let Some(db) = self.db.as_ref() {
                    if let Err(e) = db.update_in_game_metadata_sync(
                        Some(&self.vault_paths),
                        &match_id,
                        &friendly_name,
                        in_game_keep,
                        true,
                    ) {
                        tracing::warn!("Failed in-game metadata sync for {folder_name}: {e}");
                        return false;
                    }
                    // Also keep Vault's PUBG.replayinfo aligned? No, keep Vault immutable copy intact and store in DB + sidecar!
                    let _ = path;
                    return true;
                }
                false
            }
            WatcherAction::UnlockSaturatedKeep { path, folder_name } => {
                let ri_path = path.join("PUBG.replayinfo");
                if let Ok(mut doc) = ReplayInfoDocument::from_file(&ri_path)
                    && doc.info.is_keep
                {
                    doc.set_keep(false);
                    if doc.write_to_file(&ri_path).is_ok() {
                        self.emit_toast(
                                ToastLevel::Info,
                                "인게임 잠금 포화 자동 해소",
                                format!(
                                    "신규 녹화 중단을 막기 위해 백업 완료된 {folder_name}의 인게임 잠금을 해제했습니다."
                                ),
                            );
                        return true;
                    }
                }
                false
            }
        }
    }

    fn backup_single_with_spool_fallback(
        &mut self,
        match_dir: &Path,
        folder_name: &str,
        integrity_override: Option<IntegrityStatus>,
        is_short_or_arcade: bool,
    ) -> bool {
        let vault_ok = is_vault_accessible(&self.vault_paths.vault_root);
        if vault_ok {
            if self.db.is_none() {
                let _ = self.vault_paths.ensure_layout();
                self.db = VaultDb::open(&self.vault_paths.db_path()).ok();
            }
            if let Some(db) = self.db.as_mut() {
                match backup_match_directory(
                    &self.vault_paths,
                    db,
                    match_dir,
                    integrity_override,
                    self.latest_steam_build_id.as_deref(),
                ) {
                    Ok(outcome) => {
                        let ri_path = match_dir.join("PUBG.replayinfo");
                        let ri_hash = hash_file_streaming(&ri_path)
                            .map(|(_, h)| h)
                            .unwrap_or_default();
                        self.fsm.mark_verified(
                            folder_name,
                            ri_hash,
                            outcome.record.friendly_name.clone(),
                            outcome.record.in_game_keep,
                        );

                        // Scenario 3: Auto-evict ultra-short / arcade sessions from Demos after verified backup
                        if is_short_or_arcade
                            && self.config.auto_evict_short_sessions
                            && let Some(parent_demos) = match_dir.parent()
                        {
                            let _ = evict_folders_from_demos(
                                &self.vault_paths,
                                db,
                                parent_demos,
                                &[folder_name.to_string()],
                            );
                        }

                        let _ = self.event_tx.send(DaemonEvent::BackupCompleted {
                            match_id: outcome.record.match_id,
                            folder_name: folder_name.to_string(),
                            via_spool: false,
                        });
                        return true;
                    }
                    Err(e) => {
                        tracing::warn!("Backup failed for {folder_name}: {e}");
                        return false;
                    }
                }
            }
        }

        // Scenario 14: External Vault unavailable -> emergency local spool!
        match backup_to_spool(&self.vault_paths.spool_dir, match_dir) {
            Ok(_) => {
                let ri_path = match_dir.join("PUBG.replayinfo");
                let ri_hash = hash_file_streaming(&ri_path)
                    .map(|(_, h)| h)
                    .unwrap_or_default();
                self.fsm
                    .mark_verified(folder_name, ri_hash, folder_name.to_string(), false);
                let _ = self.event_tx.send(DaemonEvent::BackupCompleted {
                    match_id: folder_name.to_string(),
                    folder_name: folder_name.to_string(),
                    via_spool: true,
                });
                self.emit_toast(
                    ToastLevel::Warning,
                    "비상 스풀 백업 완료",
                    format!(
                        "본 보관소 드라이브에 접근할 수 없어 {folder_name}을 로컬 비상 스풀에 안전하게 보관했습니다."
                    ),
                );
                true
            }
            Err(e) => {
                tracing::error!("Emergency spool backup failed for {folder_name}: {e}");
                false
            }
        }
    }

    fn ensure_vault_connected_and_drain_spool(&mut self) {
        if !is_vault_accessible(&self.vault_paths.vault_root) {
            self.db = None;
            return;
        }
        if self.db.is_none() {
            let _ = self.vault_paths.ensure_layout();
            self.db = VaultDb::open(&self.vault_paths.db_path()).ok();
        }
        if pending_spool_count(&self.vault_paths.spool_dir) > 0
            && let Some(db) = self.db.as_mut()
            && let Ok(rep) =
                drain_spool_into_vault(&self.vault_paths.spool_dir, &self.vault_paths, db)
            && rep.drained_count > 0
        {
            self.emit_toast(
                ToastLevel::Success,
                "비상 스풀 자동 병합 완료",
                format!(
                    "외장 보관소 재연결을 감지하여 {}경기를 본 보관소로 병합했습니다.",
                    rep.drained_count
                ),
            );
            self.emit_snapshot();
        }
    }

    fn scan_all_completed_now(&mut self) {
        self.ensure_vault_connected_and_drain_spool();
        let dirs = self.config.demos_paths.clone();
        for demos_dir in &dirs {
            if !demos_dir.is_dir() {
                continue;
            }
            let Ok(entries) = std::fs::read_dir(demos_dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_dir() {
                    continue;
                }
                let folder_name = entry.file_name().to_string_lossy().to_string();
                if folder_name.starts_with('.') {
                    continue;
                }
                let ri_path = path.join("PUBG.replayinfo");
                let Ok(doc) = ReplayInfoDocument::from_file(&ri_path) else {
                    continue;
                };
                if doc.info.is_live {
                    continue;
                }
                let already = self
                    .db
                    .as_ref()
                    .and_then(|d| d.get_replay_by_folder(&folder_name).ok())
                    .flatten()
                    .is_some();
                if !already {
                    let tokens = replay_core::parse_folder_name(&folder_name);
                    let short = doc.info.length_in_ms < self.config.short_session_threshold_ms
                        || tokens.is_arcade_or_custom;
                    self.backup_single_with_spool_fallback(&path, &folder_name, None, short);
                }
            }
        }
        // Update active demos list immediately
        let mut active = Vec::new();
        let mut locked = 0usize;
        for d in &self.config.demos_paths {
            if let Ok(rd) = std::fs::read_dir(d) {
                for e in rd.flatten() {
                    let p = e.path();
                    if p.is_dir() {
                        let name = e.file_name().to_string_lossy().to_string();
                        if !name.starts_with('.') && p.join("PUBG.replayinfo").is_file() {
                            if let Ok(doc) =
                                ReplayInfoDocument::from_file(&p.join("PUBG.replayinfo"))
                                && doc.info.is_keep
                            {
                                locked += 1;
                            }
                            active.push(name);
                        }
                    }
                }
            }
        }
        active.sort();
        self.active_demos_folders = active;
        self.locked_demos_count = locked;
    }

    fn probe_environment(&mut self) {
        self.game_settings = inspect_game_user_settings(&self.options.game_user_settings_ini);
        if self.options.enable_steam_probe {
            let probed = probe_steam_pubg_build();
            self.latest_steam_build_id = probed.as_ref().and_then(|p| p.build_id.clone());
            let known_era_build = self
                .db
                .as_ref()
                .and_then(|db| db.get_current_patch_era().ok().flatten())
                .and_then(|era| era.steam_build_id);
            self.steam_status = evaluate_steam_update(known_era_build.as_deref(), probed.as_ref());
        }
    }

    fn handle_command(&mut self, cmd: DaemonCommand) {
        match cmd {
            DaemonCommand::RefreshState => {
                self.probe_environment();
                self.emit_snapshot();
            }
            DaemonCommand::ScanNow => {
                self.scan_all_completed_now();
                self.emit_snapshot();
                self.emit_toast(
                    ToastLevel::Info,
                    "보관소 동기화 완료",
                    "Demos 폴더의 미백업 경기 검사를 마쳤습니다.",
                );
            }
            DaemonCommand::PreviewSwap {
                match_ids,
                max_active_slots,
                pinned_in_demos,
            } => {
                let Some(db) = self.db.as_ref() else {
                    let _ = self
                        .event_tx
                        .send(DaemonEvent::Error("보관소에 접근할 수 없습니다.".into()));
                    return;
                };
                match preview_slot_swap(
                    &self.config.primary_demos_dir(),
                    db,
                    &match_ids,
                    max_active_slots,
                    &pinned_in_demos,
                ) {
                    Ok(plan) => {
                        let _ = self.event_tx.send(DaemonEvent::SwapPreviewReady(plan));
                    }
                    Err(e) => {
                        let _ = self.event_tx.send(DaemonEvent::Error(e.to_string()));
                    }
                }
            }
            DaemonCommand::ExecuteSwap {
                match_ids,
                max_active_slots,
                pinned_in_demos,
                allow_major_mismatch,
            } => {
                let Some(db) = self.db.as_mut() else {
                    let _ = self
                        .event_tx
                        .send(DaemonEvent::Error("보관소에 접근할 수 없습니다.".into()));
                    return;
                };
                let primary_demos = self.config.primary_demos_dir();
                match execute_slot_swap(
                    &self.vault_paths,
                    db,
                    &primary_demos,
                    &match_ids,
                    max_active_slots,
                    &pinned_in_demos,
                    self.config.in_game_keep_policy,
                    allow_major_mismatch,
                ) {
                    Ok(report) => {
                        let msg = if self.governor.tsl_game_running {
                            format!(
                                "{}경기 적재 완료 (여유 {}칸). 게임 내 '경력 -> 다시 보기' 탭에 다시 들어가면 즉시 표시됩니다.",
                                report.restored_count, report.plan.free_recording_slots
                            )
                        } else {
                            format!(
                                "{}경기 적재 완료 (하드링크 {}, 여유 {}칸).",
                                report.restored_count,
                                report.hardlink_restores,
                                report.plan.free_recording_slots
                            )
                        };
                        let _ = self.event_tx.send(DaemonEvent::SwapCompleted(report));
                        self.emit_toast(ToastLevel::Success, "인게임 슬롯 교체 완료", msg);
                        self.scan_all_completed_now();
                        self.emit_snapshot();
                    }
                    Err(VaultError::SwapDeferredBusy { reason }) => {
                        let _ = db.enqueue_pending_swap(&match_ids, max_active_slots);
                        let _ = self.event_tx.send(DaemonEvent::SwapDeferred {
                            reason: reason.clone(),
                        });
                        self.emit_toast(
                            ToastLevel::Warning,
                            "슬롯 교체 자동 예약됨",
                            format!(
                                "매치 녹화 또는 리플레이 시청 종료 직후 자동 반영됩니다. ({reason})"
                            ),
                        );
                        self.emit_snapshot();
                    }
                    Err(e) => {
                        let _ = self.event_tx.send(DaemonEvent::Error(e.to_string()));
                        self.emit_toast(ToastLevel::Error, "슬롯 교체 실패", e.to_string());
                    }
                }
            }
            DaemonCommand::UndoLastSwap => {
                let Some(db) = self.db.as_mut() else {
                    return;
                };
                let primary_demos = self.config.primary_demos_dir();
                match undo_last_swap(
                    &self.vault_paths,
                    db,
                    &primary_demos,
                    self.config.in_game_keep_policy,
                ) {
                    Ok(report) => {
                        let _ = self.event_tx.send(DaemonEvent::SwapCompleted(report));
                        self.emit_toast(
                            ToastLevel::Success,
                            "직전 슬롯 원복 완료",
                            "교체 직전의 Demos 슬롯 구성으로 되돌렸습니다.",
                        );
                        self.scan_all_completed_now();
                        self.emit_snapshot();
                    }
                    Err(e) => {
                        let _ = self.event_tx.send(DaemonEvent::Error(e.to_string()));
                    }
                }
            }
            DaemonCommand::EvictFromDemos { folder_names } => {
                let Some(db) = self.db.as_mut() else {
                    return;
                };
                let primary_demos = self.config.primary_demos_dir();
                match evict_folders_from_demos(&self.vault_paths, db, &primary_demos, &folder_names)
                {
                    Ok(n) => {
                        self.emit_toast(
                            ToastLevel::Info,
                            "인게임 슬롯 비우기 완료",
                            format!("{n}경기를 Demos에서 제거했습니다 (보관소 원본 유지)."),
                        );
                        self.scan_all_completed_now();
                        self.emit_snapshot();
                    }
                    Err(e) => {
                        let _ = self.event_tx.send(DaemonEvent::Error(e.to_string()));
                    }
                }
            }
            DaemonCommand::UpdateMetadata {
                match_id,
                user_title,
                user_note,
                tags,
                is_pinned,
                needs_video_capture,
            } => {
                if let Some(db) = self.db.as_ref() {
                    if let Err(e) = db.update_user_metadata(
                        Some(&self.vault_paths),
                        &match_id,
                        &user_title,
                        &user_note,
                        &tags,
                        is_pinned,
                        needs_video_capture,
                    ) {
                        let _ = self.event_tx.send(DaemonEvent::Error(e.to_string()));
                    } else {
                        self.emit_snapshot();
                    }
                }
            }
            DaemonCommand::AddBookmark {
                match_id,
                offset_ms,
                label,
                tag,
            } => {
                if let Some(db) = self.db.as_ref() {
                    let bm = TimelineBookmark {
                        id: uuid::Uuid::new_v4().to_string(),
                        match_id,
                        offset_ms,
                        label,
                        tag,
                        created_at: Utc::now(),
                    };
                    if let Err(e) = db.add_bookmark(Some(&self.vault_paths), &bm) {
                        let _ = self.event_tx.send(DaemonEvent::Error(e.to_string()));
                    } else {
                        self.emit_snapshot();
                    }
                }
            }
            DaemonCommand::DeleteBookmark {
                match_id,
                bookmark_id,
            } => {
                if let Some(db) = self.db.as_ref() {
                    if let Err(e) =
                        db.delete_bookmark(Some(&self.vault_paths), &match_id, &bookmark_id)
                    {
                        let _ = self.event_tx.send(DaemonEvent::Error(e.to_string()));
                    } else {
                        self.emit_snapshot();
                    }
                }
            }
            DaemonCommand::SavePreset(preset) => {
                if let Some(db) = self.db.as_ref() {
                    if let Err(e) = db.upsert_slot_preset(&preset) {
                        let _ = self.event_tx.send(DaemonEvent::Error(e.to_string()));
                    } else {
                        self.emit_toast(
                            ToastLevel::Success,
                            "프리셋 저장됨",
                            format!(
                                "'{}' 세트({}경기)를 저장했습니다.",
                                preset.name,
                                preset.match_ids.len()
                            ),
                        );
                        self.emit_snapshot();
                    }
                }
            }
            DaemonCommand::DeletePreset(id) => {
                if let Some(db) = self.db.as_ref() {
                    let _ = db.delete_slot_preset(&id);
                    self.emit_snapshot();
                }
            }
            DaemonCommand::ExportPackage {
                match_ids,
                output_path,
            } => {
                if let Some(db) = self.db.as_ref() {
                    match export_pubgreplay_package(&self.vault_paths, db, &match_ids, &output_path)
                    {
                        Ok(m) => {
                            self.emit_toast(
                                ToastLevel::Success,
                                ".pubgreplay 내보내기 완료",
                                format!(
                                    "{}경기를 {}로 내보냈습니다.",
                                    m.matches.len(),
                                    output_path.display()
                                ),
                            );
                        }
                        Err(e) => {
                            let _ = self.event_tx.send(DaemonEvent::Error(e.to_string()));
                        }
                    }
                }
            }
            DaemonCommand::ImportPackage { package_path } => {
                if let Some(db) = self.db.as_mut() {
                    match import_pubgreplay_package(&self.vault_paths, db, &package_path) {
                        Ok(rep) => {
                            self.emit_toast(
                                ToastLevel::Success,
                                ".pubgreplay 가져오기 완료",
                                format!(
                                    "{}경기 및 북마크 {}건을 무결성 검증 후 등록했습니다.",
                                    rep.imported_match_ids.len(),
                                    rep.imported_bookmarks
                                ),
                            );
                            self.emit_snapshot();
                        }
                        Err(e) => {
                            let _ = self.event_tx.send(DaemonEvent::Error(e.to_string()));
                            self.emit_toast(
                                ToastLevel::Error,
                                "패키지 가져오기 실패",
                                e.to_string(),
                            );
                        }
                    }
                }
            }
            DaemonCommand::RepairIncomplete { match_id } => {
                if let Some(db) = self.db.as_mut() {
                    match create_repaired_copy(&self.vault_paths, db, &match_id) {
                        Ok(rec) => {
                            self.emit_toast(
                                ToastLevel::Success,
                                "복구 사본 생성 완료",
                                format!(
                                    "원본을 보존한 채 복구 사본 '{}'을 생성했습니다.",
                                    rec.folder_name
                                ),
                            );
                            self.emit_snapshot();
                        }
                        Err(e) => {
                            let _ = self.event_tx.send(DaemonEvent::Error(e.to_string()));
                        }
                    }
                }
            }
            DaemonCommand::RestoreExperimental { match_id } => {
                if let Some(db) = self.db.as_mut() {
                    let Some(baseline) = db
                        .get_current_patch_era()
                        .ok()
                        .flatten()
                        .map(|e| e.signature())
                    else {
                        let _ = self
                            .event_tx
                            .send(DaemonEvent::Error("현재 패치 기준선이 없습니다.".into()));
                        return;
                    };
                    let demos = self.config.primary_demos_dir();
                    match restore_experimental_copy(
                        &self.vault_paths,
                        db,
                        &demos,
                        &match_id,
                        &baseline,
                    ) {
                        Ok(_) => {
                            self.emit_toast(
                                ToastLevel::Warning,
                                "격리 실험 사본 적재 완료",
                                "원본을 건드리지 않고 버전 헤더만 치환한 사본을 Demos에 적재했습니다.",
                            );
                            self.scan_all_completed_now();
                            self.emit_snapshot();
                        }
                        Err(e) => {
                            let _ = self.event_tx.send(DaemonEvent::Error(e.to_string()));
                        }
                    }
                }
            }
            DaemonCommand::CompressOldPatches => {
                if let Some(db) = self.db.as_ref() {
                    let baseline = db
                        .get_current_patch_era()
                        .ok()
                        .flatten()
                        .map(|e| e.signature());
                    let bookmarked = db.all_bookmarked_match_ids().unwrap_or_default();
                    let mut compressed = 0usize;
                    if let Ok(replays) = db.list_replays() {
                        for r in replays {
                            if r.storage_state != replay_core::StorageState::RawDirectory {
                                continue;
                            }
                            let compat = replay_core::evaluate_patch_compatibility(
                                &r.patch_signature,
                                baseline.as_ref(),
                            );
                            let is_cur = compat != replay_core::PatchCompatibility::MajorMismatch;
                            if r.is_protected(is_cur, bookmarked.contains(&r.match_id)) {
                                continue;
                            }
                            if compress_replay_to_archive(
                                &self.vault_paths,
                                db,
                                &r.match_id,
                                self.config.zstd_compression_level,
                            )
                            .is_ok()
                            {
                                compressed += 1;
                            }
                        }
                    }
                    self.emit_toast(
                        ToastLevel::Success,
                        "이전 패치 zstd 압축 완료",
                        format!("{compressed}경기를 아카이브로 압축했습니다."),
                    );
                    self.emit_snapshot();
                }
            }
            DaemonCommand::RunQuotaGc => {
                if let Some(db) = self.db.as_ref() {
                    match run_quota_gc(&self.vault_paths, db, &self.config) {
                        Ok(rep) => {
                            self.emit_toast(
                                ToastLevel::Info,
                                "스토리지 최적화 완료",
                                format!(
                                    "압축 {}건, 정리 {}건, {} MB 확보",
                                    rep.compressed_count,
                                    rep.pruned_count,
                                    rep.bytes_freed / (1024 * 1024)
                                ),
                            );
                            self.emit_snapshot();
                        }
                        Err(e) => {
                            let _ = self.event_tx.send(DaemonEvent::Error(e.to_string()));
                        }
                    }
                }
            }
            DaemonCommand::RebuildDbFromDisk => {
                if let Some(db) = self.db.as_mut() {
                    match rebuild_index_from_disk(&self.vault_paths, db) {
                        Ok(rep) => {
                            self.emit_toast(
                                ToastLevel::Success,
                                "DB 자가 복구 완료",
                                format!(
                                    "경기 {}건, 북마크 {}건을 디스크 사이드카에서 복원했습니다.",
                                    rep.restored_replays, rep.restored_bookmarks
                                ),
                            );
                            self.emit_snapshot();
                        }
                        Err(e) => {
                            let _ = self.event_tx.send(DaemonEvent::Error(e.to_string()));
                        }
                    }
                }
            }
            DaemonCommand::DeleteReplay {
                match_id,
                also_delete_from_demos,
            } => {
                if let Some(db) = self.db.as_ref()
                    && let Ok(Some(rec)) = db.get_replay(&match_id)
                {
                    let vault_target = self.vault_paths.vault_root.join(&rec.vault_rel_path);
                    if vault_target.is_dir() {
                        let _ = remove_dir_all_with_retry(&vault_target);
                    } else if vault_target.is_file() {
                        let _ = std::fs::remove_file(&vault_target);
                    }
                    if also_delete_from_demos {
                        let demos_target = self.config.primary_demos_dir().join(&rec.folder_name);
                        let _ = remove_dir_all_with_retry(&demos_target);
                    }
                    let _ = db.delete_replay(&match_id);
                    self.emit_toast(
                        ToastLevel::Info,
                        "경기 삭제됨",
                        format!("{} 경기를 보관소에서 삭제했습니다.", rec.folder_name),
                    );
                    self.scan_all_completed_now();
                    self.emit_snapshot();
                }
            }
            DaemonCommand::DeleteReplaysBatch {
                match_ids,
                also_delete_from_demos,
            } => {
                let mut deleted_count = 0usize;
                let mut skipped_locked = 0usize;
                let mut freed_bytes = 0u64;

                if let Some(db) = self.db.as_ref() {
                    for match_id in match_ids {
                        let Ok(Some(rec)) = db.get_replay(&match_id) else {
                            continue;
                        };

                        let mut demos_targets = Vec::new();
                        if also_delete_from_demos {
                            let mut is_locked = false;
                            for demos_dir in &self.config.demos_paths {
                                let target = demos_dir.join(&rec.folder_name);
                                if target.is_dir() {
                                    if !replay_vault::probe_dir_exclusive_handles(&target) {
                                        is_locked = true;
                                        break;
                                    }
                                    demos_targets.push(target);
                                }
                            }
                            if is_locked {
                                skipped_locked += 1;
                                continue;
                            }
                        }

                        // Remove Demos copies FIRST so the watcher does not re-backup deleted matches
                        for target in demos_targets {
                            let _ = remove_dir_all_with_retry(&target);
                        }

                        let vault_target = self.vault_paths.vault_root.join(&rec.vault_rel_path);
                        if vault_target.is_dir() {
                            let _ = remove_dir_all_with_retry(&vault_target);
                        } else if vault_target.is_file() {
                            let _ = std::fs::remove_file(&vault_target);
                        }

                        if db.delete_replay(&match_id).is_ok() {
                            deleted_count += 1;
                            freed_bytes = freed_bytes.saturating_add(rec.total_bytes);
                        }
                    }
                }

                let freed_mb = freed_bytes as f64 / (1024.0 * 1024.0);
                if deleted_count > 0 && skipped_locked == 0 {
                    self.emit_toast(
                        ToastLevel::Success,
                        "리플레이 삭제 완료",
                        format!("{deleted_count}건 삭제 · {freed_mb:.1} MB 확보"),
                    );
                } else if deleted_count > 0 && skipped_locked > 0 {
                    self.emit_toast(
                        ToastLevel::Warning,
                        "리플레이 부분 삭제",
                        format!(
                            "{deleted_count}건 삭제 ({freed_mb:.1} MB) · 재생 중 잠금 {skipped_locked}건 보류"
                        ),
                    );
                } else if skipped_locked > 0 {
                    self.emit_toast(
                        ToastLevel::Warning,
                        "삭제 보류",
                        format!("재생 중 잠긴 {skipped_locked}건은 삭제하지 못했습니다."),
                    );
                }
                self.emit_snapshot();
            }
            DaemonCommand::DeleteZeroKillReplays { match_ids } => {
                let mut deleted_count = 0usize;
                let mut skipped_locked = 0usize;
                let mut freed_bytes = 0u64;

                if let Some(db) = self.db.as_ref() {
                    for match_id in match_ids {
                        let Ok(Some(rec)) = db.get_replay(&match_id) else {
                            continue;
                        };
                        // Hard safety invariant: only 0-kill matches that are neither pinned nor flagged for capture
                        if rec.kills != Some(0) || rec.is_pinned || rec.needs_video_capture {
                            continue;
                        }

                        // Check if any Demos copy is currently held open by TslGame.exe
                        let mut demos_targets = Vec::new();
                        let mut is_locked = false;
                        for demos_dir in &self.config.demos_paths {
                            let target = demos_dir.join(&rec.folder_name);
                            if target.is_dir() {
                                if !replay_vault::probe_dir_exclusive_handles(&target) {
                                    is_locked = true;
                                    break;
                                }
                                demos_targets.push(target);
                            }
                        }
                        if is_locked {
                            skipped_locked += 1;
                            continue;
                        }

                        // Remove Demos copies FIRST so the watcher never re-backs up the deleted match
                        for target in demos_targets {
                            let _ = remove_dir_all_with_retry(&target);
                        }

                        let vault_target = self.vault_paths.vault_root.join(&rec.vault_rel_path);
                        if vault_target.is_dir() {
                            let _ = remove_dir_all_with_retry(&vault_target);
                        } else if vault_target.is_file() {
                            let _ = std::fs::remove_file(&vault_target);
                        }

                        if db.delete_replay(&match_id).is_ok() {
                            deleted_count += 1;
                            freed_bytes = freed_bytes.saturating_add(rec.total_bytes);
                        }
                    }
                }

                let freed_mb = freed_bytes as f64 / (1024.0 * 1024.0);
                if deleted_count > 0 && skipped_locked == 0 {
                    self.emit_toast(
                        ToastLevel::Success,
                        "0킬 리플레이 삭제 완료",
                        format!("{deleted_count}건 삭제 · {freed_mb:.1} MB 확보"),
                    );
                } else if deleted_count > 0 && skipped_locked > 0 {
                    self.emit_toast(
                        ToastLevel::Warning,
                        "0킬 리플레이 부분 삭제",
                        format!(
                            "{deleted_count}건 삭제 ({freed_mb:.1} MB) · 재생 중 잠금 {skipped_locked}건 보류"
                        ),
                    );
                } else if skipped_locked > 0 {
                    self.emit_toast(
                        ToastLevel::Warning,
                        "0킬 리플레이 삭제 보류",
                        format!("재생 중 잠긴 {skipped_locked}건은 삭제하지 못했습니다."),
                    );
                } else {
                    self.emit_toast(
                        ToastLevel::Info,
                        "삭제할 0킬 경기 없음",
                        "정리 가능한 0킬 리플레이가 없습니다.",
                    );
                }
                self.emit_snapshot();
            }
            DaemonCommand::ScanDeletedReplays => {
                // Anti-cheat & frametime safeguard: never perform raw NTFS disk reads while TslGame.exe is running
                let tsl_running = if self.options.enable_process_monitor {
                    self.proc_mon.is_tsl_game_running()
                } else {
                    false
                };
                if tsl_running {
                    let msg = "배틀그라운드 실행 중에는 안티치트 안전과 프레임 보호를 위해 삭제 파일 디스크 스캔을 중단합니다. 게임 종료 후 다시 시도해 주세요.".to_string();
                    let _ = self.event_tx.send(DaemonEvent::RecoveryScanCompleted(
                        RecoveryScanReport {
                            warning_message: Some(msg.clone()),
                            ..RecoveryScanReport::default()
                        },
                    ));
                    self.emit_toast(ToastLevel::Warning, "스캔 보류 (PUBG 실행 중)", msg);
                    return;
                }

                let report = scan_deleted_replays(
                    &self.config.primary_demos_dir(),
                    &self.vault_paths,
                    self.db.as_ref(),
                    &self.config.map_name_overrides,
                );
                self.last_recovery_candidates = report.candidates.clone();
                let found = report.candidates.len();
                let warn = report.warning_message.clone();
                let _ = self
                    .event_tx
                    .send(DaemonEvent::RecoveryScanCompleted(report));
                if let Some(w) = warn {
                    self.emit_toast(ToastLevel::Warning, "삭제 파일 스캔 안내", w);
                } else {
                    self.emit_toast(
                        ToastLevel::Success,
                        "삭제 경기 스캔 완료",
                        format!("복구 후보 {found}경기를 발견했습니다."),
                    );
                }
            }
            DaemonCommand::RecoverDeletedReplays {
                candidate_ids,
                import_to_vault,
                output_dir,
            } => {
                let tsl_running = if self.options.enable_process_monitor {
                    self.proc_mon.is_tsl_game_running()
                } else {
                    false
                };
                if tsl_running {
                    let _ = self
                        .event_tx
                        .send(DaemonEvent::RecoveryCompleted(Default::default()));
                    self.emit_toast(
                        ToastLevel::Warning,
                        "복구 보류 (PUBG 실행 중)",
                        "배틀그라운드 종료 후 삭제 파일 복구를 실행해 주세요.",
                    );
                    return;
                }
                let selected: Vec<DeletedReplayCandidate> = self
                    .last_recovery_candidates
                    .iter()
                    .filter(|c| candidate_ids.contains(&c.candidate_id))
                    .cloned()
                    .collect();
                if selected.is_empty() {
                    let _ = self
                        .event_tx
                        .send(DaemonEvent::RecoveryCompleted(Default::default()));
                    self.emit_toast(
                        ToastLevel::Warning,
                        "복구 대상 없음",
                        "먼저 삭제된 리플레이 스캔을 실행해 주세요.",
                    );
                    return;
                }
                match recover_deleted_candidates(
                    &selected,
                    &self.vault_paths,
                    self.db.as_mut(),
                    import_to_vault,
                    output_dir.as_deref(),
                ) {
                    Ok(rep) => {
                        let recovered = rep.recovered_count;
                        let failed = rep.failed.len();
                        let _ = self.event_tx.send(DaemonEvent::RecoveryCompleted(rep));
                        self.emit_toast(
                            if failed == 0 {
                                ToastLevel::Success
                            } else {
                                ToastLevel::Warning
                            },
                            "삭제 경기 복구 완료",
                            format!("성공 {recovered}건, 실패 {failed}건"),
                        );
                        self.emit_snapshot();
                    }
                    Err(e) => {
                        let _ = self.event_tx.send(DaemonEvent::Error(e.to_string()));
                        self.emit_toast(ToastLevel::Error, "삭제 경기 복구 실패", e.to_string());
                    }
                }
            }
            DaemonCommand::UpdateConfig(new_cfg) => {
                let vault_changed = new_cfg.vault_root != self.config.vault_root;
                let auto_start = new_cfg.auto_start_on_login;
                self.config = new_cfg;
                let _ = self.config.save(&self.vault_paths.config_path);
                let _ =
                    configure_auto_start(auto_start, self.vault_paths.mode == AppMode::Portable);
                if vault_changed {
                    self.vault_paths.vault_root = self.config.vault_root.clone();
                    self.db = None;
                    self.ensure_vault_connected_and_drain_spool();
                }
                let (fs_tx, fs_rx) = flume::bounded(16);
                self._watchers = setup_fs_watchers(&self.config.demos_paths, fs_tx);
                self.fs_notify_rx = fs_rx;
                self.emit_toast(
                    ToastLevel::Success,
                    "설정 저장됨",
                    "변경된 설정이 즉시 반영되었습니다.",
                );
                self.emit_snapshot();
            }
            DaemonCommand::Shutdown => {}
        }
    }

    fn emit_toast(&self, level: ToastLevel, title: impl Into<String>, message: impl Into<String>) {
        let _ = self.event_tx.send(DaemonEvent::Toast {
            level,
            title: title.into(),
            message: message.into(),
        });
    }

    fn emit_snapshot(&self) {
        let active_set: HashSet<&str> = self
            .active_demos_folders
            .iter()
            .map(String::as_str)
            .collect();

        let (
            mut replays,
            patch_eras,
            current_patch_era,
            presets,
            bookmarks_by_match,
            pending_swaps,
            has_undo,
        ) = if let Some(db) = self.db.as_ref() {
            let replays = db.list_replays().unwrap_or_default();
            let eras = db.list_patch_eras().unwrap_or_default();
            let current = db.get_current_patch_era().ok().flatten();
            let presets = db.list_slot_presets().unwrap_or_default();
            let mut bm_map = HashMap::new();
            for r in &replays {
                if let Ok(bms) = db.list_bookmarks(&r.match_id)
                    && !bms.is_empty()
                {
                    bm_map.insert(r.match_id.clone(), bms);
                }
            }
            let pending = db.list_pending_swaps().map(|v| v.len()).unwrap_or(0);
            let has_undo = db.latest_slot_snapshot().ok().flatten().is_some();
            (replays, eras, current, presets, bm_map, pending, has_undo)
        } else {
            (
                Vec::new(),
                Vec::new(),
                None,
                Vec::new(),
                HashMap::new(),
                0,
                false,
            )
        };

        for r in &mut replays {
            r.is_in_active_demos = active_set.contains(r.folder_name.as_str());
        }

        let needs_video_capture_count = replays.iter().filter(|r| r.needs_video_capture).count();
        let onedrive_warning = is_onedrive_path(&self.vault_paths.vault_root)
            || self.config.demos_paths.iter().any(|p| is_onedrive_path(p));

        let snap = DaemonSnapshot {
            app_mode: self.vault_paths.mode,
            config: self.config.clone(),
            replays,
            patch_eras,
            current_patch_era,
            presets,
            bookmarks_by_match,
            active_demos_folders: self.active_demos_folders.clone(),
            active_demos_count: self.active_demos_folders.len(),
            locked_demos_count: self.locked_demos_count,
            governor: self.governor.clone(),
            game_settings: self.game_settings.clone(),
            steam_update_status: self.steam_status.clone(),
            spool_pending_count: pending_spool_count(&self.vault_paths.spool_dir),
            vault_accessible: self.db.is_some(),
            onedrive_warning,
            pending_swaps_count: pending_swaps,
            has_undo_snapshot: has_undo,
            needs_video_capture_count,
        };
        let _ = self
            .event_tx
            .send(DaemonEvent::StateUpdated(Box::new(snap)));
    }
}

enum WakeReason {
    Command(DaemonCommand),
    FsEvent,
}

fn setup_fs_watchers(demos_paths: &[PathBuf], tx: Sender<()>) -> Vec<RecommendedWatcher> {
    let mut watchers = Vec::new();
    for dir in demos_paths {
        if !dir.is_dir() {
            continue;
        }
        let tx_clone = tx.clone();
        if let Ok(mut watcher) = notify::recommended_watcher(move |res: notify::Result<Event>| {
            if res.is_ok() {
                let _ = tx_clone.try_send(());
            }
        }) && watcher.watch(dir, RecursiveMode::Recursive).is_ok()
        {
            watchers.push(watcher);
        }
    }
    watchers
}

fn vault_has_on_disk_replays(vp: &VaultPaths) -> bool {
    let has_raw = std::fs::read_dir(vp.active_patch_dir())
        .ok()
        .map(|rd| rd.flatten().any(|e| e.path().is_dir()))
        .unwrap_or(false);
    let has_arch = std::fs::read_dir(vp.archived_patches_dir())
        .ok()
        .map(|rd| rd.flatten().any(|e| e.path().is_dir()))
        .unwrap_or(false);
    has_raw || has_arch
}
