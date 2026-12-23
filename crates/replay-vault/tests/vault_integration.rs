use std::collections::HashSet;
use std::fs::{self, File};
use std::path::Path;

use chrono::{Duration, Utc};
use replay_core::{
    IntegrityStatus, ReplayInfoDocument, StorageState, StringEncoding, TimelineBookmark,
    encode_fstring,
};
use replay_vault::{
    AppConfig, AppMode, InGameKeepPolicy, VaultDb, VaultError, VaultPaths, backup_match_directory,
    backup_to_spool, cleanup_stale_staging, compress_replay_to_archive, create_repaired_copy,
    drain_spool_into_vault, execute_slot_swap, export_pubgreplay_package,
    import_pubgreplay_package, rebuild_index_from_disk, run_quota_gc, undo_last_swap,
};
use tempfile::tempdir;

#[allow(clippy::too_many_arguments)]
fn make_fake_replay(
    root: &Path,
    folder_name: &str,
    network_version: u32,
    changelist: u32,
    timestamp_ms: i64,
    is_live: bool,
    keep: bool,
    payload_bytes: usize,
) -> std::path::PathBuf {
    let dir = root.join(folder_name);
    fs::create_dir_all(dir.join("checkpoints")).unwrap();
    fs::create_dir_all(dir.join("data")).unwrap();
    fs::create_dir_all(dir.join("events")).unwrap();

    let json = format!(
        "{{\r\n\t\"LengthInMS\": 600000,\r\n\t\"NetworkVersion\": {network_version},\r\n\t\"Changelist\": {changelist},\r\n\t\"FriendlyName\": \"{folder_name}\",\r\n\t\"Timestamp\": {timestamp_ms},\r\n\t\"bIsLive\": {is_live},\r\n\t\"bIncomplete\": false,\r\n\t\"bShouldKeep\": {keep},\r\n\t\"GameVersion\": \"2612.1.2.7\",\r\n\t\"Mode\": \"squad\",\r\n\t\"RecordUserId\": \"user_hash_1\",\r\n\t\"RecordUserNickName\": \"Tester\",\r\n\t\"MapName\": \"Baltic_Main\",\r\n\t\"bAllDeadOrWin\": true\r\n}}"
    );
    let ri = encode_fstring(&json, StringEncoding::Utf8, true, &[]).unwrap();
    fs::write(dir.join("PUBG.replayinfo"), ri).unwrap();
    fs::write(dir.join("PUBG.demo"), vec![0x42u8; payload_bytes]).unwrap();
    fs::write(dir.join("PUBG.header"), b"HDR").unwrap();
    fs::write(dir.join("PUBG.final"), b"").unwrap();
    fs::write(dir.join("checkpoints/checkpoint0"), vec![0x11u8; 256]).unwrap();
    dir
}

