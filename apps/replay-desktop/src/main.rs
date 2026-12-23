#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app_store;
mod theme;
mod tray;
mod views;

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::component::{Root, TitleBar};
use gpui_kit::*;
use replay_core::inspect_game_user_settings;
use replay_daemon::governor::GovernorState;
use replay_daemon::steam_probe::SteamUpdateStatus;
use replay_daemon::{
    DaemonCommand, DaemonEvent, DaemonOptions, DaemonSnapshot, IpcCommand, SingleInstanceOutcome,
    acquire_single_instance, start_daemon,
};
use replay_vault::{AppConfig, AppMode, VaultPaths, default_game_user_settings_ini};

use crate::app_store::AppStore;
use crate::tray::{TrayAction, TrayController};
use crate::views::MainAppView;

fn parse_launch_args() -> (bool, Option<PathBuf>) {
    let mut start_minimized = false;
    let mut import_pkg = None;
    for arg in std::env::args().skip(1) {
        if arg == "--minimized" || arg == "-m" {
            start_minimized = true;
        } else if arg.to_ascii_lowercase().ends_with(".pubgreplay") {
            let p = PathBuf::from(arg);
            if p.is_file() {
                import_pkg = Some(p);
            }
        }
    }
    (start_minimized, import_pkg)
}

fn empty_initial_snapshot(mode: AppMode, config: AppConfig) -> DaemonSnapshot {
    DaemonSnapshot {
        app_mode: mode,
        config,
        replays: Vec::new(),
        patch_eras: Vec::new(),
        current_patch_era: None,
        presets: Vec::new(),
        bookmarks_by_match: HashMap::new(),
        active_demos_folders: Vec::new(),
        active_demos_count: 0,
        locked_demos_count: 0,
        governor: GovernorState::default(),
        game_settings: inspect_game_user_settings(&default_game_user_settings_ini()),
        steam_update_status: SteamUpdateStatus::Unknown,
        spool_pending_count: 0,
        vault_accessible: true,
        onedrive_warning: false,
        pending_swaps_count: 0,
        has_undo_snapshot: false,
        needs_video_capture_count: 0,
    }
}

