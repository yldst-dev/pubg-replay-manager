use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use replay_core::{ReplayInfoDocument, is_short_session, parse_folder_name};
use replay_vault::{VaultDb, hash::hash_file_streaming};
use walkdir::WalkDir;

pub const DEFAULT_SETTLE_SECS: u64 = 5;
pub const DEFAULT_INCOMPLETE_CRASH_SECS: u64 = 30;
pub const LOCK_SATURATION_THRESHOLD: usize = 18;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FolderPhase {
    Detected {
        first_seen: Instant,
    },
    Recording {
        last_seen_live: Instant,
    },
    Settling {
        settled_since: Instant,
        file_count: usize,
        total_bytes: u64,
    },
    Staging,
    Verified {
        replayinfo_blake3: String,
        friendly_name: String,
        in_game_keep: bool,
    },
    IncompleteCandidate {
        stale_since: Instant,
        file_count: usize,
        total_bytes: u64,
    },
}

#[derive(Debug, Clone)]
pub enum WatcherAction {
    BackupCompleted {
        path: PathBuf,
        folder_name: String,
        is_short_or_arcade: bool,
    },
    BackupIncompleteCrash {
        path: PathBuf,
        folder_name: String,
    },
    SyncInGameMetadata {
        path: PathBuf,
        match_id: String,
        folder_name: String,
        friendly_name: String,
        in_game_keep: bool,
    },
    UnlockSaturatedKeep {
        path: PathBuf,
        folder_name: String,
    },
}

#[derive(Debug, Clone, Default)]
pub struct PollTickSummary {
    pub active_live_folders: Vec<String>,
    pub active_demos_folders: Vec<String>,
    pub locked_demos_count: usize,
    pub actions: Vec<WatcherAction>,
}

/// Per-folder parallel lifecycle state machine (Scenario 1, 3, 4, 5).
/// Independently tracks each match folder so an early-death match can settle (`Settling(5s)`)
/// simultaneously while a brand-new match starts `Recording`.
pub struct FolderWatcherFsm {
    states: HashMap<String, FolderPhase>,
    settle_duration: Duration,
    incomplete_crash_duration: Duration,
}

impl FolderWatcherFsm {
    pub fn new() -> Self {
        Self::with_durations(
            Duration::from_secs(DEFAULT_SETTLE_SECS),
            Duration::from_secs(DEFAULT_INCOMPLETE_CRASH_SECS),
        )
    }

    pub fn with_durations(settle_duration: Duration, incomplete_crash_duration: Duration) -> Self {
        Self {
            states: HashMap::new(),
            settle_duration,
            incomplete_crash_duration,
        }
    }

    pub fn phase(&self, folder_name: &str) -> Option<&FolderPhase> {
        self.states.get(folder_name)
    }

    pub fn mark_verified(
        &mut self,
        folder_name: &str,
        replayinfo_blake3: String,
        friendly_name: String,
        in_game_keep: bool,
    ) {
        self.states.insert(
            folder_name.to_string(),
            FolderPhase::Verified {
                replayinfo_blake3,
                friendly_name,
                in_game_keep,
            },
        );
    }

    pub fn reset_folder(&mut self, folder_name: &str) {
        self.states.remove(folder_name);
    }

    pub fn poll(
        &mut self,
        demos_dirs: &[PathBuf],
        db: Option<&VaultDb>,
        tsl_game_running: bool,
        short_session_threshold_ms: i64,
        now: Instant,
    ) -> PollTickSummary {
        let mut summary = PollTickSummary::default();
        let mut seen_folders = HashSet::new();
        let mut locked_candidates: Vec<(chrono::DateTime<chrono::Utc>, PathBuf, String)> =
            Vec::new();

        for demos_dir in demos_dirs {
            if !demos_dir.is_dir() {
                continue;
            }
            let Ok(entries) = fs::read_dir(demos_dir) else {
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
                if !seen_folders.insert(folder_name.clone()) {
                    continue;
                }
                summary.active_demos_folders.push(folder_name.clone());

                let ri_path = path.join("PUBG.replayinfo");
                let Ok(doc) = ReplayInfoDocument::from_file(&ri_path) else {
                    self.states
                        .entry(folder_name)
                        .or_insert(FolderPhase::Detected { first_seen: now });
                    continue;
                };

                if doc.info.is_keep {
                    summary.locked_demos_count += 1;
                    locked_candidates.push((doc.info.timestamp, path.clone(), folder_name.clone()));
                }

                if doc.info.is_live {
                    summary.active_live_folders.push(folder_name.clone());
                    self.handle_live_folder(
                        &path,
                        &folder_name,
                        tsl_game_running,
                        now,
                        &mut summary.actions,
                    );
                } else {
                    self.handle_finished_folder(
                        &path,
                        &ri_path,
                        &folder_name,
                        &doc,
                        db,
                        short_session_threshold_ms,
                        now,
                        &mut summary.actions,
                    );
                }
            }
        }

        // Remove folders that disappeared from Demos
        self.states.retain(|k, _| seen_folders.contains(k));

        // Lock saturation safeguard: if >= 18 locked replays exist in Demos, unlock the oldest
        // already-backed-up replays so PUBG never freezes new recordings at 20 locks!
        if summary.locked_demos_count >= LOCK_SATURATION_THRESHOLD {
            locked_candidates.sort_by_key(|(ts, _, _)| *ts);
            let target_unlocks = summary.locked_demos_count - (LOCK_SATURATION_THRESHOLD - 2);
            let mut unlocked = 0usize;
            for (_, path, folder_name) in locked_candidates {
                if unlocked >= target_unlocks {
                    break;
                }
                let backed_up = db
                    .and_then(|d| d.get_replay_by_folder(&folder_name).ok())
                    .flatten()
                    .is_some();
                if backed_up {
                    summary
                        .actions
                        .push(WatcherAction::UnlockSaturatedKeep { path, folder_name });
                    unlocked += 1;
                }
            }
        }

        summary.active_demos_folders.sort();
        summary
    }