#[test]
fn self_healing_rebuild_after_db_deletion_restores_raw_and_archived_metadata() {
    let tmp = tempdir().unwrap();
    let demos = tmp.path().join("Demos");
    let vault_root = tmp.path().join("Vault");
    let spool = tmp.path().join("Spool");
    fs::create_dir_all(&demos).unwrap();

    let vp = VaultPaths::for_custom_roots(vault_root.clone(), spool, AppMode::Installed);
    vp.ensure_layout().unwrap();

    // Leave stale staging residue and verify cleanup
    let stale = vp.staging_dir().join("tx_stale_crash");
    fs::create_dir_all(&stale).unwrap();
    fs::write(stale.join("partial.bin"), b"partial").unwrap();
    assert_eq!(cleanup_stale_staging(&vp).unwrap(), 1);

    let now_ms = Utc::now().timestamp_millis();
    let m1 = "match.bro.official.pc-2018-44.steam.squad.as.2026.12.20.10.aaaa__USER__u1";
    let m2 = "match.bro.official.pc-2018-44.steam.duo.as.2026.12.21.10.bbbb__USER__u1";
    let d1 = make_fake_replay(
        &demos,
        m1,
        24313850,
        0,
        now_ms - 86_400_000,
        false,
        false,
        4096,
    );
    let d2 = make_fake_replay(&demos, m2, 24313858, 0, now_ms, false, true, 4096);

    {
        let mut db = VaultDb::open(&vp.db_path()).unwrap();
        let o1 = backup_match_directory(&vp, &mut db, &d1, None, None).unwrap();
        let o2 = backup_match_directory(&vp, &mut db, &d2, None, None).unwrap();

        db.update_user_metadata(
            Some(&vp),
            &o1.record.match_id,
            "구패치 하이라이트",
            "아카이브 메모 보존 테스트",
            &["archive".into(), "clutch".into()],
            true,
            true,
        )
        .unwrap();
        db.add_bookmark(
            Some(&vp),
            &TimelineBookmark {
                id: "bm-1".into(),
                match_id: o1.record.match_id.clone(),
                offset_ms: 123_000,
                label: "4킬 클러치".into(),
                tag: "kill".into(),
                created_at: Utc::now(),
            },
        )
        .unwrap();

        // Compress m1 into archived_patches/*.tar.zst AFTER setting metadata & bookmark
        compress_replay_to_archive(&vp, &db, &o1.record.match_id, 3).unwrap();

        // Also customize m2 (remains RawDirectory)
        db.update_user_metadata(
            Some(&vp),
            &o2.record.match_id,
            "에란겔 치킨",
            "마지막 자기장 스나",
            &["win".into()],
            true,
            false,
        )
        .unwrap();
        db.add_bookmark(
            Some(&vp),
            &TimelineBookmark {
                id: "bm-2".into(),
                match_id: o2.record.match_id.clone(),
                offset_ms: 450_000,
                label: "마지막 헤드샷".into(),
                tag: "headshot".into(),
                created_at: Utc::now(),
            },
        )
        .unwrap();
    }

    // Simulate catastrophic vault.db deletion!
    fs::remove_file(vp.db_path()).unwrap();
    let _ = fs::remove_file(vp.vault_root.join("vault.db-wal"));
    let _ = fs::remove_file(vp.vault_root.join("vault.db-shm"));

    let mut rebuilt_db = VaultDb::open(&vp.db_path()).unwrap();
    let report = rebuild_index_from_disk(&vp, &mut rebuilt_db).unwrap();
    assert_eq!(report.scanned_raw, 1);
    assert_eq!(report.scanned_archives, 1);
    assert_eq!(report.restored_replays, 2);
    assert_eq!(report.restored_bookmarks, 2);

    let r1 = rebuilt_db.get_replay(m1).unwrap().unwrap();
    assert_eq!(r1.storage_state, StorageState::CompressedArchive);
    assert_eq!(r1.user_title, "구패치 하이라이트");
    assert_eq!(r1.user_note, "아카이브 메모 보존 테스트");
    assert!(r1.is_pinned);
    assert!(r1.needs_video_capture);
    assert_eq!(rebuilt_db.list_bookmarks(m1).unwrap().len(), 1);

    let r2 = rebuilt_db.get_replay(m2).unwrap().unwrap();
    assert_eq!(r2.storage_state, StorageState::RawDirectory);
    assert_eq!(r2.user_title, "에란겔 치킨");
    assert_eq!(rebuilt_db.list_bookmarks(m2).unwrap().len(), 1);
}