fn open_or_focus_main_window(
    store: &Entity<AppStore>,
    active_window: &Rc<RefCell<Option<AnyWindowHandle>>>,
    cx: &mut App,
) {
    if let Some(handle) = *active_window.borrow() {
        let activated = handle.update(cx, |_, window, _| {
            window.activate_window();
        });
        if activated.is_ok() {
            return;
        }
        *active_window.borrow_mut() = None;
    }

    let bounds = Bounds::centered(None, size(px(1420.0), px(880.0)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions {
            title: Some("PUBG 리플레이 매니저".into()),
            ..TitleBar::title_bar_options()
        }),
        ..TitleBar::window_options()
    };

    let store_clone = store.clone();
    let active_win_ref = active_window.clone();
    let open_task = cx.open_window(options, move |window, cx| {
        let view = cx.new(|cx| MainAppView::new(store_clone, window, cx));
        cx.new(|cx| Root::new(view, window, cx))
    });
    cx.spawn(async move |cx: &mut AsyncApp| {
        if let Ok(handle) = open_task.await {
            *active_win_ref.borrow_mut() = Some(handle.into());
            cx.update(|cx| {
                let _ = handle.update(cx, |_, window, _| {
                    window.activate_window();
                });
            });
        }
    })
    .detach();
}

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let (cli_minimized, cli_import_pkg) = parse_launch_args();

    // Scenario 18: Single-instance guard via Windows Named Mutex + interprocess local socket
    let initial_ipc = cli_import_pkg
        .clone()
        .map(IpcCommand::ImportPackage)
        .or(Some(IpcCommand::FocusMainWindow));
    let single_guard = match acquire_single_instance(initial_ipc) {
        SingleInstanceOutcome::Primary(guard) => guard,
        SingleInstanceOutcome::NotifiedExisting => {
            return;
        }
    };

    let (vault_paths, config) = match VaultPaths::detect() {
        Ok(pair) => pair,
        Err(e) => {
            tracing::error!("Failed to initialize VaultPaths: {e}");
            return;
        }
    };
    let start_minimized = cli_minimized || config.start_minimized;

    let daemon_handle = start_daemon(
        vault_paths.clone(),
        config.clone(),
        DaemonOptions::default(),
    );
    if let Some(pkg) = cli_import_pkg {
        daemon_handle.send(DaemonCommand::ImportPackage { package_path: pkg });
    }

    let tray = TrayController::spawn();
    let initial_snapshot = empty_initial_snapshot(vault_paths.mode, config);

    let daemon_cell = Rc::new(RefCell::new(Some(daemon_handle)));
    let tray_cell = Rc::new(RefCell::new(Some(tray)));
    let guard_cell = Rc::new(RefCell::new(Some(single_guard)));

    // Section 7.1: Explicit quit mode allows closing the GPUI window (releasing D3D11/VRAM to 0MB)
    // while keeping the background daemon and native Windows system tray alive.
    gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .with_quit_mode(QuitMode::Explicit)
        .run(move |cx: &mut App| {
            gpui_kit::init(cx);
            crate::theme::apply_adobe_theme(cx);

            let (cmd_tx, event_rx) = {
                let guard = daemon_cell.borrow();
                let dh = guard.as_ref().expect("daemon initialized");
                (dh.cmd_tx.clone(), dh.event_rx.clone())
            };
            let tray_rx = {
                let guard = tray_cell.borrow();
                guard.as_ref().expect("tray initialized").action_rx.clone()
            };
            let ipc_rx = {
                let guard = guard_cell.borrow();
                guard
                    .as_ref()
                    .expect("single instance guard")
                    .ipc_rx
                    .clone()
            };

            let store = cx.new(|_| AppStore::new(initial_snapshot, Some(cmd_tx)));
            let active_window: Rc<RefCell<Option<AnyWindowHandle>>> = Rc::new(RefCell::new(None));

            if !start_minimized {
                open_or_focus_main_window(&store, &active_window, cx);
            }

            // Foreground async bridge polling daemon, tray, and single-instance IPC channels
            // without ever executing disk or SQLite work on the UI thread (Section 7.2).
            let store_loop = store.clone();
            let win_loop = active_window.clone();
            let daemon_quit = daemon_cell.clone();
            let tray_loop = tray_cell.clone();
            let guard_keepalive = guard_cell.clone();

            cx.spawn(async move |cx: &mut AsyncApp| {
                let _keep_guard = guard_keepalive;
                loop {
                    // Drain daemon events
                    let mut got_daemon_events = Vec::new();
                    while let Ok(ev) = event_rx.try_recv() {
                        got_daemon_events.push(ev);
                    }
                    if !got_daemon_events.is_empty() {
                        cx.update(|cx| {
                            store_loop.update(cx, |store, cx| {
                                for ev in got_daemon_events {
                                    if let DaemonEvent::StateUpdated(ref snap) = ev {
                                        let tooltip = format!(
                                            "PUBG 리플레이 매니저 · {}/20 슬롯 · 백업 {}경기",
                                            snap.active_demos_count,
                                            snap.replays.len()
                                        );
                                        let status = format!(
                                            "상태: {} · {}/20칸",
                                            if snap.governor.tsl_game_running {
                                                "PUBG 실행 중"
                                            } else {
                                                "감시 중"
                                            },
                                            snap.active_demos_count
                                        );
                                        if let Some(t) = tray_loop.borrow().as_ref() {
                                            t.update_status(tooltip, status);
                                        }
                                    }
                                    store.apply_daemon_event(ev);
                                }
                                cx.notify();
                            });
                        });
                    }

                    // Drain IPC commands from duplicate launch attempts
                    while let Ok(ipc_cmd) = ipc_rx.try_recv() {
                        cx.update(|cx| match ipc_cmd {
                            IpcCommand::FocusMainWindow => {
                                open_or_focus_main_window(&store_loop, &win_loop, cx);
                            }
                            IpcCommand::ImportPackage(package_path) => {
                                open_or_focus_main_window(&store_loop, &win_loop, cx);
                                store_loop.update(cx, |s, cx| {
                                    s.send_cmd(DaemonCommand::ImportPackage { package_path });
                                    cx.notify();
                                });
                            }
                        });
                    }

                    // Drain tray actions
                    let mut should_quit = false;
                    while let Ok(action) = tray_rx.try_recv() {
                        match action {
                            TrayAction::OpenWindow => {
                                cx.update(|cx| {
                                    open_or_focus_main_window(&store_loop, &win_loop, cx);
                                });
                            }
                            TrayAction::ScanNow => {
                                cx.update(|cx| {
                                    store_loop
                                        .update(cx, |s, _| s.send_cmd(DaemonCommand::ScanNow));
                                });
                            }
                            TrayAction::UndoSwap => {
                                cx.update(|cx| {
                                    store_loop
                                        .update(cx, |s, _| s.send_cmd(DaemonCommand::UndoLastSwap));
                                });
                            }
                            TrayAction::Quit => {
                                should_quit = true;
                                break;
                            }
                        }
                    }

                    if should_quit {
                        // Wait for any active backup transaction to commit cleanly before exiting
                        if let Some(mut dh) = daemon_quit.borrow_mut().take() {
                            dh.shutdown_and_join();
                        }
                        if let Some(mut tr) = tray_loop.borrow_mut().take() {
                            tr.shutdown();
                        }
                        cx.update(|cx| cx.quit());
                        break;
                    }

                    // Smoothly tick toast auto-dismiss timer & fade-out animation
                    let toast_fading = cx.update(|cx| {
                        store_loop.update(cx, |store, cx| {
                            let (needs_redraw, fading) = store.tick_toasts(Instant::now());
                            if needs_redraw {
                                cx.notify();
                            }
                            fading
                        })
                    });

                    let poll_ms = if toast_fading { 16 } else { 50 };
                    cx.background_executor()
                        .timer(Duration::from_millis(poll_ms))
                        .await;
                }
            })
            .detach();
        });
}

