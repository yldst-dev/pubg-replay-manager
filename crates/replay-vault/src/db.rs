use std::collections::HashSet;
use std::path::Path;

use chrono::{DateTime, Utc};
use replay_core::{
    CombatEvent, IntegrityStatus, PatchSignature, ReplayInfoDocument, ReplayRecord, SlotPreset,
    SlotSnapshot, StorageState, TeammateStats, TimelineBookmark, determine_baseline,
    parse_folder_name, parse_match_summary_and_events,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use walkdir::WalkDir;

use crate::archive_zst::{read_sidecar_and_replayinfo_from_archive, rewrite_archive_sidecar};
use crate::error::{Result, VaultError};
use crate::hash::{FileHashEntry, compute_tree_blake3, hash_file_streaming, normalize_rel_path};
use crate::paths::VaultPaths;
use crate::sidecar::{SIDECAR_FILENAME, SIDECAR_SCHEMA_VERSION, VaultSidecar};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PatchEraRow {
    pub id: i64,
    pub network_version: u32,
    pub changelist: u32,
    pub game_version: Option<String>,
    pub steam_build_id: Option<String>,
    pub user_label: Option<String>,
    pub first_seen_at: DateTime<Utc>,
    pub last_seen_at: DateTime<Utc>,
    pub is_current: bool,
}

impl PatchEraRow {
    pub fn signature(&self) -> PatchSignature {
        PatchSignature::with_game_version(
            self.network_version,
            self.changelist,
            self.game_version.clone(),
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingSwapRow {
    pub id: i64,
    pub requested_match_ids: Vec<String>,
    pub max_active_slots: usize,
    pub requested_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RebuildReport {
    pub scanned_raw: usize,
    pub scanned_archives: usize,
    pub restored_replays: usize,
    pub restored_bookmarks: usize,
    pub warnings: Vec<String>,
}

pub struct VaultDb {
    conn: Connection,
}

impl VaultDb {
    pub fn open(db_path: &Path) -> Result<Self> {
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(db_path)?;
        let db = Self { conn };
        db.init_pragmas_and_schema()?;
        Ok(db)
    }

    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        let db = Self { conn };
        db.init_pragmas_and_schema()?;
        Ok(db)
    }

    fn init_pragmas_and_schema(&self) -> Result<()> {
        self.conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA foreign_keys = ON;
            PRAGMA synchronous = NORMAL;
            PRAGMA busy_timeout = 5000;

            CREATE TABLE IF NOT EXISTS patch_eras (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                network_version INTEGER NOT NULL,
                changelist INTEGER NOT NULL,
                game_version TEXT,
                steam_build_id TEXT,
                user_label TEXT,
                first_seen_at TEXT NOT NULL,
                last_seen_at TEXT NOT NULL,
                is_current INTEGER NOT NULL DEFAULT 0,
                UNIQUE(network_version, changelist)
            );

            CREATE TABLE IF NOT EXISTS replays (
                match_id TEXT PRIMARY KEY,
                folder_name TEXT NOT NULL UNIQUE,
                patch_era_id INTEGER NOT NULL REFERENCES patch_eras(id),
                platform_tag TEXT NOT NULL,
                record_user_id TEXT NOT NULL,
                record_user_nick TEXT NOT NULL,
                map_code TEXT NOT NULL,
                game_mode TEXT NOT NULL,
                recorded_at TEXT NOT NULL,
                duration_ms INTEGER NOT NULL,
                all_dead_or_win INTEGER NOT NULL,
                in_game_keep INTEGER NOT NULL,
                friendly_name TEXT NOT NULL,
                rank INTEGER,
                kills INTEGER,
                headshots INTEGER,
                damage REAL,
                teammates_json TEXT,
                combat_events_json TEXT,
                storage_state TEXT NOT NULL,
                integrity_status TEXT NOT NULL,
                vault_rel_path TEXT NOT NULL,
                total_bytes INTEGER NOT NULL,
                tree_blake3 TEXT NOT NULL,
                is_pinned INTEGER NOT NULL DEFAULT 0,
                needs_video_capture INTEGER NOT NULL DEFAULT 0,
                user_title TEXT NOT NULL DEFAULT '',
                user_note TEXT NOT NULL DEFAULT '',
                tags_json TEXT NOT NULL DEFAULT '[]',
                backed_up_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS replay_files (
                match_id TEXT NOT NULL REFERENCES replays(match_id) ON DELETE CASCADE,
                rel_path TEXT NOT NULL,
                size_bytes INTEGER NOT NULL,
                file_blake3 TEXT NOT NULL,
                PRIMARY KEY (match_id, rel_path)
            );

            CREATE TABLE IF NOT EXISTS timeline_bookmarks (
                id TEXT PRIMARY KEY,
                match_id TEXT NOT NULL REFERENCES replays(match_id) ON DELETE CASCADE,
                offset_ms INTEGER NOT NULL,
                label TEXT NOT NULL,
                tag TEXT NOT NULL DEFAULT '',
                created_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS slot_presets (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL UNIQUE,
                description TEXT NOT NULL DEFAULT '',
                match_ids_json TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS slot_snapshots (
                id TEXT PRIMARY KEY,
                reason TEXT NOT NULL,
                folder_names_json TEXT NOT NULL,
                created_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS pending_swap_queue (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                requested_match_ids_json TEXT NOT NULL,
                max_active_slots INTEGER NOT NULL,
                requested_at TEXT NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_replays_recorded_at ON replays(recorded_at DESC);
            CREATE INDEX IF NOT EXISTS idx_replays_patch_era ON replays(patch_era_id);
            CREATE INDEX IF NOT EXISTS idx_bookmarks_match ON timeline_bookmarks(match_id, offset_ms);
            ",
        )?;

        // Forward-compatible migration if DB was created without `game_version` column
        let has_gv: bool = self
            .conn
            .prepare("PRAGMA table_info(patch_eras)")?
            .query_map([], |row| row.get::<_, String>(1))?
            .filter_map(std::result::Result::ok)
            .any(|name| name == "game_version");
        if !has_gv {
            self.conn
                .execute("ALTER TABLE patch_eras ADD COLUMN game_version TEXT", [])?;
        }
        Ok(())
    }

    pub fn upsert_patch_era(
        &self,
        sig: &PatchSignature,
        seen_at: DateTime<Utc>,
        steam_build_id: Option<&str>,
    ) -> Result<i64> {
        let ts = seen_at.to_rfc3339();
        let existing: Option<(i64, String, String, Option<String>)> = self
            .conn
            .query_row(
                "SELECT id, first_seen_at, last_seen_at, game_version FROM patch_eras
                 WHERE network_version = ?1 AND changelist = ?2",
                params![sig.network_version as i64, sig.changelist as i64],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()?;

        if let Some((id, first, last, prev_gv)) = existing {
            let new_first = if ts < first { &ts } else { &first };
            let new_last = if ts > last { &ts } else { &last };
            let new_gv = sig.game_version.as_deref().or(prev_gv.as_deref());
            self.conn.execute(
                "UPDATE patch_eras
                 SET first_seen_at = ?1,
                     last_seen_at = ?2,
                     game_version = COALESCE(?3, game_version),
                     steam_build_id = COALESCE(?4, steam_build_id)
                 WHERE id = ?5",
                params![new_first, new_last, new_gv, steam_build_id, id],
            )?;
            Ok(id)
        } else {
            self.conn.execute(
                "INSERT INTO patch_eras (
                    network_version, changelist, game_version, steam_build_id,
                    first_seen_at, last_seen_at, is_current
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?5, 0)",
                params![
                    sig.network_version as i64,
                    sig.changelist as i64,
                    sig.game_version.as_deref(),
                    steam_build_id,
                    &ts
                ],
            )?;
            Ok(self.conn.last_insert_rowid())
        }
    }

    pub fn set_current_patch_era(&self, era_id: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE patch_eras SET is_current = 0 WHERE is_current = 1",
            [],
        )?;
        self.conn.execute(
            "UPDATE patch_eras SET is_current = 1 WHERE id = ?1",
            params![era_id],
        )?;
        Ok(())
    }

    pub fn recompute_current_patch_era(&self) -> Result<Option<PatchEraRow>> {
        let replays = self.list_replays()?;
        let entries: Vec<(DateTime<Utc>, &PatchSignature, bool)> = replays
            .iter()
            .map(|r| {
                (
                    r.recorded_at,
                    &r.patch_signature,
                    r.integrity_status == IntegrityStatus::Verified,
                )
            })
            .collect();
        if let Some(best) = determine_baseline(entries)
            && let Some(era) = self.list_patch_eras()?.into_iter().find(|e| {
                e.network_version == best.network_version && e.changelist == best.changelist
            })
        {
            self.set_current_patch_era(era.id)?;
            return self.get_current_patch_era();
        }
        self.get_current_patch_era()
    }

    pub fn get_current_patch_era(&self) -> Result<Option<PatchEraRow>> {
        let row = self
            .conn
            .query_row(
                "SELECT id, network_version, changelist, game_version, steam_build_id,
                        user_label, first_seen_at, last_seen_at, is_current
                 FROM patch_eras
                 ORDER BY is_current DESC, last_seen_at DESC
                 LIMIT 1",
                [],
                parse_patch_era_row,
            )
            .optional()?;
        Ok(row)
    }

    pub fn list_patch_eras(&self) -> Result<Vec<PatchEraRow>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, network_version, changelist, game_version, steam_build_id,
                    user_label, first_seen_at, last_seen_at, is_current
             FROM patch_eras
             ORDER BY is_current DESC, last_seen_at DESC",
        )?;
        let rows = stmt.query_map([], parse_patch_era_row)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn upsert_replay_with_files(
        &mut self,
        record: &ReplayRecord,
        files: &[FileHashEntry],
    ) -> Result<()> {
        let tx = self.conn.transaction()?;
        let teammates_json = serde_json::to_string(&record.teammates)?;
        let combat_events_json = serde_json::to_string(&record.combat_events)?;
        let tags_json = serde_json::to_string(&record.tags)?;

        tx.execute(
            "INSERT INTO replays (
                match_id, folder_name, patch_era_id, platform_tag, record_user_id,
                record_user_nick, map_code, game_mode, recorded_at, duration_ms,
                all_dead_or_win, in_game_keep, friendly_name, rank, kills, headshots,
                damage, teammates_json, combat_events_json, storage_state, integrity_status,
                vault_rel_path, total_bytes, tree_blake3, is_pinned, needs_video_capture,
                user_title, user_note, tags_json, backed_up_at
            ) VALUES (
                ?1, ?2, ?3, ?4, ?5,
                ?6, ?7, ?8, ?9, ?10,
                ?11, ?12, ?13, ?14, ?15, ?16,
                ?17, ?18, ?19, ?20, ?21,
                ?22, ?23, ?24, ?25, ?26,
                ?27, ?28, ?29, ?30
            )
            ON CONFLICT(match_id) DO UPDATE SET
                folder_name = excluded.folder_name,
                patch_era_id = excluded.patch_era_id,
                platform_tag = excluded.platform_tag,
                record_user_id = excluded.record_user_id,
                record_user_nick = excluded.record_user_nick,
                map_code = excluded.map_code,
                game_mode = excluded.game_mode,
                recorded_at = excluded.recorded_at,
                duration_ms = excluded.duration_ms,
                all_dead_or_win = excluded.all_dead_or_win,
                in_game_keep = excluded.in_game_keep,
                friendly_name = excluded.friendly_name,
                rank = COALESCE(excluded.rank, replays.rank),
                kills = COALESCE(excluded.kills, replays.kills),
                headshots = COALESCE(excluded.headshots, replays.headshots),
                damage = COALESCE(excluded.damage, replays.damage),
                teammates_json = CASE WHEN excluded.teammates_json != '[]' THEN excluded.teammates_json ELSE replays.teammates_json END,
                combat_events_json = CASE WHEN excluded.combat_events_json != '[]' THEN excluded.combat_events_json ELSE replays.combat_events_json END,
                storage_state = excluded.storage_state,
                integrity_status = excluded.integrity_status,
                vault_rel_path = excluded.vault_rel_path,
                total_bytes = excluded.total_bytes,
                tree_blake3 = excluded.tree_blake3,
                is_pinned = excluded.is_pinned,
                needs_video_capture = excluded.needs_video_capture,
                user_title = excluded.user_title,
                user_note = excluded.user_note,
                tags_json = excluded.tags_json,
                backed_up_at = excluded.backed_up_at",
            params![
                record.match_id,
                record.folder_name,
                record.patch_era_id,
                record.platform_tag,
                record.record_user_id,
                record.record_user_nick,
                record.map_code,
                record.game_mode,
                record.recorded_at.to_rfc3339(),
                record.duration_ms,
                i32::from(record.all_dead_or_win),
                i32::from(record.in_game_keep),
                record.friendly_name,
                record.rank,
                record.kills,
                record.headshots,
                record.damage,
                teammates_json,
                combat_events_json,
                record.storage_state.as_db_str(),
                record.integrity_status.as_db_str(),
                record.vault_rel_path,
                record.total_bytes as i64,
                record.tree_blake3,
                i32::from(record.is_pinned),
                i32::from(record.needs_video_capture),
                record.user_title,
                record.user_note,
                tags_json,
                record.backed_up_at.to_rfc3339(),
            ],
        )?;

        tx.execute(
            "DELETE FROM replay_files WHERE match_id = ?1",
            params![record.match_id],
        )?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO replay_files (match_id, rel_path, size_bytes, file_blake3)
                 VALUES (?1, ?2, ?3, ?4)",
            )?;
            for f in files {
                stmt.execute(params![
                    record.match_id,
                    f.rel_path,
                    f.size_bytes as i64,
                    f.file_blake3,
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn get_replay(&self, match_id: &str) -> Result<Option<ReplayRecord>> {
        let mut stmt = self.conn.prepare(REPLAY_SELECT_BY_ID_SQL)?;
        let row = stmt
            .query_row(params![match_id], parse_replay_row)
            .optional()?;
        Ok(row)
    }

    pub fn get_replay_by_folder(&self, folder_name: &str) -> Result<Option<ReplayRecord>> {
        let mut stmt = self.conn.prepare(REPLAY_SELECT_BY_FOLDER_SQL)?;
        let row = stmt
            .query_row(params![folder_name], parse_replay_row)
            .optional()?;
        Ok(row)
    }

    pub fn list_replays(&self) -> Result<Vec<ReplayRecord>> {
        let mut stmt = self.conn.prepare(REPLAY_SELECT_ALL_SQL)?;
        let rows = stmt.query_map([], parse_replay_row)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn list_replay_files(&self, match_id: &str) -> Result<Vec<FileHashEntry>> {
        let mut stmt = self.conn.prepare(
            "SELECT rel_path, size_bytes, file_blake3
             FROM replay_files
             WHERE match_id = ?1
             ORDER BY rel_path ASC",
        )?;
        let rows = stmt.query_map(params![match_id], |row| {
            Ok(FileHashEntry {
                rel_path: row.get(0)?,
                size_bytes: row.get::<_, i64>(1)? as u64,
                file_blake3: row.get(2)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update_user_metadata(
        &self,
        vault_paths: Option<&VaultPaths>,
        match_id: &str,
        user_title: &str,
        user_note: &str,
        tags: &[String],
        is_pinned: bool,
        needs_video_capture: bool,
    ) -> Result<()> {
        let tags_json = serde_json::to_string(tags)?;
        let updated = self.conn.execute(
            "UPDATE replays
             SET user_title = ?1,
                 user_note = ?2,
                 tags_json = ?3,
                 is_pinned = ?4,
                 needs_video_capture = ?5
             WHERE match_id = ?6",
            params![
                user_title,
                user_note,
                tags_json,
                i32::from(is_pinned),
                i32::from(needs_video_capture),
                match_id
            ],
        )?;
        if updated == 0 {
            return Err(VaultError::ReplayNotFound(match_id.to_string()));
        }
        if let Some(vp) = vault_paths {
            self.sync_sidecar_on_disk(vp, match_id)?;
        }
        Ok(())
    }

    pub fn update_in_game_metadata_sync(
        &self,
        vault_paths: Option<&VaultPaths>,
        match_id: &str,
        friendly_name: &str,
        in_game_keep: bool,
        promote_title_and_pin: bool,
    ) -> Result<()> {
        let Some(existing) = self.get_replay(match_id)? else {
            return Err(VaultError::ReplayNotFound(match_id.to_string()));
        };
        let new_user_title = if promote_title_and_pin
            && friendly_name != existing.folder_name
            && !friendly_name.starts_with("match.bro.")
        {
            friendly_name.to_string()
        } else {
            existing.user_title.clone()
        };
        let new_pinned = if promote_title_and_pin && in_game_keep {
            true
        } else {
            existing.is_pinned
        };

        self.conn.execute(
            "UPDATE replays
             SET friendly_name = ?1,
                 in_game_keep = ?2,
                 user_title = ?3,
                 is_pinned = ?4
             WHERE match_id = ?5",
            params![
                friendly_name,
                i32::from(in_game_keep),
                new_user_title,
                i32::from(new_pinned),
                match_id
            ],
        )?;
        if let Some(vp) = vault_paths {
            self.sync_sidecar_on_disk(vp, match_id)?;
        }
        Ok(())
    }

    pub fn update_storage_state(
        &self,
        match_id: &str,
        storage_state: StorageState,
        vault_rel_path: &str,
        total_bytes: u64,
    ) -> Result<()> {
        self.conn.execute(
            "UPDATE replays
             SET storage_state = ?1,
                 vault_rel_path = ?2,
                 total_bytes = ?3
             WHERE match_id = ?4",
            params![
                storage_state.as_db_str(),
                vault_rel_path,
                total_bytes as i64,
                match_id
            ],
        )?;
        Ok(())
    }

    pub fn delete_replay(&self, match_id: &str) -> Result<()> {
        self.conn
            .execute("DELETE FROM replays WHERE match_id = ?1", params![match_id])?;
        Ok(())
    }

    pub fn add_bookmark(
        &self,
        vault_paths: Option<&VaultPaths>,
        bookmark: &TimelineBookmark,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO timeline_bookmarks (id, match_id, offset_ms, label, tag, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                bookmark.id,
                bookmark.match_id,
                bookmark.offset_ms,
                bookmark.label,
                bookmark.tag,
                bookmark.created_at.to_rfc3339(),
            ],
        )?;
        if let Some(vp) = vault_paths {
            self.sync_sidecar_on_disk(vp, &bookmark.match_id)?;
        }
        Ok(())
    }

    pub fn delete_bookmark(
        &self,
        vault_paths: Option<&VaultPaths>,
        match_id: &str,
        bookmark_id: &str,
    ) -> Result<()> {
        self.conn.execute(
            "DELETE FROM timeline_bookmarks WHERE id = ?1 AND match_id = ?2",
            params![bookmark_id, match_id],
        )?;
        if let Some(vp) = vault_paths {
            self.sync_sidecar_on_disk(vp, match_id)?;
        }
        Ok(())
    }

    pub fn list_bookmarks(&self, match_id: &str) -> Result<Vec<TimelineBookmark>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, match_id, offset_ms, label, tag, created_at
             FROM timeline_bookmarks
             WHERE match_id = ?1
             ORDER BY offset_ms ASC, created_at ASC",
        )?;
        let rows = stmt.query_map(params![match_id], |row| {
            let ts: String = row.get(5)?;
            Ok(TimelineBookmark {
                id: row.get(0)?,
                match_id: row.get(1)?,
                offset_ms: row.get(2)?,
                label: row.get(3)?,
                tag: row.get(4)?,
                created_at: parse_rfc3339(&ts),
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn all_bookmarked_match_ids(&self) -> Result<HashSet<String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT DISTINCT match_id FROM timeline_bookmarks")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        let mut out = HashSet::new();
        for r in rows {
            out.insert(r?);
        }
        Ok(out)
    }

    pub fn build_sidecar_for_match(&self, match_id: &str) -> Result<VaultSidecar> {
        let record = self
            .get_replay(match_id)?
            .ok_or_else(|| VaultError::ReplayNotFound(match_id.to_string()))?;
        let files = self.list_replay_files(match_id)?;
        let bookmarks = self.list_bookmarks(match_id)?;
        Ok(VaultSidecar {
            schema_version: SIDECAR_SCHEMA_VERSION,
            match_id: record.match_id,
            folder_name: record.folder_name,
            patch_signature: record.patch_signature,
            platform_tag: record.platform_tag,
            storage_state: record.storage_state,
            integrity_status: record.integrity_status,
            total_bytes: record.total_bytes,
            tree_blake3: record.tree_blake3,
            files,
            is_pinned: record.is_pinned,
            needs_video_capture: record.needs_video_capture,
            user_title: record.user_title,
            user_note: record.user_note,
            tags: record.tags,
            bookmarks,
            backed_up_at: record.backed_up_at,
        })
    }

    /// Persists the current DB metadata and bookmarks into `vault_sidecar.json`
    /// inside either the raw directory or the `.tar.zst` archive so `vault.db`
    /// remains 100% rebuildable from disk alone.
    pub fn sync_sidecar_on_disk(&self, vault_paths: &VaultPaths, match_id: &str) -> Result<()> {
        let sidecar = self.build_sidecar_for_match(match_id)?;
        let record = self
            .get_replay(match_id)?
            .ok_or_else(|| VaultError::ReplayNotFound(match_id.to_string()))?;
        let full_path = vault_paths.vault_root.join(&record.vault_rel_path);
        match record.storage_state {
            StorageState::RawDirectory if full_path.is_dir() => {
                sidecar.write_synced(&full_path)?;
            }
            StorageState::CompressedArchive if full_path.is_file() => {
                rewrite_archive_sidecar(&full_path, &sidecar)?;
            }
            _ => {}
        }
        Ok(())
    }

    pub fn upsert_slot_preset(&self, preset: &SlotPreset) -> Result<()> {
        let ids_json = serde_json::to_string(&preset.match_ids)?;
        self.conn.execute(
            "INSERT INTO slot_presets (id, name, description, match_ids_json, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(id) DO UPDATE SET
                 name = excluded.name,
                 description = excluded.description,
                 match_ids_json = excluded.match_ids_json,
                 updated_at = excluded.updated_at",
            params![
                preset.id,
                preset.name,
                preset.description,
                ids_json,
                preset.updated_at.to_rfc3339()
            ],
        )?;
        Ok(())
    }

    pub fn list_slot_presets(&self) -> Result<Vec<SlotPreset>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, name, description, match_ids_json, updated_at
             FROM slot_presets
             ORDER BY updated_at DESC",
        )?;
        let rows = stmt.query_map([], |row| {
            let ids_str: String = row.get(3)?;
            let ts: String = row.get(4)?;
            Ok(SlotPreset {
                id: row.get(0)?,
                name: row.get(1)?,
                description: row.get(2)?,
                match_ids: serde_json::from_str(&ids_str).unwrap_or_default(),
                updated_at: parse_rfc3339(&ts),
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn delete_slot_preset(&self, id: &str) -> Result<()> {
        self.conn
            .execute("DELETE FROM slot_presets WHERE id = ?1", params![id])?;
        Ok(())
    }

    pub fn record_slot_snapshot(&self, snapshot: &SlotSnapshot) -> Result<()> {
        let folders_json = serde_json::to_string(&snapshot.folder_names)?;
        self.conn.execute(
            "INSERT INTO slot_snapshots (id, reason, folder_names_json, created_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![
                snapshot.id,
                snapshot.reason,
                folders_json,
                snapshot.created_at.to_rfc3339()
            ],
        )?;
        Ok(())
    }

    pub fn latest_slot_snapshot(&self) -> Result<Option<SlotSnapshot>> {
        let row = self
            .conn
            .query_row(
                "SELECT id, reason, folder_names_json, created_at
                 FROM slot_snapshots
                 ORDER BY created_at DESC
                 LIMIT 1",
                [],
                |row| {
                    let folders_str: String = row.get(2)?;
                    let ts: String = row.get(3)?;
                    Ok(SlotSnapshot {
                        id: row.get(0)?,
                        reason: row.get(1)?,
                        folder_names: serde_json::from_str(&folders_str).unwrap_or_default(),
                        created_at: parse_rfc3339(&ts),
                    })
                },
            )
            .optional()?;
        Ok(row)
    }

    pub fn enqueue_pending_swap(
        &self,
        requested_match_ids: &[String],
        max_active_slots: usize,
    ) -> Result<i64> {
        let ids_json = serde_json::to_string(requested_match_ids)?;
        self.conn.execute(
            "INSERT INTO pending_swap_queue (requested_match_ids_json, max_active_slots, requested_at)
             VALUES (?1, ?2, ?3)",
            params![ids_json, max_active_slots as i64, Utc::now().to_rfc3339()],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn list_pending_swaps(&self) -> Result<Vec<PendingSwapRow>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, requested_match_ids_json, max_active_slots, requested_at
             FROM pending_swap_queue
             ORDER BY id ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            let ids_str: String = row.get(1)?;
            let ts: String = row.get(3)?;
            Ok(PendingSwapRow {
                id: row.get(0)?,
                requested_match_ids: serde_json::from_str(&ids_str).unwrap_or_default(),
                max_active_slots: row.get::<_, i64>(2)? as usize,
                requested_at: parse_rfc3339(&ts),
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn delete_pending_swap(&self, id: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM pending_swap_queue WHERE id = ?1", params![id])?;
        Ok(())
    }
}

/// Self-Healing Index Reconstruction (Scenario 16 / Section 4.4):
/// Rebuilds `patch_eras`, `replays`, `replay_files`, and `timeline_bookmarks`
/// completely from `active_patch/` raw folders and `archived_patches/` `.tar.zst` files.
pub fn rebuild_index_from_disk(
    vault_paths: &VaultPaths,
    db: &mut VaultDb,
) -> Result<RebuildReport> {
    let mut report = RebuildReport::default();

    // 1. Scan raw directories under active_patch/net_*_cl_*/<MatchFolder>
    let active_root = vault_paths.active_patch_dir();
    if active_root.is_dir() {
        for era_entry in std::fs::read_dir(&active_root)?.flatten() {
            if !era_entry.path().is_dir() {
                continue;
            }
            for match_entry in std::fs::read_dir(era_entry.path())?.flatten() {
                let match_dir = match_entry.path();
                if !match_dir.is_dir() {
                    continue;
                }
                report.scanned_raw += 1;
                match ingest_raw_dir_for_rebuild(vault_paths, db, &match_dir) {
                    Ok(bm_count) => {
                        report.restored_replays += 1;
                        report.restored_bookmarks += bm_count;
                    }
                    Err(e) => report.warnings.push(format!("raw {:?}: {}", match_dir, e)),
                }
            }
        }
    }

    // 2. Scan compressed archives under archived_patches/net_*_cl_*/<MatchFolder>.tar.zst
    let archived_root = vault_paths.archived_patches_dir();
    if archived_root.is_dir() {
        for entry in WalkDir::new(&archived_root).into_iter().flatten() {
            let p = entry.path();
            if !p.is_file() {
                continue;
            }
            if !p.to_string_lossy().ends_with(".tar.zst") {
                continue;
            }
            report.scanned_archives += 1;
            match ingest_archive_for_rebuild(vault_paths, db, p) {
                Ok(bm_count) => {
                    report.restored_replays += 1;
                    report.restored_bookmarks += bm_count;
                }
                Err(e) => report.warnings.push(format!("archive {:?}: {}", p, e)),
            }
        }
    }

    db.recompute_current_patch_era()?;
    Ok(report)
}

fn ingest_raw_dir_for_rebuild(
    vault_paths: &VaultPaths,
    db: &mut VaultDb,
    match_dir: &Path,
) -> Result<usize> {
    let folder_name = match_dir
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let ri_path = match_dir.join("PUBG.replayinfo");
    let doc = ReplayInfoDocument::from_file(&ri_path)?;
    let sidecar = VaultSidecar::read_from_dir(match_dir).ok();
    let tokens = parse_folder_name(&folder_name);
    let summary_res = parse_match_summary_and_events(match_dir, &doc.info.record_user_nick_name);

    let (files, total_bytes, tree_blake3) = if let Some(sc) = &sidecar {
        (sc.files.clone(), sc.total_bytes, sc.tree_blake3.clone())
    } else {
        let mut files = Vec::new();
        let mut total = 0u64;
        for entry in WalkDir::new(match_dir).into_iter().flatten() {
            if !entry.file_type().is_file() {
                continue;
            }
            let rel =
                normalize_rel_path(entry.path().strip_prefix(match_dir).unwrap_or(entry.path()));
            if rel == SIDECAR_FILENAME {
                continue;
            }
            let (sz, hash) = hash_file_streaming(entry.path())?;
            total += sz;
            files.push(FileHashEntry {
                rel_path: rel,
                size_bytes: sz,
                file_blake3: hash,
            });
        }
        let tree = compute_tree_blake3(&files);
        (files, total, tree)
    };

    let sig = sidecar
        .as_ref()
        .map(|s| s.patch_signature.clone())
        .unwrap_or_else(|| doc.info.patch_signature());
    let patch_era_id = db.upsert_patch_era(&sig, doc.info.timestamp, None)?;

    let rel_path = normalize_rel_path(
        match_dir
            .strip_prefix(&vault_paths.vault_root)
            .unwrap_or(match_dir),
    );
    let match_id = sidecar
        .as_ref()
        .map(|s| s.match_id.clone())
        .unwrap_or_else(|| folder_name.clone());

    let record = ReplayRecord {
        match_id: match_id.clone(),
        folder_name,
        patch_era_id,
        patch_signature: sig,
        platform_tag: sidecar
            .as_ref()
            .map(|s| s.platform_tag.clone())
            .unwrap_or(tokens.platform_tag),
        record_user_id: doc.info.record_user_id.clone(),
        record_user_nick: doc.info.record_user_nick_name.clone(),
        map_code: doc.info.map_name.clone(),
        game_mode: doc.info.mode.clone(),
        recorded_at: doc.info.timestamp,
        duration_ms: doc.info.length_in_ms,
        all_dead_or_win: doc.info.all_dead_or_win,
        in_game_keep: doc.info.is_keep,
        friendly_name: doc.info.friendly_name.clone(),
        rank: summary_res.summary.as_ref().and_then(|s| s.rank),
        kills: summary_res.summary.as_ref().and_then(|s| s.kills),
        headshots: summary_res.summary.as_ref().and_then(|s| s.headshots),
        damage: summary_res.summary.as_ref().and_then(|s| s.damage),
        teammates: summary_res
            .summary
            .as_ref()
            .map(|s| s.teammates.clone())
            .unwrap_or_default(),
        combat_events: summary_res.combat_events,
        storage_state: StorageState::RawDirectory,
        integrity_status: sidecar
            .as_ref()
            .map(|s| s.integrity_status)
            .unwrap_or(IntegrityStatus::Verified),
        vault_rel_path: rel_path,
        total_bytes,
        tree_blake3,
        is_pinned: sidecar.as_ref().is_some_and(|s| s.is_pinned),
        needs_video_capture: sidecar.as_ref().is_some_and(|s| s.needs_video_capture),
        user_title: sidecar
            .as_ref()
            .map(|s| s.user_title.clone())
            .unwrap_or_default(),
        user_note: sidecar
            .as_ref()
            .map(|s| s.user_note.clone())
            .unwrap_or_default(),
        tags: sidecar.as_ref().map(|s| s.tags.clone()).unwrap_or_default(),
        backed_up_at: sidecar
            .as_ref()
            .map(|s| s.backed_up_at)
            .unwrap_or_else(Utc::now),
        is_in_active_demos: false,
    };

    db.upsert_replay_with_files(&record, &files)?;

    let mut bm_count = 0usize;
    if let Some(sc) = sidecar {
        for bm in sc.bookmarks {
            db.add_bookmark(None, &bm)?;
            bm_count += 1;
        }
    }
    Ok(bm_count)
}

fn ingest_archive_for_rebuild(
    vault_paths: &VaultPaths,
    db: &mut VaultDb,
    archive_path: &Path,
) -> Result<usize> {
    let (sidecar_opt, doc_opt) = read_sidecar_and_replayinfo_from_archive(archive_path)?;
    let doc = doc_opt.ok_or_else(|| {
        VaultError::InvalidPackage(format!(
            "missing PUBG.replayinfo inside archive {:?}",
            archive_path
        ))
    })?;
    let archive_stem = archive_path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let fallback_folder = archive_stem
        .strip_suffix(".tar.zst")
        .unwrap_or(&archive_stem)
        .to_string();
    let folder_name = sidecar_opt
        .as_ref()
        .map(|s| s.folder_name.clone())
        .unwrap_or(fallback_folder);
    let tokens = parse_folder_name(&folder_name);
    let sig = sidecar_opt
        .as_ref()
        .map(|s| s.patch_signature.clone())
        .unwrap_or_else(|| doc.info.patch_signature());
    let patch_era_id = db.upsert_patch_era(&sig, doc.info.timestamp, None)?;

    let rel_path = normalize_rel_path(
        archive_path
            .strip_prefix(&vault_paths.vault_root)
            .unwrap_or(archive_path),
    );
    let archive_bytes = std::fs::metadata(archive_path)?.len();
    let files = sidecar_opt
        .as_ref()
        .map(|s| s.files.clone())
        .unwrap_or_default();
    let tree_blake3 = sidecar_opt
        .as_ref()
        .map(|s| s.tree_blake3.clone())
        .unwrap_or_else(|| compute_tree_blake3(&files));
    let match_id = sidecar_opt
        .as_ref()
        .map(|s| s.match_id.clone())
        .unwrap_or_else(|| folder_name.clone());

    let record = ReplayRecord {
        match_id,
        folder_name,
        patch_era_id,
        patch_signature: sig,
        platform_tag: sidecar_opt
            .as_ref()
            .map(|s| s.platform_tag.clone())
            .unwrap_or(tokens.platform_tag),
        record_user_id: doc.info.record_user_id.clone(),
        record_user_nick: doc.info.record_user_nick_name.clone(),
        map_code: doc.info.map_name.clone(),
        game_mode: doc.info.mode.clone(),
        recorded_at: doc.info.timestamp,
        duration_ms: doc.info.length_in_ms,
        all_dead_or_win: doc.info.all_dead_or_win,
        in_game_keep: doc.info.is_keep,
        friendly_name: doc.info.friendly_name.clone(),
        rank: None,
        kills: None,
        headshots: None,
        damage: None,
        teammates: Vec::new(),
        combat_events: Vec::new(),
        storage_state: StorageState::CompressedArchive,
        integrity_status: sidecar_opt
            .as_ref()
            .map(|s| s.integrity_status)
            .unwrap_or(IntegrityStatus::Verified),
        vault_rel_path: rel_path,
        total_bytes: archive_bytes,
        tree_blake3,
        is_pinned: sidecar_opt.as_ref().is_some_and(|s| s.is_pinned),
        needs_video_capture: sidecar_opt.as_ref().is_some_and(|s| s.needs_video_capture),
        user_title: sidecar_opt
            .as_ref()
            .map(|s| s.user_title.clone())
            .unwrap_or_default(),
        user_note: sidecar_opt
            .as_ref()
            .map(|s| s.user_note.clone())
            .unwrap_or_default(),
        tags: sidecar_opt
            .as_ref()
            .map(|s| s.tags.clone())
            .unwrap_or_default(),
        backed_up_at: sidecar_opt
            .as_ref()
            .map(|s| s.backed_up_at)
            .unwrap_or_else(Utc::now),
        is_in_active_demos: false,
    };

    db.upsert_replay_with_files(&record, &files)?;

    let mut bm_count = 0usize;
    if let Some(sc) = sidecar_opt {
        for bm in sc.bookmarks {
            db.add_bookmark(None, &bm)?;
            bm_count += 1;
        }
    }
    Ok(bm_count)
}

const REPLAY_SELECT_COLUMNS: &str = "
    r.match_id, r.folder_name, r.patch_era_id,
    p.network_version, p.changelist, p.game_version,
    r.platform_tag, r.record_user_id, r.record_user_nick,
    r.map_code, r.game_mode, r.recorded_at, r.duration_ms,
    r.all_dead_or_win, r.in_game_keep, r.friendly_name,
    r.rank, r.kills, r.headshots, r.damage,
    r.teammates_json, r.combat_events_json,
    r.storage_state, r.integrity_status, r.vault_rel_path,
    r.total_bytes, r.tree_blake3, r.is_pinned, r.needs_video_capture,
    r.user_title, r.user_note, r.tags_json, r.backed_up_at
";

const REPLAY_SELECT_ALL_SQL: &str = "
    SELECT
        r.match_id, r.folder_name, r.patch_era_id,
        p.network_version, p.changelist, p.game_version,
        r.platform_tag, r.record_user_id, r.record_user_nick,
        r.map_code, r.game_mode, r.recorded_at, r.duration_ms,
        r.all_dead_or_win, r.in_game_keep, r.friendly_name,
        r.rank, r.kills, r.headshots, r.damage,
        r.teammates_json, r.combat_events_json,
        r.storage_state, r.integrity_status, r.vault_rel_path,
        r.total_bytes, r.tree_blake3, r.is_pinned, r.needs_video_capture,
        r.user_title, r.user_note, r.tags_json, r.backed_up_at
    FROM replays r
    JOIN patch_eras p ON r.patch_era_id = p.id
    ORDER BY r.recorded_at DESC
";

const REPLAY_SELECT_BY_ID_SQL: &str = "
    SELECT
        r.match_id, r.folder_name, r.patch_era_id,
        p.network_version, p.changelist, p.game_version,
        r.platform_tag, r.record_user_id, r.record_user_nick,
        r.map_code, r.game_mode, r.recorded_at, r.duration_ms,
        r.all_dead_or_win, r.in_game_keep, r.friendly_name,
        r.rank, r.kills, r.headshots, r.damage,
        r.teammates_json, r.combat_events_json,
        r.storage_state, r.integrity_status, r.vault_rel_path,
        r.total_bytes, r.tree_blake3, r.is_pinned, r.needs_video_capture,
        r.user_title, r.user_note, r.tags_json, r.backed_up_at
    FROM replays r
    JOIN patch_eras p ON r.patch_era_id = p.id
    WHERE r.match_id = ?1
";

const REPLAY_SELECT_BY_FOLDER_SQL: &str = "
    SELECT
        r.match_id, r.folder_name, r.patch_era_id,
        p.network_version, p.changelist, p.game_version,
        r.platform_tag, r.record_user_id, r.record_user_nick,
        r.map_code, r.game_mode, r.recorded_at, r.duration_ms,
        r.all_dead_or_win, r.in_game_keep, r.friendly_name,
        r.rank, r.kills, r.headshots, r.damage,
        r.teammates_json, r.combat_events_json,
        r.storage_state, r.integrity_status, r.vault_rel_path,
        r.total_bytes, r.tree_blake3, r.is_pinned, r.needs_video_capture,
        r.user_title, r.user_note, r.tags_json, r.backed_up_at
    FROM replays r
    JOIN patch_eras p ON r.patch_era_id = p.id
    WHERE r.folder_name = ?1
";

fn parse_rfc3339(s: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(s)
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now())
}

fn parse_patch_era_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<PatchEraRow> {
    let first: String = row.get(6)?;
    let last: String = row.get(7)?;
    Ok(PatchEraRow {
        id: row.get(0)?,
        network_version: row.get::<_, i64>(1)? as u32,
        changelist: row.get::<_, i64>(2)? as u32,
        game_version: row.get(3)?,
        steam_build_id: row.get(4)?,
        user_label: row.get(5)?,
        first_seen_at: parse_rfc3339(&first),
        last_seen_at: parse_rfc3339(&last),
        is_current: row.get::<_, i32>(8)? != 0,
    })
}

fn parse_replay_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ReplayRecord> {
    let _ = REPLAY_SELECT_COLUMNS;
    let recorded_at_str: String = row.get(11)?;
    let teammates_str: Option<String> = row.get(20)?;
    let combat_str: Option<String> = row.get(21)?;
    let storage_str: String = row.get(22)?;
    let integrity_str: String = row.get(23)?;
    let tags_str: String = row.get(31)?;
    let backed_up_str: String = row.get(32)?;

    let teammates: Vec<TeammateStats> = teammates_str
        .as_deref()
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_default();
    let combat_events: Vec<CombatEvent> = combat_str
        .as_deref()
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_default();
    let tags: Vec<String> = serde_json::from_str(&tags_str).unwrap_or_default();

    Ok(ReplayRecord {
        match_id: row.get(0)?,
        folder_name: row.get(1)?,
        patch_era_id: row.get(2)?,
        patch_signature: PatchSignature::with_game_version(
            row.get::<_, i64>(3)? as u32,
            row.get::<_, i64>(4)? as u32,
            row.get(5)?,
        ),
        platform_tag: row.get(6)?,
        record_user_id: row.get(7)?,
        record_user_nick: row.get(8)?,
        map_code: row.get(9)?,
        game_mode: row.get(10)?,
        recorded_at: parse_rfc3339(&recorded_at_str),
        duration_ms: row.get(12)?,
        all_dead_or_win: row.get::<_, i32>(13)? != 0,
        in_game_keep: row.get::<_, i32>(14)? != 0,
        friendly_name: row.get(15)?,
        rank: row.get(16)?,
        kills: row.get(17)?,
        headshots: row.get(18)?,
        damage: row.get(19)?,
        teammates,
        combat_events,
        storage_state: StorageState::from_db_str(&storage_str),
        integrity_status: IntegrityStatus::from_db_str(&integrity_str),
        vault_rel_path: row.get(24)?,
        total_bytes: row.get::<_, i64>(25)? as u64,
        tree_blake3: row.get(26)?,
        is_pinned: row.get::<_, i32>(27)? != 0,
        needs_video_capture: row.get::<_, i32>(28)? != 0,
        user_title: row.get(29)?,
        user_note: row.get(30)?,
        tags,
        backed_up_at: parse_rfc3339(&backed_up_str),
        is_in_active_demos: false,
    })
}