#[test]
fn hardlink_swap_keeps_replayinfo_independent_and_supports_undo() {
    let tmp = tempdir().unwrap();
    let demos = tmp.path().join("Demos");
    let vault_root = tmp.path().join("Vault");
    let spool = tmp.path().join("Spool");
    fs::create_dir_all(&demos).unwrap();

    let vp = VaultPaths::for_custom_roots(vault_root, spool, AppMode::Installed);
    vp.ensure_layout().unwrap();
    let mut db = VaultDb::open(&vp.db_path()).unwrap();

    let base_ms = Utc::now().timestamp_millis();
    let mut all_ids = Vec::new();
    for i in 0..5 {
        let name =
            format!("match.bro.official.pc-2018-44.steam.duo.as.2026.12.21.18.id{i:02}__USER__u1");
        let dir = make_fake_replay(
            &demos,
            &name,
            24313858,
            0,
            base_ms + i * 60_000,
            false,
            true, // in-game keep = true initially
            8192,
        );
        backup_match_directory(&vp, &mut db, &dir, None, None).unwrap();
        all_ids.push(name);
    }

    // Remove first 2 from Demos so they only live in Vault, leaving 3 in Demos
    fs::remove_dir_all(demos.join(&all_ids[0])).unwrap();
    fs::remove_dir_all(demos.join(&all_ids[1])).unwrap();

    // Swap in all_ids[0] and all_ids[1] with cap=3 -> must evict oldest 2 of the remaining 3
    let report = execute_slot_swap(
        &vp,
        &mut db,
        &demos,
        &[all_ids[0].clone(), all_ids[1].clone()],
        3,
        &HashSet::new(),
        InGameKeepPolicy::ClearOnRestore,
        false,
    )
    .unwrap();
    assert_eq!(report.restored_count, 2);
    assert_eq!(report.evicted_count, 2);
    assert_eq!(report.hardlink_restores, 2);
    assert!(demos.join(&all_ids[0]).is_dir());
    assert!(demos.join(&all_ids[1]).is_dir());
    assert!(!demos.join(&all_ids[0]).join("vault_sidecar.json").exists());

    // Restored PUBG.replayinfo must have bShouldKeep cleared to false while Vault copy still has true!
    let demos_ri =
        ReplayInfoDocument::from_file(&demos.join(&all_ids[0]).join("PUBG.replayinfo")).unwrap();
    assert!(!demos_ri.info.is_keep);

    let vault_rec = db.get_replay(&all_ids[0]).unwrap().unwrap();
    let vault_ri = ReplayInfoDocument::from_file(
        &vp.vault_root
            .join(&vault_rec.vault_rel_path)
            .join("PUBG.replayinfo"),
    )
    .unwrap();
    assert!(vault_ri.info.is_keep);

    // Undo last swap -> restores the exact previous 3 folders (all_ids[2], [3], [4])
    let undo_rep = undo_last_swap(&vp, &mut db, &demos, InGameKeepPolicy::ClearOnRestore).unwrap();
    assert_eq!(undo_rep.plan.resulting_active_count, 3);
    assert!(demos.join(&all_ids[2]).is_dir());
    assert!(demos.join(&all_ids[3]).is_dir());
    assert!(demos.join(&all_ids[4]).is_dir());
}

