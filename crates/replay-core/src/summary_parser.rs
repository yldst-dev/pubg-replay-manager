use std::path::Path;

use base64::Engine as _;
use serde_json::Value;

use crate::model::{
    CombatEvent, CombatEventKind, ReplaySummaryData, SummaryParseStatus, TeammateStats,
};
use crate::replay_info::decode_fstring;

#[derive(Debug, Clone, PartialEq)]
pub struct SummaryParseResult {
    pub status: SummaryParseStatus,
    pub summary: Option<ReplaySummaryData>,
    pub combat_events: Vec<CombatEvent>,
}

impl SummaryParseResult {
    pub fn unavailable() -> Self {
        Self {
            status: SummaryParseStatus::Unavailable,
            summary: None,
            combat_events: Vec::new(),
        }
    }
}

/// Best-effort isolated parser for `data/` and `events/` auxiliary replay telemetry.
/// Never fails the core backup pipeline even if PUBG changes schema or obfuscation.
pub fn parse_match_summary_and_events(
    match_dir: &Path,
    record_user_nick: &str,
) -> SummaryParseResult {
    let summary = parse_replay_summary(match_dir, record_user_nick);
    let combat_events = parse_combat_events(match_dir);
    let status = if summary.is_some() || !combat_events.is_empty() {
        SummaryParseStatus::Parsed
    } else {
        SummaryParseStatus::Unavailable
    };
    SummaryParseResult {
        status,
        summary,
        combat_events,
    }
}

/// Decodes a PUBG payload blob that may be plain JSON, `+1`-shifted JSON, or `-1`-shifted JSON.
pub fn decode_obfuscated_json_bytes(raw: &[u8]) -> Option<Value> {
    let trimmed = raw.strip_suffix(&[0u8]).unwrap_or(raw);
    if trimmed.is_empty() {
        return None;
    }

    // Attempt 0: plain JSON
    if let Ok(v) = serde_json::from_slice::<Value>(trimmed) {
        return Some(v);
    }

    // Attempt 1: +1 byte shift (modern PUBG data/ReplaySummary*, events/ReplaySummary* base64)
    let plus_one: Vec<u8> = trimmed.iter().map(|b| b.wrapping_add(1)).collect();
    if let Ok(v) = serde_json::from_slice::<Value>(&plus_one) {
        return Some(v);
    }

    // Attempt 2: -1 byte shift (historical / alternative obfuscation)
    let minus_one: Vec<u8> = trimmed.iter().map(|b| b.wrapping_sub(1)).collect();
    if let Ok(v) = serde_json::from_slice::<Value>(&minus_one) {
        return Some(v);
    }

    None
}

fn read_fstring_raw_payload(path: &Path) -> Option<Vec<u8>> {
    let bytes = std::fs::read(path).ok()?;
    if bytes.len() < 4 {
        return None;
    }
    let raw_len = i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    if raw_len > 0 {
        let len = raw_len as usize;
        if len <= bytes.len() - 4 {
            let slice = &bytes[4..4 + len];
            return Some(slice.strip_suffix(&[0u8]).unwrap_or(slice).to_vec());
        }
    }
    // Fallback to standard FString decoder (UTF-16LE etc.)
    decode_fstring(&bytes).ok().map(|d| d.text.into_bytes())
}

fn numeric_suffix(name: &str, prefix: &str) -> Option<u32> {
    let rest = name.strip_prefix(prefix)?;
    if rest.is_empty() {
        return Some(0);
    }
    rest.parse::<u32>().ok()
}

fn parse_replay_summary(match_dir: &Path, record_user_nick: &str) -> Option<ReplaySummaryData> {
    // 1. Prefer data/ReplaySummaryN with the highest numeric index N (final match snapshot)
    let data_dir = match_dir.join("data");
    if let Some(json) = read_highest_indexed_summary_from_data(&data_dir)
        && let Some(parsed) = extract_summary_from_json(&json, record_user_nick)
    {
        return Some(parsed);
    }

    // 2. Fallback to events/ReplaySummaryN (base64 data field)
    let events_dir = match_dir.join("events");
    if let Some(json) = read_highest_indexed_summary_from_events(&events_dir)
        && let Some(parsed) = extract_summary_from_json(&json, record_user_nick)
    {
        return Some(parsed);
    }

    None
}

