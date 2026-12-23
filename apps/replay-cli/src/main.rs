use std::collections::HashSet;
use std::path::PathBuf;

use clap::{Parser, Subcommand};
use replay_core::{
    PatchCompatibility, evaluate_patch_compatibility, inspect_game_user_settings, map_display_name,
};
use replay_daemon::steam_probe::{evaluate_steam_update, probe_steam_pubg_build};
use replay_daemon::{DaemonEvent, DaemonOptions, start_daemon};
use replay_vault::restore_tx::preview_slot_swap;
use replay_vault::spool::pending_spool_count;
use replay_vault::{
    AppConfig, AppMode, RecoveryGrade, VaultDb, VaultError, VaultPaths, backup_match_directory,
    compress_replay_to_archive, create_repaired_copy, default_game_user_settings_ini,
    drain_spool_into_vault, execute_slot_swap, export_pubgreplay_package,
    import_pubgreplay_package, is_onedrive_path, is_vault_accessible, rebuild_index_from_disk,
    recover_deleted_candidates, scan_deleted_replays, undo_last_swap,
};

#[derive(Debug, Parser)]
#[command(
    name = "replay-cli",
    version,
    about = "배틀그라운드 다시 보기 무손실 백업 및 20슬롯 스왑 매니저 CLI"
)]
struct Cli {
    /// Vault 루트 경로 오버라이드
    #[arg(long, global = true)]
    vault: Option<PathBuf>,

    /// PUBG Demos 경로 오버라이드
    #[arg(long, global = true)]
    demos: Option<PathBuf>,

    /// 비상 스풀 경로 오버라이드
    #[arg(long, global = true)]
    spool: Option<PathBuf>,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// 현재 보관소, Demos 슬롯, 패치 기준선, 설정 상태를 출력합니다
    Status {
        #[arg(long)]
        json: bool,
    },
    /// Demos 폴더를 즉시 스캔하여 미백업 경기를 원자적으로 백업합니다
    Scan,
    /// 실시간 감시 데몬을 포그라운드에서 실행합니다
    Watch,
    /// 보관소의 경기 목록을 조회합니다
    List {
        #[arg(long)]
        account: Option<String>,
        #[arg(long)]
        active_only: bool,
        #[arg(long)]
        video_needed: bool,
        #[arg(long)]
        pinned: bool,
        #[arg(long)]
        json: bool,
    },
    /// 선택한 경기들을 인게임 Demos 슬롯으로 안전 교체 적재합니다
    Swap {
        #[arg(long, required = true, num_args = 1..)]
        match_ids: Vec<String>,
        #[arg(long, default_value_t = 19)]
        max_slots: usize,
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        allow_major_mismatch: bool,
    },
    /// 직전 슬롯 스왑 상태로 1클릭 원복합니다
    UndoSwap,
    /// 경기를 .pubgreplay 공유 패키지로 내보냅니다
    Export {
        #[arg(long, required = true, num_args = 1..)]
        match_ids: Vec<String>,
        #[arg(long)]
        output: PathBuf,
    },
    /// .pubgreplay 공유 패키지를 검증 후 보관소로 가져옵니다
    Import {
        #[arg(long)]
        package: PathBuf,
    },
    /// 크래시로 손상된 IncompleteCapture 경기의 복구 사본을 생성합니다
    Repair {
        #[arg(long)]
        match_id: String,
    },
    /// 이전 패치의 비보호 경기들을 zstd 아카이브로 압축합니다
    CompressOld {
        #[arg(long, default_value_t = 6)]
        level: i32,
    },
    /// 디스크의 vault_sidecar.json과 아카이브로부터 vault.db를 자가 복구합니다
    RebuildDb {
        #[arg(long)]
        reset_existing: bool,
    },
    /// 20개 한계로 이미 삭제된 다시 보기 파일을 NTFS MFT·VSS·휴지통에서 스캔합니다
    RecoverScan {
        #[arg(long)]
        json: bool,
    },
    /// 스캔된 삭제 다시 보기 경기를 복원하여 보관소 또는 지정 폴더로 복구합니다
    Recover {
        /// 복구할 candidate_id 목록 (예: ntfs:12345 또는 vss:1:match...)
        #[arg(long, num_args = 1..)]
        ids: Vec<String>,
        /// 최상/양호 등급 삭제 경기를 모두 복구
        #[arg(long)]
        all_recoverable: bool,
        /// 보관소 대신 별도 경로(다른 드라이브 권장)로 내보내기
        #[arg(long)]
        output: Option<PathBuf>,
        /// 복구 후 보관소 DB에 자동 등록하지 않음
        #[arg(long)]
        no_vault: bool,
    },
}