#[test]
fn pubgreplay_package_export_import_and_zip_slip_defense() {
    let tmp = tempdir().unwrap();
    let demos = tmp.path().join("Demos");
    let v1_root = tmp.path().join("VaultA");
    let v2_root = tmp.path().join("VaultB");
    let pkg_path = tmp.path().join("share.pubgreplay");
    fs::create_dir_all(&demos).unwrap();

    let vp1 = VaultPaths::for_custom_roots(v1_root, tmp.path().join("SpoolA"), AppMode::Installed);
    let vp2 = VaultPaths::for_custom_roots(v2_root, tmp.path().join("SpoolB"), AppMode::Installed);
    vp1.ensure_layout().unwrap();
    vp2.ensure_layout().unwrap();

    let mut db1 = VaultDb::open(&vp1.db_path()).unwrap();
    let m1 = "match.bro.official.pc-2018-44.steam.squad.as.2026.12.21.19.pkg1__USER__u1";
    let d1 = make_fake_replay(
        &demos,
        m1,
        24313858,
        0,
        Utc::now().timestamp_millis(),
        false,
        false,
        2048,
    );
    backup_match_directory(&vp1, &mut db1, &d1, None, None).unwrap();
    db1.add_bookmark(
        Some(&vp1),
        &TimelineBookmark {
            id: "bm-share".into(),
            match_id: m1.into(),
            offset_ms: 90_000,
            label: "교전 시작".into(),
            tag: "fight".into(),
            created_at: Utc::now(),
        },
    )
    .unwrap();

    export_pubgreplay_package(&vp1, &db1, &[m1.to_string()], &pkg_path).unwrap();
    assert!(pkg_path.is_file());

    let mut db2 = VaultDb::open(&vp2.db_path()).unwrap();
    let imp = import_pubgreplay_package(&vp2, &mut db2, &pkg_path).unwrap();
    assert_eq!(imp.imported_match_ids, vec![m1.to_string()]);
    assert_eq!(imp.imported_bookmarks, 1);

    // Craft malicious Zip-Slip archive (`../escape.txt`) and ensure rejection
    let evil_pkg = tmp.path().join("evil.pubgreplay");
    {
        let f = File::create(&evil_pkg).unwrap();
        let enc = zstd::stream::Encoder::new(f, 1).unwrap();
        let mut tar = tar::Builder::new(enc);
        let mut header = tar::Header::new_gnu();
        let data = b"pwned";
        header.set_size(data.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        // Bypass tar builder path check by writing raw header bytes
        header.as_gnu_mut().unwrap().name[..13].copy_from_slice(b"../escape.txt");
        header.set_cksum();
        tar.append(&header, &data[..]).unwrap();
        let enc = tar.into_inner().unwrap();
        enc.finish().unwrap();
    }
    let err = import_pubgreplay_package(&vp2, &mut db2, &evil_pkg).unwrap_err();
    assert!(matches!(err, VaultError::UnsafeArchivePath(_)));
}

#[test]
fn spool_drain_repair_and_quota_gc_protect_flagged_replays() {
    let tmp = tempdir().unwrap();
    let demos = tmp.path().join("Demos");
    let vault_root = tmp.path().join("Vault");
    let spool_dir = tmp.path().join("Spool");
    fs::create_dir_all(&demos).unwrap();

    let vp =
        VaultPaths::for_custom_roots(vault_root.clone(), spool_dir.clone(), AppMode::Installed);
    vp.ensure_layout().unwrap();
    let mut db = VaultDb::open(&vp.db_path()).unwrap();

    // 1. Spool backup + drain
    let spooled_name = "match.bro.official.pc-2018-44.steam.duo.as.2026.12.21.20.sp1__USER__u1";
    let d_sp = make_fake_replay(
        &demos,
        spooled_name,
        24313858,
        0,
        Utc::now().timestamp_millis(),
        false,
        false,
        1024,
    );
    backup_to_spool(&spool_dir, &d_sp).unwrap();
    let drain = drain_spool_into_vault(&spool_dir, &vp, &mut db).unwrap();
    assert_eq!(drain.drained_count, 1);
    assert!(db.get_replay(spooled_name).unwrap().is_some());

    // 2. Crash-stuck IncompleteCapture -> create_repaired_copy
    let crashed_name = "match.bro.official.pc-2018-44.steam.duo.as.2026.12.21.20.cr1__USER__u1";
    let d_cr = make_fake_replay(
        &demos,
        crashed_name,
        24313858,
        0,
        Utc::now().timestamp_millis() - 5000,
        true,
        false,
        1024,
    );
    let cr_out = backup_match_directory(
        &vp,
        &mut db,
        &d_cr,
        Some(IntegrityStatus::IncompleteCapture),
        None,
    )
    .unwrap();
    assert_eq!(
        cr_out.record.integrity_status,
        IntegrityStatus::IncompleteCapture
    );
    let rep = create_repaired_copy(&vp, &mut db, crashed_name).unwrap();
    assert_eq!(rep.integrity_status, IntegrityStatus::RepairedCopy);
    let rep_ri = ReplayInfoDocument::from_file(
        &vp.vault_root
            .join(&rep.vault_rel_path)
            .join("PUBG.replayinfo"),
    )
    .unwrap();
    assert!(!rep_ri.info.is_live);

    // 3. Quota GC: old patch unprotected gets compressed/pruned, old patch with needs_video_capture stays untouched!
    let old_unprotected = "match.bro.official.pc-2018-43.steam.duo.as.2026.12.01.10.old1__USER__u1";
    let old_protected = "match.bro.official.pc-2018-43.steam.duo.as.2026.12.01.11.old2__USER__u1";
    let old_ts = (Utc::now() - Duration::days(20)).timestamp_millis();
    let d_old1 = make_fake_replay(
        &demos,
        old_unprotected,
        24000000,
        0,
        old_ts,
        false,
        false,
        65536,
    );
    let d_old2 = make_fake_replay(
        &demos,
        old_protected,
        24000000,
        0,
        old_ts + 1000,
        false,
        false,
        65536,
    );
    backup_match_directory(&vp, &mut db, &d_old1, None, None).unwrap();
    backup_match_directory(&vp, &mut db, &d_old2, None, None).unwrap();
    db.update_user_metadata(Some(&vp), old_protected, "", "", &[], false, true)
        .unwrap();

    let cfg = AppConfig {
        vault_root,
        quota_max_bytes: Some(1024), // force GC pass 1 + pass 2
        min_free_disk_bytes: 0,
        auto_compress_old_patches: true,
        ..AppConfig::default()
    };
    let gc = run_quota_gc(&vp, &db, &cfg).unwrap();
    assert!(gc.compressed_count >= 1);
    assert!(gc.pruned_count >= 1);
    assert!(db.get_replay(old_unprotected).unwrap().is_none());
    assert!(db.get_replay(old_protected).unwrap().is_some());
    assert!(db.get_replay(spooled_name).unwrap().is_some());
}