fn read_highest_indexed_summary_from_data(data_dir: &Path) -> Option<Value> {
    let entries = std::fs::read_dir(data_dir).ok()?;
    let mut candidates: Vec<(u32, std::path::PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            let idx = numeric_suffix(&name, "ReplaySummary")?;
            Some((idx, e.path()))
        })
        .collect();
    candidates.sort_by_key(|a| std::cmp::Reverse(a.0));

    for (_, path) in candidates {
        if let Some(payload) = read_fstring_raw_payload(&path)
            && let Some(json) = decode_obfuscated_json_bytes(&payload)
        {
            return Some(json);
        }
    }
    None
}

fn read_highest_indexed_summary_from_events(events_dir: &Path) -> Option<Value> {
    let entries = std::fs::read_dir(events_dir).ok()?;
    let mut candidates: Vec<(u32, std::path::PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            let idx = numeric_suffix(&name, "ReplaySummary")?;
            Some((idx, e.path()))
        })
        .collect();
    candidates.sort_by_key(|a| std::cmp::Reverse(a.0));

    for (_, path) in candidates {
        let bytes = std::fs::read(&path).ok()?;
        let decoded = decode_fstring(&bytes).ok()?;
        let envelope: Value = serde_json::from_str(&decoded.text).ok()?;
        let data_b64 = envelope.get("data").and_then(Value::as_str)?;
        let raw = base64::engine::general_purpose::STANDARD
            .decode(data_b64.trim())
            .ok()?;
        if let Some(json) = decode_obfuscated_json_bytes(&raw) {
            return Some(json);
        }
    }
    None
}

fn extract_summary_from_json(json: &Value, record_user_nick: &str) -> Option<ReplaySummaryData> {
    let record_uid = json
        .get("recordUserId")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let summary_nick = json
        .get("recordUserNickName")
        .and_then(Value::as_str)
        .unwrap_or(record_user_nick);

    let num_players = json
        .get("numPlayers")
        .and_then(Value::as_i64)
        .map(|v| v as i32)
        .filter(|&v| v > 0);
    let num_teams = json
        .get("numTeams")
        .and_then(Value::as_i64)
        .map(|v| v as i32)
        .filter(|&v| v > 0);
    let weather_name = json
        .get("weatherName")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let region_name = json
        .get("regionName")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    let mut teammates = Vec::new();
    let mut recorder_stats: Option<TeammateStats> = None;

    if let Some(players) = json.get("playerStateSummaries").and_then(Value::as_array) {
        for p in players {
            let unique_id = p
                .get("uniqueId")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let player_name = p
                .get("playerName")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let team_number = p
                .get("teamNumber")
                .and_then(Value::as_i64)
                .map(|v| v as i32);
            let ranking = p
                .get("ranking")
                .and_then(Value::as_i64)
                .map(|v| v as i32)
                .filter(|&r| r > 0);
            let kills = p.get("numKills").and_then(Value::as_i64).unwrap_or(0) as i32;
            let headshots = p.get("headShots").and_then(Value::as_i64).unwrap_or(0) as i32;
            let knocks = p
                .get("numDBNOs")
                .or_else(|| p.get("groggies"))
                .and_then(Value::as_i64)
                .unwrap_or(0) as i32;
            let damage = p
                .get("totalGivenDamages")
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            let longest_kill_m = p
                .get("longestDistanceKill")
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            let moved_distance_m = p
                .get("totalMovedDistanceMeter")
                .and_then(Value::as_f64)
                .unwrap_or(0.0);

            let is_recorder = (!record_uid.is_empty() && unique_id == record_uid)
                || (!summary_nick.is_empty() && player_name.eq_ignore_ascii_case(summary_nick))
                || (!record_user_nick.is_empty()
                    && player_name.eq_ignore_ascii_case(record_user_nick));

            let stats = TeammateStats {
                unique_id,
                player_name,
                team_number,
                ranking,
                kills,
                headshots,
                knocks,
                damage,
                longest_kill_m,
                moved_distance_m,
                is_recorder,
            };

            if is_recorder && recorder_stats.is_none() {
                recorder_stats = Some(stats.clone());
            }
            teammates.push(stats);
        }
    }

    let primary = recorder_stats.or_else(|| teammates.first().cloned());
    Some(ReplaySummaryData {
        rank: primary.as_ref().and_then(|s| s.ranking),
        kills: primary.as_ref().map(|s| s.kills),
        headshots: primary.as_ref().map(|s| s.headshots),
        knocks: primary.as_ref().map(|s| s.knocks),
        damage: primary.as_ref().map(|s| s.damage),
        num_players,
        num_teams,
        weather_name,
        region_name,
        teammates,
    })
}