#[cfg(test)]
mod ui_tests {
    use std::collections::HashMap;
    use std::path::PathBuf;

    use chrono::Utc;
    use gpui_kit::component::Root;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{AppContext, TestAppContext};
    use replay_core::{
        GameReplaySettingsStatus, IntegrityStatus, PatchSignature, ReplayRecord, StorageState,
    };
    use replay_daemon::governor::GovernorState;
    use replay_daemon::steam_probe::SteamUpdateStatus;
    use replay_daemon::{DaemonEvent, DaemonSnapshot};
    use replay_vault::{AppConfig, AppMode, PatchEraRow};

    use crate::app_store::AppStore;
    use crate::views::MainAppView;

    fn make_record(
        id: &str,
        net_ver: u32,
        era_id: i64,
        map_code: &str,
        in_demos: bool,
        pinned: bool,
        needs_video: bool,
    ) -> ReplayRecord {
        ReplayRecord {
            match_id: id.to_string(),
            folder_name: id.to_string(),
            patch_era_id: era_id,
            patch_signature: PatchSignature::with_game_version(
                net_ver,
                0,
                Some("2612.1.2.7".into()),
            ),
            platform_tag: "steam".to_string(),
            record_user_id: "uid_main".to_string(),
            record_user_nick: "YLDSTCHAN".to_string(),
            map_code: map_code.to_string(),
            game_mode: "duo".to_string(),
            recorded_at: Utc::now(),
            duration_ms: 900_000,
            all_dead_or_win: true,
            in_game_keep: false,
            friendly_name: id.to_string(),
            rank: Some(1),
            kills: Some(7),
            headshots: Some(3),
            damage: Some(850.0),
            teammates: Vec::new(),
            combat_events: Vec::new(),
            storage_state: StorageState::RawDirectory,
            integrity_status: IntegrityStatus::Verified,
            vault_rel_path: format!("active_patch/net_{net_ver}_cl_0/{id}"),
            total_bytes: 32 * 1024 * 1024,
            tree_blake3: "abc123".to_string(),
            is_pinned: pinned,
            needs_video_capture: needs_video,
            user_title: String::new(),
            user_note: String::new(),
            tags: Vec::new(),
            backed_up_at: Utc::now(),
            is_in_active_demos: in_demos,
        }
    }

