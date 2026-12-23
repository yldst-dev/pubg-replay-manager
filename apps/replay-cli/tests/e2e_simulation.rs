use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::path::Path;
use std::time::{Duration, Instant};

use chrono::Utc;
use replay_core::{StringEncoding, encode_fstring};
use replay_daemon::{DaemonCommand, DaemonEvent, DaemonOptions, start_daemon};
use replay_vault::{AppConfig, AppMode, VaultDb, VaultPaths};
use tempfile::tempdir;

fn write_simulated_match(
    demos_dir: &Path,
    folder_name: &str,
    timestamp_ms: i64,
    is_live: bool,
) -> std::path::PathBuf {
    let dir = demos_dir.join(folder_name);
    fs::create_dir_all(dir.join("checkpoints")).unwrap();
    fs::create_dir_all(dir.join("data")).unwrap();
    fs::create_dir_all(dir.join("events")).unwrap();

    let json = format!(
        "{{\r\n\t\"LengthInMS\": 480000,\r\n\t\"NetworkVersion\": 24313858,\r\n\t\"Changelist\": 0,\r\n\t\"FriendlyName\": \"{folder_name}\",\r\n\t\"Timestamp\": {timestamp_ms},\r\n\t\"bIsLive\": {is_live},\r\n\t\"bIncomplete\": false,\r\n\t\"bShouldKeep\": false,\r\n\t\"GameVersion\": \"2612.1.2.7\",\r\n\t\"Mode\": \"squad\",\r\n\t\"RecordUserId\": \"sim_user\",\r\n\t\"RecordUserNickName\": \"SimPlayer\",\r\n\t\"MapName\": \"Savage_Main\",\r\n\t\"bAllDeadOrWin\": true\r\n}}"
    );
    let ri = encode_fstring(&json, StringEncoding::Utf8, true, &[]).unwrap();
    fs::write(dir.join("PUBG.replayinfo"), ri).unwrap();
    fs::write(dir.join("PUBG.demo"), vec![0x5Au8; 4096]).unwrap();
    fs::write(dir.join("PUBG.header"), b"HDR").unwrap();
    if !is_live {
        fs::write(dir.join("PUBG.final"), b"").unwrap();
    }
    dir
}

fn fast_daemon_options(ini_path: std::path::PathBuf) -> DaemonOptions {
    DaemonOptions {
        settle_duration: Duration::from_millis(120),
        incomplete_crash_duration: Duration::from_millis(250),
        tick_interval: Duration::from_millis(60),
        game_user_settings_ini: ini_path,
        enable_process_monitor: false,
        enable_steam_probe: false,
    }
}

fn wait_until<F: FnMut() -> bool>(timeout: Duration, mut pred: F) -> bool {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if pred() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(40));
    }
    pred()
}

/// E2E Scenario 1: Continuous 25-match recording while PUBG evicts oldest beyond 20 slots -> 0 matches lost!
#[test]
fn e2e_continuous_25_matches_zero_data_loss() {
    let tmp = tempdir().unwrap();
    let demos = tmp.path().join("Demos");
    let vault = tmp.path().join("Vault");
    let spool = tmp.path().join("Spool");
    fs::create_dir_all(&demos).unwrap();

    let vp = VaultPaths::for_custom_roots(vault.clone(), spool, AppMode::Installed);
    let cfg = AppConfig {
        vault_root: vault,
        demos_paths: vec![demos.clone()],
        auto_evict_short_sessions: false,
        ..AppConfig::default()
    };

    let mut handle = start_daemon(
        vp.clone(),
        cfg,
        fast_daemon_options(tmp.path().join("missing.ini")),
    );

    let base_ms = Utc::now().timestamp_millis();
    let mut created = Vec::new();
    let mut backed_up_names = HashSet::new();

    for i in 0..25usize {
        let name = format!(
            "match.bro.official.pc-2018-44.steam.squad.as.2026.12.22.10.sim{i:02}__USER__u1"
        );
        // Live recording starts
        write_simulated_match(&demos, &name, base_ms + (i as i64) * 1000, true);
        // Simulate PUBG's 20-slot eviction of oldest match once > 20 exist
        if created.len() >= 20 {
            let oldest: String = created.remove(0);
            let _ = fs::remove_dir_all(demos.join(&oldest));
        }
        created.push(name.clone());

        // Match ends -> bIsLive flips to false
        write_simulated_match(&demos, &name, base_ms + (i as i64) * 1000, false);

        // Wait for daemon to confirm backup of this match before next match rolls over
        let ok = wait_until(Duration::from_secs(5), || {
            while let Ok(ev) = handle.event_rx.try_recv() {
                if let DaemonEvent::BackupCompleted { folder_name, .. } = ev {
                    backed_up_names.insert(folder_name);
                }
            }
            backed_up_names.contains(&name)
        });
        assert!(ok, "match {name} should be backed up before next match");
    }

    handle.shutdown_and_join();

    let db = VaultDb::open(&vp.db_path()).unwrap();
    let all = db.list_replays().unwrap();
    assert_eq!(
        all.len(),
        25,
        "all 25 matches must survive 20-slot rollover"
    );
}