fn resolve_paths(cli: &Cli) -> Result<(VaultPaths, AppConfig), Box<dyn std::error::Error>> {
    let (mut vp, mut cfg) = VaultPaths::detect()?;
    if let Some(v) = &cli.vault {
        vp.vault_root = v.clone();
        cfg.vault_root = v.clone();
    }
    if let Some(s) = &cli.spool {
        vp.spool_dir = s.clone();
    }
    if let Some(d) = &cli.demos {
        cfg.demos_paths = vec![d.clone()];
    }
    Ok((vp, cfg))
}

fn active_demos_set(demos_dir: &PathBuf) -> HashSet<String> {
    let mut set = HashSet::new();
    if let Ok(rd) = std::fs::read_dir(demos_dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() && p.join("PUBG.replayinfo").is_file() {
                set.insert(e.file_name().to_string_lossy().to_string());
            }
        }
    }
    set
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let cli = Cli::parse();
    let (vp, cfg) = resolve_paths(&cli)?;
    let demos_dir = cfg.primary_demos_dir();

    match cli.command {
        Commands::Status { json } => {
            let vault_ok = is_vault_accessible(&vp.vault_root);
            let active = active_demos_set(&demos_dir);
            let ini_status = inspect_game_user_settings(&default_game_user_settings_ini());
            let steam = probe_steam_pubg_build();
            let spool_pending = pending_spool_count(&vp.spool_dir);

            let (replay_count, current_era, pending_swaps) = if vault_ok && vp.db_path().is_file() {
                let db = VaultDb::open(&vp.db_path())?;
                (
                    db.list_replays()?.len(),
                    db.get_current_patch_era()?,
                    db.list_pending_swaps()?.len(),
                )
            } else {
                (0, None, 0)
            };

            let steam_status = evaluate_steam_update(
                current_era
                    .as_ref()
                    .and_then(|e| e.steam_build_id.as_deref()),
                steam.as_ref(),
            );

            if json {
                let out = serde_json::json!({
                    "mode": if vp.mode == AppMode::Portable { "portable" } else { "installed" },
                    "vault_root": vp.vault_root,
                    "vault_accessible": vault_ok,
                    "demos_dir": demos_dir,
                    "active_demos_count": active.len(),
                    "vault_replay_count": replay_count,
                    "current_patch_era": current_era,
                    "steam_update_status": steam_status,
                    "game_settings": ini_status,
                    "spool_pending": spool_pending,
                    "pending_swaps": pending_swaps,
                    "onedrive_warning": is_onedrive_path(&vp.vault_root),
                });
                println!("{}", serde_json::to_string_pretty(&out)?);
            } else {
                println!(
                    "모드: {}",
                    if vp.mode == AppMode::Portable {
                        "포터블 (USB)"
                    } else {
                        "일반 설치"
                    }
                );
                println!(
                    "보관소 경로: {} (접근 가능: {})",
                    vp.vault_root.display(),
                    vault_ok
                );
                println!(
                    "Demos 경로: {} ({} / 20칸 사용 중)",
                    demos_dir.display(),
                    active.len()
                );
                println!("백업된 총 경기: {}건", replay_count);
                if let Some(era) = current_era {
                    println!("현재 패치 기준선: {}", era.signature().display_label());
                }
                println!("스팀 업데이트 감지: {:?}", steam_status);
                println!(
                    "인게임 다시 보기 설정: {:?} (경로: {})",
                    ini_status.replay_enabled,
                    ini_status.ini_path.display()
                );
                println!(
                    "비상 스풀 대기: {}건 | 예약 스왑: {}건",
                    spool_pending, pending_swaps
                );
            }
        }
        Commands::Scan => {
            vp.ensure_layout()?;
            let mut db = VaultDb::open(&vp.db_path())?;
            let drain = drain_spool_into_vault(&vp.spool_dir, &vp, &mut db)?;
            let mut backed_up = 0usize;
            if demos_dir.is_dir() {
                for entry in std::fs::read_dir(&demos_dir)?.flatten() {
                    let p = entry.path();
                    if !p.is_dir() {
                        continue;
                    }
                    let name = entry.file_name().to_string_lossy().to_string();
                    if name.starts_with('.') {
                        continue;
                    }
                    let ri = p.join("PUBG.replayinfo");
                    let Ok(doc) = replay_core::ReplayInfoDocument::from_file(&ri) else {
                        continue;
                    };
                    if doc.info.is_live {
                        continue;
                    }
                    if db.get_replay_by_folder(&name)?.is_none() {
                        backup_match_directory(&vp, &mut db, &p, None, None)?;
                        backed_up += 1;
                    }
                }
            }
            println!(
                "스캔 완료: 신규 백업 {}건, 비상 스풀 병합 {}건",
                backed_up, drain.drained_count
            );
        }
        Commands::Watch => {
            println!("실시간 다시 보기 감시 데몬을 시작합니다. 종료하려면 Ctrl+C를 누르세요.");
            let handle = start_daemon(vp, cfg, DaemonOptions::default());
            while let Ok(ev) = handle.event_rx.recv() {
                match ev {
                    DaemonEvent::BackupCompleted {
                        folder_name,
                        via_spool,
                        ..
                    } => {
                        println!(
                            "[백업 완료] {} {}",
                            folder_name,
                            if via_spool {
                                "(비상 스풀)"
                            } else {
                                "(보관소)"
                            }
                        );
                    }
                    DaemonEvent::Toast {
                        level,
                        title,
                        message,
                    } => {
                        println!("[{level:?}] {title}: {message}");
                    }
                    DaemonEvent::Error(e) => eprintln!("[오류] {e}"),
                    _ => {}
                }
            }
        }
        Commands::List {
            account,
            active_only,
            video_needed,
            pinned,
            json,
        } => {
            vp.ensure_layout()?;
            let db = VaultDb::open(&vp.db_path())?;
            let active = active_demos_set(&demos_dir);
            let baseline = db.get_current_patch_era()?.map(|e| e.signature());
            let mut replays = db.list_replays()?;
            for r in &mut replays {
                r.is_in_active_demos = active.contains(&r.folder_name);
            }
            replays.retain(|r| {
                if active_only && !r.is_in_active_demos {
                    return false;
                }
                if video_needed && !r.needs_video_capture {
                    return false;
                }
                if pinned && !r.is_pinned {
                    return false;
                }
                if let Some(acc) = &account
                    && !r.record_user_nick.eq_ignore_ascii_case(acc)
                    && !r.record_user_id.eq_ignore_ascii_case(acc)
                {
                    return false;
                }
                true
            });

            if json {
                println!("{}", serde_json::to_string_pretty(&replays)?);
            } else {
                for r in &replays {
                    let compat =
                        evaluate_patch_compatibility(&r.patch_signature, baseline.as_ref());
                    let map_ko = map_display_name(&r.map_code, &cfg.map_name_overrides);
                    let slot = if r.is_in_active_demos {
                        "인게임"
                    } else {
                        "보관소"
                    };
                    println!(
                        "[{}] [{:?}] {} | {} | {} | {} | #{} {}K | {}",
                        slot,
                        compat,
                        r.recorded_at.format("%Y-%m-%d %H:%M"),
                        map_ko,
                        r.game_mode,
                        r.record_user_nick,
                        r.rank.map(|v| v.to_string()).unwrap_or_else(|| "-".into()),
                        r.kills.map(|v| v.to_string()).unwrap_or_else(|| "-".into()),
                        r.match_id
                    );
                }
                println!("총 {}경기", replays.len());
            }
        }
        Commands::Swap {
            match_ids,
            max_slots,
            dry_run,
            allow_major_mismatch,
        } => {
            vp.ensure_layout()?;
            let mut db = VaultDb::open(&vp.db_path())?;
            if dry_run {
                let plan =
                    preview_slot_swap(&demos_dir, &db, &match_ids, max_slots, &HashSet::new())?;
                println!("{}", serde_json::to_string_pretty(&plan)?);
            } else {
                match execute_slot_swap(
                    &vp,
                    &mut db,
                    &demos_dir,
                    &match_ids,
                    max_slots,
                    &HashSet::new(),
                    cfg.in_game_keep_policy,
                    allow_major_mismatch,
                ) {
                    Ok(rep) => {
                        println!(
                            "스왑 완료: 선행백업 {} / 회수 {} / 적재 {} (하드링크 {}) / 남은 녹화 여유 {}칸",
                            rep.backed_up_count,
                            rep.evicted_count,
                            rep.restored_count,
                            rep.hardlink_restores,
                            rep.plan.free_recording_slots
                        );
                    }
                    Err(VaultError::SwapDeferredBusy { reason }) => {
                        let qid = db.enqueue_pending_swap(&match_ids, max_slots)?;
                        println!("현재 사용 중({reason})으로 예약 큐(#{qid})에 등록되었습니다.");
                    }
                    Err(e) => return Err(e.into()),
                }
            }
        }
        Commands::UndoSwap => {
            vp.ensure_layout()?;
            let mut db = VaultDb::open(&vp.db_path())?;
            let rep = undo_last_swap(&vp, &mut db, &demos_dir, cfg.in_game_keep_policy)?;
            println!(
                "직전 슬롯 원복 완료: 활성 슬롯 {}칸 (여유 {}칸)",
                rep.plan.resulting_active_count, rep.plan.free_recording_slots
            );
        }
        Commands::Export { match_ids, output } => {
            vp.ensure_layout()?;
            let db = VaultDb::open(&vp.db_path())?;
            let manifest = export_pubgreplay_package(&vp, &db, &match_ids, &output)?;
            println!(
                "패키지 내보내기 완료: {}경기 -> {}",
                manifest.matches.len(),
                output.display()
            );
        }
        Commands::Import { package } => {
            vp.ensure_layout()?;
            let mut db = VaultDb::open(&vp.db_path())?;
            let rep = import_pubgreplay_package(&vp, &mut db, &package)?;
            println!(
                "패키지 가져오기 완료: {}경기, 북마크 {}건",
                rep.imported_match_ids.len(),
                rep.imported_bookmarks
            );
        }
        Commands::Repair { match_id } => {
            vp.ensure_layout()?;
            let mut db = VaultDb::open(&vp.db_path())?;
            let rec = create_repaired_copy(&vp, &mut db, &match_id)?;
            println!("복구 사본 생성 완료: {}", rec.match_id);
        }
        Commands::CompressOld { level } => {
            vp.ensure_layout()?;
            let db = VaultDb::open(&vp.db_path())?;
            let baseline = db.get_current_patch_era()?.map(|e| e.signature());
            let bookmarked = db.all_bookmarked_match_ids()?;
            let mut count = 0usize;
            for r in db.list_replays()? {
                if r.storage_state != replay_core::StorageState::RawDirectory {
                    continue;
                }
                let compat = evaluate_patch_compatibility(&r.patch_signature, baseline.as_ref());
                let is_cur = compat != PatchCompatibility::MajorMismatch;
                if r.is_protected(is_cur, bookmarked.contains(&r.match_id)) {
                    continue;
                }
                compress_replay_to_archive(&vp, &db, &r.match_id, level)?;
                count += 1;
            }
            println!("이전 패치 압축 완료: {}경기", count);
        }
        Commands::RebuildDb { reset_existing } => {
            vp.ensure_layout()?;
            if reset_existing && vp.db_path().is_file() {
                std::fs::remove_file(vp.db_path())?;
                let _ = std::fs::remove_file(vp.vault_root.join("vault.db-wal"));
                let _ = std::fs::remove_file(vp.vault_root.join("vault.db-shm"));
            }
            let mut db = VaultDb::open(&vp.db_path())?;
            let rep = rebuild_index_from_disk(&vp, &mut db)?;
            println!(
                "DB 자가 복구 완료: 비압축 {} / 아카이브 {} -> 경기 {}건, 북마크 {}건 복원",
                rep.scanned_raw, rep.scanned_archives, rep.restored_replays, rep.restored_bookmarks
            );
        }
        Commands::RecoverScan { json } => {
            let db_opt = if is_vault_accessible(&vp.vault_root) && vp.db_path().is_file() {
                VaultDb::open(&vp.db_path()).ok()
            } else {
                None
            };
            let report =
                scan_deleted_replays(&demos_dir, &vp, db_opt.as_ref(), &cfg.map_name_overrides);
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!(
                    "삭제 경기 스캔 완료 (MFT 스캔 레코드: {}건, 후보: {}건)",
                    report.mft_scanned_records,
                    report.candidates.len()
                );
                if let Some(w) = &report.warning_message {
                    println!("[안내] {w}");
                }
                if report.same_drive_warning {
                    println!(
                        "[주의] 보관소와 Demos가 동일 드라이브에 있습니다. 덮어쓰기 방지를 위해 --output으로 다른 드라이브에 복구하는 것을 권장합니다."
                    );
                }
                for c in &report.candidates {
                    let grade_ko = match c.grade {
                        RecoveryGrade::Excellent => "최상",
                        RecoveryGrade::Good => "양호",
                        RecoveryGrade::Partial => "부분",
                        RecoveryGrade::Poor => "손상",
                    };
                    println!(
                        "  [{}] [{:?}] {:.0}% | {} | {} | {} | 파일 {}개 ({:.1}MB) | {} | {}",
                        grade_ko,
                        c.source_kind,
                        c.intact_percent,
                        c.recorded_at
                            .map(|t| t.format("%Y-%m-%d %H:%M").to_string())
                            .unwrap_or_else(|| "-".into()),
                        c.map_display,
                        c.record_user_nick.as_deref().unwrap_or("-"),
                        c.file_count,
                        c.total_bytes as f64 / (1024.0 * 1024.0),
                        c.candidate_id,
                        c.folder_name
                    );
                }
            }
        }
        Commands::Recover {
            ids,
            all_recoverable,
            output,
            no_vault,
        } => {
            // CRITICAL FORENSIC ORDER: Scan strictly read-only BEFORE creating any files/dirs/DB on disk
            // so newly created vault files never reuse recently deleted NTFS MFT slots!
            let existing_db = if !no_vault && vp.db_path().is_file() {
                VaultDb::open(&vp.db_path()).ok()
            } else {
                None
            };
            let scan = scan_deleted_replays(
                &demos_dir,
                &vp,
                existing_db.as_ref(),
                &cfg.map_name_overrides,
            );
            drop(existing_db);

            let id_set: HashSet<&str> = ids.iter().map(String::as_str).collect();
            let chosen: Vec<_> = scan
                .candidates
                .into_iter()
                .filter(|c| {
                    if !id_set.is_empty() {
                        id_set.contains(c.candidate_id.as_str())
                            || id_set.contains(c.folder_name.as_str())
                    } else if all_recoverable {
                        matches!(c.grade, RecoveryGrade::Excellent | RecoveryGrade::Good)
                            && !c.already_in_vault
                    } else {
                        false
                    }
                })
                .collect();

            if chosen.is_empty() {
                println!(
                    "복구 대상이 없습니다. 먼저 `replay-cli recover-scan`으로 ID를 확인하거나 `--all-recoverable`을 지정하세요."
                );
                return Ok(());
            }

            let mut db_for_import = if no_vault {
                None
            } else {
                vp.ensure_layout()?;
                Some(VaultDb::open(&vp.db_path())?)
            };

            let rep = recover_deleted_candidates(
                &chosen,
                &vp,
                db_for_import.as_mut(),
                !no_vault,
                output.as_deref(),
            )?;
            println!(
                "삭제 경기 복구 완료: 성공 {}건, 실패 {}건",
                rep.recovered_count,
                rep.failed.len()
            );
            for err in rep.failed {
                eprintln!("  [실패] {err}");
            }
        }
    }
    Ok(())
}