    fn sample_snapshot(replay_disabled_warn: bool, onedrive_warn: bool) -> DaemonSnapshot {
        let cur_era = PatchEraRow {
            id: 2,
            network_version: 24313858,
            changelist: 0,
            game_version: Some("2612.1.2.7".into()),
            steam_build_id: Some("27400265".into()),
            user_label: None,
            first_seen_at: Utc::now(),
            last_seen_at: Utc::now(),
            is_current: true,
        };
        let old_era = PatchEraRow {
            id: 1,
            network_version: 24000000,
            changelist: 0,
            game_version: Some("2611.0.0.1".into()),
            steam_build_id: None,
            user_label: None,
            first_seen_at: Utc::now(),
            last_seen_at: Utc::now(),
            is_current: false,
        };
        let replays = vec![
            make_record("m_active_1", 24313858, 2, "Baltic_Main", true, false, false),
            make_record("m_vault_2", 24313858, 2, "Savage_Main", false, true, true),
            make_record("m_vault_3", 24313858, 2, "Desert_Main", false, false, false),
            make_record("m_old_4", 24000000, 1, "Tiger_Main", false, false, false),
        ];
        DaemonSnapshot {
            app_mode: AppMode::Installed,
            config: AppConfig::default(),
            replays,
            patch_eras: vec![cur_era.clone(), old_era],
            current_patch_era: Some(cur_era),
            presets: Vec::new(),
            bookmarks_by_match: HashMap::new(),
            active_demos_folders: vec!["m_active_1".into()],
            active_demos_count: 1,
            locked_demos_count: 0,
            governor: GovernorState::default(),
            game_settings: GameReplaySettingsStatus {
                ini_path: PathBuf::from("GameUserSettings.ini"),
                exists: true,
                replay_enabled: Some(!replay_disabled_warn),
                killcam_enabled: Some(true),
            },
            steam_update_status: SteamUpdateStatus::NewClientUpdateDetected {
                previous_build_id: Some("27400265".into()),
                new_build_id: "27500000".into(),
            },
            spool_pending_count: 0,
            vault_accessible: true,
            onedrive_warning: onedrive_warn,
            pending_swaps_count: 0,
            has_undo_snapshot: true,
            needs_video_capture_count: 1,
        }
    }