/// E2E Scenario 2: Early-death settling in parallel with immediately queued new live match!
#[test]
fn e2e_early_death_and_immediate_requeue_parallel() {
    let tmp = tempdir().unwrap();
    let demos = tmp.path().join("Demos");
    let vault = tmp.path().join("Vault");
    let spool = tmp.path().join("Spool");
    fs::create_dir_all(&demos).unwrap();

    let vp = VaultPaths::for_custom_roots(vault.clone(), spool, AppMode::Installed);
    let cfg = AppConfig {
        vault_root: vault,
        demos_paths: vec![demos.clone()],
        auto_evict_short_sessions: false,
        ..AppConfig::default()
    };

    let mut handle = start_daemon(
        vp.clone(),
        cfg,
        fast_daemon_options(tmp.path().join("missing.ini")),
    );
    let now_ms = Utc::now().timestamp_millis();

    let m1 = "match.bro.official.pc-2018-44.steam.duo.as.2026.12.22.11.early1__USER__u1";
    let m2 = "match.bro.official.pc-2018-44.steam.duo.as.2026.12.22.11.requeue2__USER__u1";

    // Match 1 ends while Match 2 is immediately live!
    write_simulated_match(&demos, m1, now_ms, false);
    write_simulated_match(&demos, m2, now_ms + 5000, true);

    let mut done = HashSet::new();
    let m1_ok = wait_until(Duration::from_secs(4), || {
        while let Ok(ev) = handle.event_rx.try_recv() {
            if let DaemonEvent::BackupCompleted { folder_name, .. } = ev {
                done.insert(folder_name);
            }
        }
        done.contains(m1)
    });
    assert!(
        m1_ok,
        "early-death match must back up while next match is live"
    );
    assert!(!done.contains(m2), "live match must not back up yet");

    // Now Match 2 ends
    write_simulated_match(&demos, m2, now_ms + 5000, false);
    let m2_ok = wait_until(Duration::from_secs(4), || {
        while let Ok(ev) = handle.event_rx.try_recv() {
            if let DaemonEvent::BackupCompleted { folder_name, .. } = ev {
                done.insert(folder_name);
            }
        }
        done.contains(m2)
    });
    assert!(m2_ok, "requeued match must back up once finished");
    handle.shutdown_and_join();
}

/// E2E Scenario 3: Disconnected external Vault triggers emergency local Spool, then auto-drains on reconnect!
#[test]
fn e2e_disconnected_vault_spools_and_merges_on_reconnect() {
    let tmp = tempdir().unwrap();
    let demos = tmp.path().join("Demos");
    // Simulate a disconnected external drive root by pointing vault under a missing parent mount
    let missing_mount = tmp.path().join("ExternalDriveMount");
    let vault = missing_mount.join("PUBGReplayVault");
    let spool = tmp.path().join("LocalSpool");
    fs::create_dir_all(&demos).unwrap();

    let vp = VaultPaths::for_custom_roots(vault.clone(), spool.clone(), AppMode::Installed);
    let cfg = AppConfig {
        vault_root: vault,
        demos_paths: vec![demos.clone()],
        auto_evict_short_sessions: false,
        ..AppConfig::default()
    };

    let mut handle = start_daemon(
        vp.clone(),
        cfg,
        fast_daemon_options(tmp.path().join("missing.ini")),
    );

    let m_sp = "match.bro.official.pc-2018-44.steam.solo.as.2026.12.22.12.spool1__USER__u1";
    write_simulated_match(&demos, m_sp, Utc::now().timestamp_millis(), false);

    let mut spooled = false;
    let ok = wait_until(Duration::from_secs(4), || {
        while let Ok(ev) = handle.event_rx.try_recv() {
            if let DaemonEvent::BackupCompleted {
                folder_name,
                via_spool,
                ..
            } = ev
                && folder_name == m_sp
                && via_spool
            {
                spooled = true;
            }
        }
        spooled
    });
    assert!(
        ok,
        "match must be backed up into local emergency spool while drive disconnected"
    );
    assert!(spool.join(m_sp).is_dir());

    // Now reconnect the external drive mount!
    fs::create_dir_all(&missing_mount).unwrap();

    let merged = wait_until(Duration::from_secs(5), || {
        vp.db_path().is_file()
            && VaultDb::open(&vp.db_path())
                .ok()
                .and_then(|db| db.get_replay(m_sp).ok().flatten())
                .is_some()
    });
    assert!(
        merged,
        "spooled match must automatically drain into primary Vault upon reconnect"
    );
    assert!(
        !spool.join(m_sp).exists(),
        "drained spool entry must be cleaned up"
    );
    handle.shutdown_and_join();
}