    fn handle_live_folder(
        &mut self,
        path: &Path,
        folder_name: &str,
        tsl_game_running: bool,
        now: Instant,
        actions: &mut Vec<WatcherAction>,
    ) {
        if tsl_game_running {
            self.states.insert(
                folder_name.to_string(),
                FolderPhase::Recording {
                    last_seen_live: now,
                },
            );
            return;
        }

        // Scenario 4: TslGame.exe is NOT running while bIsLive == true -> crash/power-loss stuck replay!
        if matches!(
            self.states.get(folder_name),
            Some(FolderPhase::Verified { .. } | FolderPhase::Staging)
        ) {
            return;
        }

        let (file_count, total_bytes) = dir_size_signature(path);
        match self.states.get(folder_name).cloned() {
            Some(FolderPhase::IncompleteCandidate {
                stale_since,
                file_count: prev_count,
                total_bytes: prev_bytes,
            }) if prev_count == file_count && prev_bytes == total_bytes => {
                if now.duration_since(stale_since) >= self.incomplete_crash_duration {
                    self.states
                        .insert(folder_name.to_string(), FolderPhase::Staging);
                    actions.push(WatcherAction::BackupIncompleteCrash {
                        path: path.to_path_buf(),
                        folder_name: folder_name.to_string(),
                    });
                }
            }
            _ => {
                self.states.insert(
                    folder_name.to_string(),
                    FolderPhase::IncompleteCandidate {
                        stale_since: now,
                        file_count,
                        total_bytes,
                    },
                );
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_finished_folder(
        &mut self,
        path: &Path,
        ri_path: &Path,
        folder_name: &str,
        doc: &ReplayInfoDocument,
        db: Option<&VaultDb>,
        short_session_threshold_ms: i64,
        now: Instant,
        actions: &mut Vec<WatcherAction>,
    ) {
        // Check if already tracked in Vault DB
        let existing_in_db = db
            .and_then(|d| d.get_replay_by_folder(folder_name).ok())
            .flatten();

        if let Some(rec) = existing_in_db {
            let Ok((_, current_ri_hash)) = hash_file_streaming(ri_path) else {
                return;
            };
            match self.states.get(folder_name).cloned() {
                Some(FolderPhase::Verified {
                    replayinfo_blake3,
                    friendly_name,
                    in_game_keep,
                }) => {
                    // Scenario 5: In-game title edit or lock toggle detection!
                    if current_ri_hash != replayinfo_blake3
                        && (doc.info.friendly_name != friendly_name
                            || doc.info.is_keep != in_game_keep)
                    {
                        self.states.insert(
                            folder_name.to_string(),
                            FolderPhase::Verified {
                                replayinfo_blake3: current_ri_hash,
                                friendly_name: doc.info.friendly_name.clone(),
                                in_game_keep: doc.info.is_keep,
                            },
                        );
                        actions.push(WatcherAction::SyncInGameMetadata {
                            path: path.to_path_buf(),
                            match_id: rec.match_id,
                            folder_name: folder_name.to_string(),
                            friendly_name: doc.info.friendly_name.clone(),
                            in_game_keep: doc.info.is_keep,
                        });
                    }
                }
                _ => {
                    // Initial discovery of an already backed-up folder: check against DB metadata
                    let changed_vs_db = doc.info.friendly_name != rec.friendly_name
                        || doc.info.is_keep != rec.in_game_keep;
                    self.states.insert(
                        folder_name.to_string(),
                        FolderPhase::Verified {
                            replayinfo_blake3: current_ri_hash,
                            friendly_name: doc.info.friendly_name.clone(),
                            in_game_keep: doc.info.is_keep,
                        },
                    );
                    if changed_vs_db {
                        actions.push(WatcherAction::SyncInGameMetadata {
                            path: path.to_path_buf(),
                            match_id: rec.match_id,
                            folder_name: folder_name.to_string(),
                            friendly_name: doc.info.friendly_name.clone(),
                            in_game_keep: doc.info.is_keep,
                        });
                    }
                }
            }
            return;
        }

        // Not yet in Vault: settle for `settle_duration` (5s) with stable file counts & byte sizes
        if matches!(self.states.get(folder_name), Some(FolderPhase::Staging)) {
            return;
        }

        let (file_count, total_bytes) = dir_size_signature(path);
        match self.states.get(folder_name).cloned() {
            Some(FolderPhase::Settling {
                settled_since,
                file_count: prev_count,
                total_bytes: prev_bytes,
            }) if prev_count == file_count && prev_bytes == total_bytes => {
                if now.duration_since(settled_since) >= self.settle_duration {
                    let tokens = parse_folder_name(folder_name);
                    let short = doc.info.length_in_ms < short_session_threshold_ms
                        || is_short_session(doc.info.length_in_ms)
                        || tokens.is_arcade_or_custom;
                    self.states
                        .insert(folder_name.to_string(), FolderPhase::Staging);
                    actions.push(WatcherAction::BackupCompleted {
                        path: path.to_path_buf(),
                        folder_name: folder_name.to_string(),
                        is_short_or_arcade: short,
                    });
                }
            }
            _ => {
                self.states.insert(
                    folder_name.to_string(),
                    FolderPhase::Settling {
                        settled_since: now,
                        file_count,
                        total_bytes,
                    },
                );
            }
        }
    }
}

impl Default for FolderWatcherFsm {
    fn default() -> Self {
        Self::new()
    }
}

fn dir_size_signature(dir: &Path) -> (usize, u64) {
    let mut count = 0usize;
    let mut bytes = 0u64;
    for entry in WalkDir::new(dir).into_iter().flatten() {
        if entry.file_type().is_file() {
            count += 1;
            bytes += entry.metadata().map(|m| m.len()).unwrap_or(0);
        }
    }
    (count, bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use replay_core::{StringEncoding, encode_fstring};
    use tempfile::tempdir;

    fn write_replayinfo(dir: &Path, is_live: bool, friendly: &str, keep: bool) {
        fs::create_dir_all(dir).unwrap();
        let json = format!(
            r#"{{"LengthInMS":120000,"NetworkVersion":24313858,"Changelist":0,"FriendlyName":"{friendly}","Timestamp":1797880443622,"bIsLive":{is_live},"bIncomplete":false,"bShouldKeep":{keep},"Mode":"duo","RecordUserId":"u1","RecordUserNickName":"Tester","MapName":"Savage_Main","bAllDeadOrWin":true}}"#
        );
        let bytes = encode_fstring(&json, StringEncoding::Utf8, true, &[]).unwrap();
        fs::write(dir.join("PUBG.replayinfo"), bytes).unwrap();
        fs::write(dir.join("PUBG.demo"), b"demo-bytes").unwrap();
    }

    #[test]
    fn parallel_early_death_settling_and_new_match_recording() {
        let dir = tempdir().unwrap();
        let m1 = dir.path().join("match_early_death");
        let m2 = dir.path().join("match_new_queue");
        write_replayinfo(&m1, false, "m1", false);
        write_replayinfo(&m2, true, "m2", false);

        let mut fsm = FolderWatcherFsm::with_durations(
            Duration::from_millis(200),
            Duration::from_millis(500),
        );
        let t0 = Instant::now();
        let s1 = fsm.poll(&[dir.path().to_path_buf()], None, true, 60_000, t0);
        assert!(s1.actions.is_empty());
        assert!(matches!(
            fsm.phase("match_early_death"),
            Some(FolderPhase::Settling { .. })
        ));
        assert!(matches!(
            fsm.phase("match_new_queue"),
            Some(FolderPhase::Recording { .. })
        ));

        // After 250ms, match_early_death triggers BackupCompleted while match_new_queue remains Recording!
        let s2 = fsm.poll(
            &[dir.path().to_path_buf()],
            None,
            true,
            60_000,
            t0 + Duration::from_millis(250),
        );
        assert_eq!(s2.actions.len(), 1);
        assert!(matches!(
            &s2.actions[0],
            WatcherAction::BackupCompleted { folder_name, .. } if folder_name == "match_early_death"
        ));
        assert!(matches!(
            fsm.phase("match_new_queue"),
            Some(FolderPhase::Recording { .. })
        ));
    }

    #[test]
    fn crashed_live_replay_quarantines_after_30s_when_game_exited() {
        let dir = tempdir().unwrap();
        let m_crash = dir.path().join("match_crashed");
        write_replayinfo(&m_crash, true, "crashed", false);

        let mut fsm = FolderWatcherFsm::with_durations(
            Duration::from_millis(100),
            Duration::from_millis(300),
        );
        let t0 = Instant::now();
        // Game is NOT running -> enters IncompleteCandidate
        let s1 = fsm.poll(&[dir.path().to_path_buf()], None, false, 60_000, t0);
        assert!(s1.actions.is_empty());
        assert!(matches!(
            fsm.phase("match_crashed"),
            Some(FolderPhase::IncompleteCandidate { .. })
        ));

        let s2 = fsm.poll(
            &[dir.path().to_path_buf()],
            None,
            false,
            60_000,
            t0 + Duration::from_millis(350),
        );
        assert_eq!(s2.actions.len(), 1);
        assert!(matches!(
            &s2.actions[0],
            WatcherAction::BackupIncompleteCrash { folder_name, .. } if folder_name == "match_crashed"
        ));
    }
}