    #[gpui_kit::test]
    fn headless_ui_filters_multiselect_swap_plan_and_warning_banners(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::apply_adobe_theme(cx);
        });

        let store = cx.new(|_| AppStore::new(sample_snapshot(true, true), None));
        let store_for_win = store.clone();
        let window = cx.add_window(|window, cx| {
            let view = cx.new(|cx| MainAppView::new(store_for_win, window, cx));
            Root::new(view, window, cx)
        });

        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);

            // 1. Verify warning banners and Adobe bottom status bar
            assert!(window.try_find("warning-replay-disabled").is_some());
            assert!(window.try_find("warning-onedrive").is_some());
            assert!(window.try_find("warning-steam-update").is_some());
            assert!(window.try_find("bottom-status-bar").is_some());

            // 2. Default filter is CurrentPatchCompatible -> 3 matches (m_old_4 excluded)
            assert_eq!(store.read(cx).filtered_replays().len(), 3);

            // Center segmented quick tab `인게임` filters down to 1 active Demos match (m_active_1)
            window.click("seg-ingame", cx);
            assert_eq!(store.read(cx).filtered_replays().len(), 1);
            assert_eq!(store.read(cx).filtered_replays()[0].match_id, "m_active_1");
            window.click("seg-all", cx);
            assert_eq!(store.read(cx).filtered_replays().len(), 3);

            // Click "녹화 대기" sidebar filter -> 1 match (m_vault_2)
            window.click("filter-video", cx);
            assert_eq!(store.read(cx).filtered_replays().len(), 1);
            assert_eq!(store.read(cx).filtered_replays()[0].match_id, "m_vault_2");

            // Click "보관함" (OldPatchArchive) -> 1 match (m_old_4)
            window.click("filter-old-archive", cx);
            assert_eq!(store.read(cx).filtered_replays().len(), 1);
            assert_eq!(store.read(cx).filtered_replays()[0].match_id, "m_old_4");

            // Back to "현재 패치" -> select 2 vault matches and open Swap Drawer
            window.click("filter-current", cx);
            store.update(cx, |s, cx| {
                s.toggle_select("m_vault_2");
                s.toggle_select("m_vault_3");
                cx.notify();
            });
            window.render_frame(cx);

            window.click("btn-open-swap", cx);
            assert!(window.try_find("swap-drawer").is_some());
            let plan = store
                .read(cx)
                .swap_preview
                .clone()
                .expect("swap preview computed");
            assert_eq!(plan.to_restore_into_demos.len(), 2);
            assert_eq!(plan.resulting_active_count, 3);
            assert_eq!(plan.free_recording_slots, 17);

            // Confirm swap dispatches ExecuteSwap command
            window.click("btn-confirm-swap", cx);
            assert!(
                store
                    .read(cx)
                    .last_dispatched_commands
                    .iter()
                    .any(|c| c.contains("ExecuteSwap"))
            );
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn headless_ui_inspector_toggles_and_settings_modal(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::apply_adobe_theme(cx);
        });

        let store = cx.new(|_| AppStore::new(sample_snapshot(false, false), None));
        let store_for_win = store.clone();
        let window = cx.add_window(|window, cx| {
            let view = cx.new(|cx| MainAppView::new(store_for_win, window, cx));
            Root::new(view, window, cx)
        });

        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);

            // Warning banners should NOT appear when replay is enabled and not in OneDrive
            assert!(window.try_find("warning-replay-disabled").is_none());
            assert!(window.try_find("warning-onedrive").is_none());

            // Toggle Pin and NeedsVideoCapture on the focused replay
            assert!(!store.read(cx).focused_replay().unwrap().is_pinned);
            window.click("btn-toggle-pin", cx);
            assert!(store.read(cx).focused_replay().unwrap().is_pinned);

            assert!(!store.read(cx).focused_replay().unwrap().needs_video_capture);
            window.click("btn-toggle-video", cx);
            assert!(store.read(cx).focused_replay().unwrap().needs_video_capture);

            // Switch Inspector tab to Timeline and verify bookmark add button appears
            window.click("inspector-tab-timeline", cx);
            assert!(window.try_find("btn-add-bookmark").is_some());
            window.click("inspector-tab-props", cx);

            // Open account dropdown overlay and select account option
            assert!(window.try_find("account-dropdown-menu").is_none());
            window.click("btn-account-dropdown", cx);
            assert!(window.try_find("account-dropdown-menu").is_some());
            window.click("account-filter-all", cx);
            assert!(window.try_find("account-dropdown-menu").is_none());

            // Open Settings Modal
            assert!(window.try_find("settings-modal").is_none());
            window.click("btn-open-settings", cx);
            assert!(window.try_find("settings-modal").is_some());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn headless_ui_deleted_recovery_scan_and_recover_dispatch(cx: &mut TestAppContext) {
        use replay_vault::{
            DeletedReplayCandidate, RecoveryGrade, RecoveryScanReport, RecoverySourceKind,
        };

        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::apply_adobe_theme(cx);
        });

        let store = cx.new(|_| AppStore::new(sample_snapshot(false, false), None));
        let store_for_win = store.clone();
        let window = cx.add_window(|window, cx| {
            let view = cx.new(|cx| MainAppView::new(store_for_win, window, cx));
            Root::new(view, window, cx)
        });

        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);

            // Navigate to Deleted Replay Recovery view via Adobe bottom status bar shortcut
            window.click("btn-status-recovery", cx);
            assert!(window.try_find("recovery-view").is_some());

            // Switch back via panel tab and return via panel tab
            window.click("tab-switch-matches", cx);
            assert!(window.try_find("match-table-container").is_some());
            window.click("tab-switch-recovery", cx);
            assert!(window.try_find("recovery-view").is_some());

            // Click Scan button -> dispatches ScanDeletedReplays
            window.click("btn-start-recovery-scan", cx);
            assert!(
                store
                    .read(cx)
                    .last_dispatched_commands
                    .iter()
                    .any(|c| c.contains("ScanDeletedReplays"))
            );

            // Inject a scan result with a recoverable NTFS MFT candidate
            store.update(cx, |s, cx| {
                s.apply_daemon_event(DaemonEvent::RecoveryScanCompleted(RecoveryScanReport {
                    candidates: vec![DeletedReplayCandidate {
                        candidate_id: "ntfs:99999".into(),
                        folder_name: "match.bro.official.pc-2018-44.steam.duo.as.2026.12.20.deleted__USER__u1".into(),
                        source_kind: RecoverySourceKind::NtfsMft,
                        source_path: None,
                        volume_device: Some("\\\\.\\C:".into()),
                        grade: RecoveryGrade::Excellent,
                        intact_percent: 100.0,
                        has_replayinfo: true,
                        has_demo: true,
                        file_count: 42,
                        total_bytes: 28 * 1024 * 1024,
                        already_in_vault: false,
                        already_in_demos: false,
                        map_code: Some("Baltic_Main".into()),
                        map_display: "에란겔".into(),
                        game_mode: Some("duo".into()),
                        record_user_nick: Some("YLDSTCHAN".into()),
                        duration_ms: Some(1_100_000),
                        recorded_at: Some(Utc::now()),
                        patch_signature: None,
                        files: Vec::new(),
                    }],
                    mft_scanned_records: 500_000,
                    requires_admin_for_ntfs: false,
                    same_drive_warning: true,
                    warning_message: None,
                }));
                cx.notify();
            });
            window.render_frame(cx);

            // Select candidate and click recover -> dispatches RecoverDeletedReplays
            store.update(cx, |s, cx| {
                s.toggle_recovery_select("ntfs:99999");
                cx.notify();
            });
            window.render_frame(cx);

            window.click("btn-recover-selected", cx);
            assert!(store.read(cx).recovery_in_progress);
            assert!(window.try_find("recovery-progress-banner").is_some());
            assert!(
                store
                    .read(cx)
                    .last_dispatched_commands
                    .iter()
                    .any(|c| c.contains("RecoverDeletedReplays"))
            );

            // Recovery completion clears spinner state cleanly
            store.update(cx, |s, cx| {
                s.apply_daemon_event(DaemonEvent::RecoveryCompleted(
                    replay_vault::RecoveryBatchReport {
                        recovered_count: 1,
                        ..Default::default()
                    },
                ));
                cx.notify();
            });
            window.render_frame(cx);
            assert!(!store.read(cx).recovery_in_progress);
            assert!(window.try_find("recovery-progress-banner").is_none());

            // Verify toast smooth fade-out curve and auto-expiry pruning
            store.update(cx, |s, _| {
                s.push_toast(
                    replay_daemon::ToastLevel::Success,
                    "삭제 경기 복구 완료",
                    "성공 1건, 실패 0건",
                );
                let created = s.toasts[0].created_at;
                let lifetime = s.toasts[0].lifetime;
                assert_eq!(s.toasts[0].opacity(created), 1.0);
                let mid_fade = created + lifetime - std::time::Duration::from_millis(250);
                let fade_alpha = s.toasts[0].opacity(mid_fade);
                assert!(fade_alpha > 0.0 && fade_alpha < 1.0);
                let (pruned, fading) = s.tick_toasts(created + lifetime);
                assert!(pruned);
                assert!(!fading);
                assert!(s.toasts.is_empty());
            });
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn headless_ui_zero_kill_cleanup_protects_favorites_and_dispatches(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::apply_adobe_theme(cx);
        });

        let mut snap = sample_snapshot(false, false);
        let mut zero_normal =
            make_record("m_zero_del", 24313858, 2, "Savage_Main", true, false, false);
        zero_normal.kills = Some(0);
        let mut zero_pinned =
            make_record("m_zero_pin", 24313858, 2, "Baltic_Main", false, true, false);
        zero_pinned.kills = Some(0);
        snap.replays.push(zero_normal);
        snap.replays.push(zero_pinned);

        let store = cx.new(|_| AppStore::new(snap, None));
        let store_for_win = store.clone();
        let window = cx.add_window(|window, cx| {
            let view = cx.new(|cx| MainAppView::new(store_for_win, window, cx));
            Root::new(view, window, cx)
        });

        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);

            assert_eq!(store.read(cx).deletable_zero_kill_replays().len(), 1);
            assert_eq!(store.read(cx).protected_zero_kill_count(), 1);

            window.click("btn-delete-zero-kill", cx);
            assert!(window.try_find("zero-kill-confirm-modal").is_some());

            window.click("btn-zero-kill-confirm", cx);
            assert!(window.try_find("zero-kill-confirm-modal").is_none());
            let dispatched = store.read(cx).last_dispatched_commands.join("\n");
            assert!(dispatched.contains("DeleteZeroKillReplays"));
            assert!(dispatched.contains("m_zero_del"));
            assert!(!dispatched.contains("m_zero_pin"));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn headless_ui_shift_and_ctrl_multiselect_for_matches_and_recovery(cx: &mut TestAppContext) {
        use replay_vault::{
            DeletedReplayCandidate, RecoveryGrade, RecoveryScanReport, RecoverySourceKind,
        };

        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::apply_adobe_theme(cx);
        });

        let mut snap = sample_snapshot(false, false);
        snap.replays.push(make_record(
            "m_vault_4",
            24313858,
            2,
            "Miramar_Main",
            false,
            false,
            false,
        ));
        let store = cx.new(|_| AppStore::new(snap, None));

        // 1. Match table: Plain row click toggles selection on/off; Shift+Click selects contiguous range
        store.update(cx, |s, _| {
            s.handle_match_row_click("m_active_1", false, false);
            assert_eq!(s.selected_match_ids.len(), 1);
            assert!(s.selected_match_ids.contains("m_active_1"));

            // Clicking the same row again deselects it
            s.handle_match_row_click("m_active_1", false, false);
            assert!(s.selected_match_ids.is_empty());

            // Select m_active_1 then Shift+Click m_vault_3 -> selects contiguous range [0..=2]
            s.handle_match_row_click("m_active_1", false, false);
            s.handle_match_row_click("m_vault_3", true, false);
            assert_eq!(s.selected_match_ids.len(), 3);
            assert!(s.selected_match_ids.contains("m_active_1"));
            assert!(s.selected_match_ids.contains("m_vault_2"));
            assert!(s.selected_match_ids.contains("m_vault_3"));

            // Ctrl+Click toggles m_vault_2 off and m_vault_4 on
            s.handle_match_row_click("m_vault_2", false, true);
            assert!(!s.selected_match_ids.contains("m_vault_2"));
            s.handle_match_row_click("m_vault_4", false, true);
            assert!(s.selected_match_ids.contains("m_vault_4"));
            assert_eq!(s.selected_match_ids.len(), 3);
        });

        // 2. Deleted Recovery table: Plain click r0 -> Shift+Click r2 selects [r0, r1, r2], Ctrl+Click r1 toggles off
        let mk_cand = |id: &str| DeletedReplayCandidate {
            candidate_id: id.into(),
            folder_name: format!("match.{id}"),
            source_kind: RecoverySourceKind::ShadowCopy,
            source_path: None,
            volume_device: None,
            grade: RecoveryGrade::Excellent,
            intact_percent: 100.0,
            has_replayinfo: true,
            has_demo: true,
            file_count: 10,
            total_bytes: 10 * 1024 * 1024,
            already_in_vault: false,
            already_in_demos: false,
            map_code: Some("Baltic_Main".into()),
            map_display: "에란겔".into(),
            game_mode: Some("squad".into()),
            record_user_nick: Some("YLDSTCHAN".into()),
            duration_ms: Some(900_000),
            recorded_at: Some(Utc::now()),
            patch_signature: None,
            files: Vec::new(),
        };

        store.update(cx, |s, _| {
            s.apply_daemon_event(DaemonEvent::RecoveryScanCompleted(RecoveryScanReport {
                candidates: vec![mk_cand("r0"), mk_cand("r1"), mk_cand("r2"), mk_cand("r3")],
                ..RecoveryScanReport::default()
            }));
            s.handle_recovery_row_click("r0", false, false);
            assert_eq!(s.selected_recovery_ids.len(), 1);

            s.handle_recovery_row_click("r2", true, false);
            assert_eq!(s.selected_recovery_ids.len(), 3);
            assert!(s.selected_recovery_ids.contains("r0"));
            assert!(s.selected_recovery_ids.contains("r1"));
            assert!(s.selected_recovery_ids.contains("r2"));

            s.handle_recovery_row_click("r1", false, true);
            assert!(!s.selected_recovery_ids.contains("r1"));
            s.handle_recovery_row_click("r3", false, true);
            assert!(s.selected_recovery_ids.contains("r3"));
            assert_eq!(s.selected_recovery_ids.len(), 3);
        });
    }

    #[gpui_kit::test]
    fn headless_ui_right_click_context_menu_and_batch_delete(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::apply_adobe_theme(cx);
        });

        let store = cx.new(|_| AppStore::new(sample_snapshot(false, false), None));
        let store_for_win = store.clone();
        let window = cx.add_window(|window, cx| {
            let view = cx.new(|cx| MainAppView::new(store_for_win, window, cx));
            Root::new(view, window, cx)
        });

        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);

            // Multi-select 2 matches and open right-click context menu on one of them
            store.update(cx, |s, cx| {
                s.handle_match_row_click("m_active_1", false, false);
                s.handle_match_row_click("m_vault_2", false, true);
                s.open_match_context_menu("m_vault_2", 320.0, 200.0);
                cx.notify();
            });
            window.render_frame(cx);

            // Context menu targets both selected matches
            assert!(window.try_find("row-context-menu").is_some());
            assert_eq!(
                store
                    .read(cx)
                    .context_menu
                    .as_ref()
                    .unwrap()
                    .target_match_ids
                    .len(),
                2
            );

            // Click batch pin from context menu -> pins both
            window.click("ctx-menu-pin", cx);
            assert!(window.try_find("row-context-menu").is_none());
            assert!(
                store
                    .read(cx)
                    .snapshot
                    .replays
                    .iter()
                    .find(|r| r.match_id == "m_active_1")
                    .unwrap()
                    .is_pinned
            );

            // Reopen context menu on multi-selection and click Delete -> opens batch confirm modal
            store.update(cx, |s, cx| {
                s.open_match_context_menu("m_active_1", 320.0, 200.0);
                cx.notify();
            });
            window.render_frame(cx);
            window.click("ctx-menu-delete", cx);
            assert!(window.try_find("batch-delete-confirm-modal").is_some());

            // Confirm batch delete -> dispatches DeleteReplaysBatch for both selected matches
            window.click("btn-batch-del-confirm", cx);
            assert!(window.try_find("batch-delete-confirm-modal").is_none());
            let dispatched = store.read(cx).last_dispatched_commands.join("\n");
            assert!(dispatched.contains("DeleteReplaysBatch"));
            assert!(dispatched.contains("m_active_1"));
            assert!(dispatched.contains("m_vault_2"));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn headless_ui_inspector_multi_select_batch_actions_and_pretendard_theme(
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::apply_adobe_theme(cx);
            assert_eq!(
                gpui_kit::component::Theme::global(cx).font_family.as_ref(),
                crate::theme::APP_FONT_FAMILY
            );
        });

        let store = cx.new(|_| AppStore::new(sample_snapshot(false, false), None));
        let store_for_win = store.clone();
        let window = cx.add_window(|window, cx| {
            let view = cx.new(|cx| MainAppView::new(store_for_win, window, cx));
            Root::new(view, window, cx)
        });

        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);

            // Select 2 matches -> right inspector switches to multi-selection batch actions
            store.update(cx, |s, cx| {
                s.handle_match_row_click("m_active_1", false, false);
                s.handle_match_row_click("m_vault_3", false, false);
                cx.notify();
            });
            window.render_frame(cx);

            assert!(window.try_find("inspector-multi-actions").is_some());

            // Batch Pin via right Inspector applies to BOTH selected matches
            window.click("btn-toggle-pin", cx);
            let s = store.read(cx);
            assert!(
                s.snapshot
                    .replays
                    .iter()
                    .find(|r| r.match_id == "m_active_1")
                    .unwrap()
                    .is_pinned
            );
            assert!(
                s.snapshot
                    .replays
                    .iter()
                    .find(|r| r.match_id == "m_vault_3")
                    .unwrap()
                    .is_pinned
            );

            // Batch Delete via right Inspector opens batch confirm modal for both selected matches
            window.click("btn-inspector-delete", cx);
            assert!(window.try_find("batch-delete-confirm-modal").is_some());
        })
        .unwrap();
    }
}