/// E2E Scenario 4: Swap requested while replay file is held open (watching in client) is deferred and auto-executes on close!
#[test]
fn e2e_swap_deferred_during_playback_and_runs_after_release() {
    let tmp = tempdir().unwrap();
    let demos = tmp.path().join("Demos");
    let vault = tmp.path().join("Vault");
    let spool = tmp.path().join("Spool");
    fs::create_dir_all(&demos).unwrap();

    let vp = VaultPaths::for_custom_roots(vault.clone(), spool, AppMode::Installed);
    vp.ensure_layout().unwrap();

    let now_ms = Utc::now().timestamp_millis();
    let m_active = "match.bro.official.pc-2018-44.steam.duo.as.2026.12.22.13.active1__USER__u1";
    let m_vault = "match.bro.official.pc-2018-44.steam.duo.as.2026.12.22.13.vault2__USER__u1";
    let d1 = write_simulated_match(&demos, m_active, now_ms - 5000, false);
    let d2 = write_simulated_match(&demos, m_vault, now_ms, false);

    {
        let mut db = VaultDb::open(&vp.db_path()).unwrap();
        replay_vault::backup_match_directory(&vp, &mut db, &d1, None, None).unwrap();
        replay_vault::backup_match_directory(&vp, &mut db, &d2, None, None).unwrap();
    }
    // Remove m_vault from Demos so only m_active is in Demos (cap=1 swap will evict m_active)
    fs::remove_dir_all(&d2).unwrap();

    let cfg = AppConfig {
        vault_root: vault,
        demos_paths: vec![demos.clone()],
        auto_evict_short_sessions: false,
        ..AppConfig::default()
    };
    let mut handle = start_daemon(vp, cfg, fast_daemon_options(tmp.path().join("missing.ini")));

    // Simulate TslGame.exe holding an open read handle on m_active/PUBG.demo during playback
    let open_playback_handle = OpenOptions::new()
        .read(true)
        .open(demos.join(m_active).join("PUBG.demo"))
        .unwrap();

    handle.send(DaemonCommand::ExecuteSwap {
        match_ids: vec![m_vault.to_string()],
        max_active_slots: 1,
        pinned_in_demos: HashSet::new(),
        allow_major_mismatch: false,
    });

    let mut deferred = false;
    let deferred_ok = wait_until(Duration::from_secs(4), || {
        while let Ok(ev) = handle.event_rx.try_recv() {
            if matches!(ev, DaemonEvent::SwapDeferred { .. }) {
                deferred = true;
            }
        }
        deferred
    });
    assert!(
        deferred_ok,
        "swap must defer while replay is open for playback"
    );
    assert!(demos.join(m_active).is_dir());
    assert!(!demos.join(m_vault).exists());

    // Close the playback handle -> pending swap queue must automatically execute!
    drop(open_playback_handle);

    let mut completed = false;
    let done_ok = wait_until(Duration::from_secs(5), || {
        while let Ok(ev) = handle.event_rx.try_recv() {
            if matches!(ev, DaemonEvent::SwapCompleted(_)) {
                completed = true;
            }
        }
        completed
    });
    assert!(
        done_ok,
        "deferred swap must execute automatically once playback ends"
    );
    assert!(demos.join(m_vault).is_dir());
    assert!(!demos.join(m_active).exists());

    handle.shutdown_and_join();
}