fn parse_combat_events(match_dir: &Path) -> Vec<CombatEvent> {
    let events_dir = match_dir.join("events");
    let Ok(entries) = std::fs::read_dir(&events_dir) else {
        return Vec::new();
    };
    let data_dir = match_dir.join("data");
    let mut events = Vec::new();

    for entry in entries.flatten() {
        let fname = entry.file_name().to_string_lossy().to_string();
        let lower = fname.to_ascii_lowercase();
        let kind = if lower.starts_with("kill") {
            CombatEventKind::Kill
        } else if lower.starts_with("dbno") || lower.starts_with("groggy") {
            CombatEventKind::Dbno
        } else {
            continue;
        };

        let Ok(bytes) = std::fs::read(entry.path()) else {
            continue;
        };
        let Ok(decoded) = decode_fstring(&bytes) else {
            continue;
        };
        let Ok(envelope) = serde_json::from_str::<Value>(&decoded.text) else {
            continue;
        };

        let time_ms = envelope.get("time1").and_then(Value::as_i64).unwrap_or(0);
        let event_id = envelope
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or(&fname)
            .to_string();

        let payload_json = envelope
            .get("data")
            .and_then(Value::as_str)
            .and_then(|b64| {
                base64::engine::general_purpose::STANDARD
                    .decode(b64.trim())
                    .ok()
            })
            .and_then(|raw| decode_obfuscated_json_bytes(&raw))
            .or_else(|| {
                let data_file = data_dir.join(&fname);
                read_fstring_raw_payload(&data_file)
                    .and_then(|raw| decode_obfuscated_json_bytes(&raw))
            });

        let Some(p) = payload_json else {
            continue;
        };

        let instigator_name = p
            .get("instigatorName")
            .or_else(|| p.get("killerName"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let instigator_net_id = p
            .get("instigatorNetId")
            .or_else(|| p.get("killerNetId"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let victim_name = p
            .get("victimName")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let victim_net_id = p
            .get("victimNetId")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let weapon = clean_weapon_name(
            p.get("damageCauseClassName")
                .or_else(|| p.get("weapon"))
                .and_then(Value::as_str)
                .unwrap_or_default(),
        );
        let damage_category = p
            .get("damageTypeCategory")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let damage_reason = p
            .get("damageReason")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let is_headshot = damage_reason.eq_ignore_ascii_case("HeadShot");

        events.push(CombatEvent {
            event_id,
            kind,
            time_ms,
            instigator_name,
            instigator_net_id,
            victim_name,
            victim_net_id,
            weapon,
            damage_category,
            is_headshot,
        });
    }

    events.sort_by_key(|e| (e.time_ms, e.event_id.clone()));
    events
}

fn clean_weapon_name(raw: &str) -> String {
    let last_segment = raw.rsplit('.').next().unwrap_or(raw);
    let trimmed = last_segment
        .strip_prefix("Weap")
        .or_else(|| last_segment.strip_prefix("Proj"))
        .unwrap_or(last_segment);
    trimmed.strip_suffix("_C").unwrap_or(trimmed).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::StringEncoding;
    use crate::replay_info::encode_fstring;
    use tempfile::tempdir;

    #[test]
    fn decodes_shifted_summary_and_plain_kill_events() {
        let dir = tempdir().unwrap();
        let data_dir = dir.path().join("data");
        let events_dir = dir.path().join("events");
        std::fs::create_dir_all(&data_dir).unwrap();
        std::fs::create_dir_all(&events_dir).unwrap();

        let summary_json = r#"{"recordUserId":"76561198287000938","recordUserNickName":"YLDSTCHAN","numPlayers":96,"numTeams":51,"weatherName":"Clear","regionName":"as","playerStateSummaries":[{"uniqueId":"76561198287000938","playerName":"YLDSTCHAN","teamNumber":29,"ranking":7,"headShots":6,"numKills":4,"totalGivenDamages":788.5,"longestDistanceKill":120.0,"totalMovedDistanceMeter":4200.0},{"uniqueId":"222","playerName":"Partner","teamNumber":29,"ranking":7,"headShots":1,"numKills":2,"totalGivenDamages":310.0,"longestDistanceKill":80.0,"totalMovedDistanceMeter":4100.0}]}"#;
        // Encode as -1 shifted on disk (so +1 decodes it), matching real PUBG
        let shifted: Vec<u8> = summary_json.bytes().map(|b| b.wrapping_sub(1)).collect();
        let mut fstring = Vec::new();
        fstring.extend_from_slice(&((shifted.len() + 1) as i32).to_le_bytes());
        fstring.extend_from_slice(&shifted);
        fstring.push(0u8);
        std::fs::write(data_dir.join("ReplaySummary2"), fstring).unwrap();

        let kill_payload = r#"{"instigatorNetId":"76561198287000938","instigatorName":"YLDSTCHAN","victimNetId":"999","victimName":"Enemy1","damageCauseClassName":"/Game/Blueprints/Weapons/WeapQBZ95.WeapQBZ95_C","damageTypeCategory":"Damage_Gun","damageReason":"HeadShot"}"#;
        let kill_b64 = base64::engine::general_purpose::STANDARD.encode(kill_payload);
        let ev_json = format!(
            r#"{{"id":"kill0","group":"kill","meta":"999","time1":115435,"time2":115435,"data":"{}"}}"#,
            kill_b64
        );
        let ev_bytes = encode_fstring(&ev_json, StringEncoding::Utf8, true, &[]).unwrap();
        std::fs::write(events_dir.join("kill0"), ev_bytes).unwrap();

        let result = parse_match_summary_and_events(dir.path(), "YLDSTCHAN");
        assert_eq!(result.status, SummaryParseStatus::Parsed);
        let s = result.summary.unwrap();
        assert_eq!(s.rank, Some(7));
        assert_eq!(s.kills, Some(4));
        assert_eq!(s.headshots, Some(6));
        assert_eq!(s.teammates.len(), 2);
        assert_eq!(result.combat_events.len(), 1);
        assert_eq!(result.combat_events[0].time_ms, 115435);
        assert_eq!(result.combat_events[0].weapon, "QBZ95");
        assert!(result.combat_events[0].is_headshot);
    }

    #[test]
    fn handles_corrupt_summary_gracefully() {
        let dir = tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("data")).unwrap();
        std::fs::write(dir.path().join("data/ReplaySummary0"), b"corrupt-garbage").unwrap();
        let result = parse_match_summary_and_events(dir.path(), "Anyone");
        assert_eq!(result.status, SummaryParseStatus::Unavailable);
        assert!(result.summary.is_none());
    }

    #[test]
    fn parses_real_local_pubg_summary_if_present() {
        let Ok(local_app_data) = std::env::var("LOCALAPPDATA") else {
            return;
        };
        let demos = std::path::PathBuf::from(local_app_data)
            .join("TslGame")
            .join("Saved")
            .join("Demos");
        if !demos.is_dir() {
            return;
        }
        let Ok(mut entries) = std::fs::read_dir(&demos) else {
            return;
        };
        if let Some(Ok(first)) = entries.next() {
            let ri_path = first.path().join("PUBG.replayinfo");
            if let Ok(doc) = crate::replay_info::ReplayInfoDocument::from_file(&ri_path) {
                let res =
                    parse_match_summary_and_events(&first.path(), &doc.info.record_user_nick_name);
                assert_eq!(res.status, SummaryParseStatus::Parsed);
                assert!(res.summary.is_some());
            }
        }
    }
}
