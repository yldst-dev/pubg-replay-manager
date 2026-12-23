use std::io::Cursor;
use std::path::Path;

use byteorder::{LittleEndian, ReadBytesExt, WriteBytesExt};
use chrono::{DateTime, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::error::{CoreError, Result};
use crate::model::{PatchSignature, StringEncoding};

/// Offset between Unreal FDateTime epoch (0001-01-01T00:00:00Z) and Unix epoch (1970-01-01T00:00:00Z)
/// in 100-nanosecond ticks.
const UNREAL_EPOCH_TICKS: i64 = 621_355_968_000_000_000;
const TICKS_PER_SECOND: i64 = 10_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JsonFormatStyle {
    UnrealPrettyCrlfTabs,
    PrettyLfSpaces,
    Compact,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayInfo {
    pub length_in_ms: i64,
    pub network_version: u32,
    pub changelist: u32,
    pub game_version: Option<String>,
    pub friendly_name: String,
    pub timestamp: DateTime<Utc>,
    pub is_live: bool,
    pub is_incomplete: bool,
    pub is_keep: bool,
    pub mode: String,
    pub record_user_id: String,
    pub record_user_nick_name: String,
    pub map_name: String,
    pub all_dead_or_win: bool,
}

impl ReplayInfo {
    pub fn patch_signature(&self) -> PatchSignature {
        PatchSignature::with_game_version(
            self.network_version,
            self.changelist,
            self.game_version.clone(),
        )
    }
}

/// Decoded Unreal FString wrapper plus trailing bytes after the string payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedFString {
    pub text: String,
    pub encoding: StringEncoding,
    pub has_null_terminator: bool,
    pub trailing_bytes: Vec<u8>,
}

/// Lossless round-trip representation of a `PUBG.replayinfo` file.
#[derive(Debug, Clone)]
pub struct ReplayInfoDocument {
    pub encoding: StringEncoding,
    pub has_null_terminator: bool,
    pub trailing_bytes: Vec<u8>,
    pub format_style: JsonFormatStyle,
    pub keep_field_key: String,
    pub all_dead_field_key: String,
    pub raw_fields: Map<String, Value>,
    pub info: ReplayInfo,
}

pub fn decode_fstring(bytes: &[u8]) -> Result<DecodedFString> {
    if bytes.len() < 4 {
        return Err(CoreError::BufferTooShort { len: bytes.len() });
    }
    let mut cursor = Cursor::new(bytes);
    let raw_len = cursor.read_i32::<LittleEndian>()?;
    let remaining = bytes.len() - 4;

    if raw_len == 0 {
        return Ok(DecodedFString {
            text: String::new(),
            encoding: StringEncoding::Utf8,
            has_null_terminator: false,
            trailing_bytes: bytes[4..].to_vec(),
        });
    }

    if raw_len > 0 {
        let payload_len = raw_len as usize;
        if payload_len > remaining {
            return Err(CoreError::InvalidFStringLength { raw_len, remaining });
        }
        let payload = &bytes[4..4 + payload_len];
        let trailing_bytes = bytes[4 + payload_len..].to_vec();
        let (trimmed, has_null_terminator) = match payload.strip_suffix(&[0u8]) {
            Some(stripped) => (stripped, true),
            None => (payload, false),
        };
        let text = String::from_utf8(trimmed.to_vec())?;
        Ok(DecodedFString {
            text,
            encoding: StringEncoding::Utf8,
            has_null_terminator,
            trailing_bytes,
        })
    } else {
        let char_count = raw_len
            .checked_neg()
            .ok_or(CoreError::InvalidFStringLength { raw_len, remaining })?
            as usize;
        let payload_len = char_count
            .checked_mul(2)
            .ok_or(CoreError::InvalidFStringLength { raw_len, remaining })?;
        if payload_len > remaining {
            return Err(CoreError::InvalidFStringLength { raw_len, remaining });
        }
        let payload = &bytes[4..4 + payload_len];
        let trailing_bytes = bytes[4 + payload_len..].to_vec();
        let mut units = Vec::with_capacity(char_count);
        for &chunk in payload.as_chunks::<2>().0 {
            units.push(u16::from_le_bytes(chunk));
        }
        let has_null_terminator = units.last() == Some(&0u16);
        if has_null_terminator {
            units.pop();
        }
        let text = String::from_utf16(&units)?;
        Ok(DecodedFString {
            text,
            encoding: StringEncoding::Utf16Le,
            has_null_terminator,
            trailing_bytes,
        })
    }
}

pub fn encode_fstring(
    text: &str,
    encoding: StringEncoding,
    has_null_terminator: bool,
    trailing_bytes: &[u8],
) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(4 + text.len() + trailing_bytes.len() + 4);
    match encoding {
        StringEncoding::Utf8 => {
            let mut payload = text.as_bytes().to_vec();
            if has_null_terminator {
                payload.push(0u8);
            }
            let len_i32 =
                i32::try_from(payload.len()).map_err(|_| CoreError::InvalidFStringLength {
                    raw_len: i32::MAX,
                    remaining: payload.len(),
                })?;
            out.write_i32::<LittleEndian>(len_i32)?;
            out.extend_from_slice(&payload);
        }
        StringEncoding::Utf16Le => {
            let mut units: Vec<u16> = text.encode_utf16().collect();
            if has_null_terminator {
                units.push(0u16);
            }
            let char_count =
                i32::try_from(units.len()).map_err(|_| CoreError::InvalidFStringLength {
                    raw_len: i32::MIN,
                    remaining: units.len() * 2,
                })?;
            out.write_i32::<LittleEndian>(-char_count)?;
            for u in units {
                out.write_u16::<LittleEndian>(u)?;
            }
        }
    }
    out.extend_from_slice(trailing_bytes);
    Ok(out)
}

fn detect_json_style(text: &str) -> JsonFormatStyle {
    if text.contains("\r\n\t") {
        JsonFormatStyle::UnrealPrettyCrlfTabs
    } else if text.contains('\n') {
        JsonFormatStyle::PrettyLfSpaces
    } else {
        JsonFormatStyle::Compact
    }
}

fn serialize_json_with_style(map: &Map<String, Value>, style: JsonFormatStyle) -> Result<String> {
    let value = Value::Object(map.clone());
    match style {
        JsonFormatStyle::Compact => Ok(serde_json::to_string(&value)?),
        JsonFormatStyle::PrettyLfSpaces => Ok(serde_json::to_string_pretty(&value)?),
        JsonFormatStyle::UnrealPrettyCrlfTabs => {
            let mut buf = Vec::new();
            let formatter = serde_json::ser::PrettyFormatter::with_indent(b"\t");
            let mut ser = serde_json::Serializer::with_formatter(&mut buf, formatter);
            value.serialize(&mut ser)?;
            let lf = String::from_utf8(buf)?;
            Ok(lf.replace('\n', "\r\n"))
        }
    }
}

pub fn parse_pubg_timestamp(val: Option<&Value>) -> DateTime<Utc> {
    match val {
        Some(Value::String(s)) => {
            if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
                return dt.with_timezone(&Utc);
            }
            if let Ok(n) = s.trim().parse::<i64>() {
                return parse_timestamp_i64(n);
            }
            Utc::now()
        }
        Some(Value::Number(num)) => {
            if let Some(n) = num.as_i64() {
                parse_timestamp_i64(n)
            } else {
                Utc::now()
            }
        }
        _ => Utc::now(),
    }
}

fn parse_timestamp_i64(n: i64) -> DateTime<Utc> {
    // Unreal Engine FDateTime ticks (100ns since 0001-01-01): ~6.38e17
    if n >= 500_000_000_000_000_000 {
        let unix_ticks = n - UNREAL_EPOCH_TICKS;
        let secs = unix_ticks.div_euclid(TICKS_PER_SECOND);
        let rem_ticks = unix_ticks.rem_euclid(TICKS_PER_SECOND) as u32;
        let nanos = rem_ticks * 100;
        return Utc
            .timestamp_opt(secs, nanos)
            .single()
            .unwrap_or_else(Utc::now);
    }
    // Unix milliseconds: ~1.7e12 (modern PUBG ReplayInfo Timestamp)
    if n >= 100_000_000_000 {
        return Utc
            .timestamp_millis_opt(n)
            .single()
            .unwrap_or_else(Utc::now);
    }
    // Unix seconds: ~1.7e9
    if n > 0 {
        return Utc.timestamp_opt(n, 0).single().unwrap_or_else(Utc::now);
    }
    Utc::now()
}

fn get_i64(map: &Map<String, Value>, key: &str) -> i64 {
    map.get(key).and_then(Value::as_i64).unwrap_or(0)
}

fn get_u32(map: &Map<String, Value>, key: &str) -> u32 {
    map.get(key)
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok())
        .unwrap_or(0)
}

fn get_bool(map: &Map<String, Value>, key: &str) -> Option<bool> {
    map.get(key).and_then(Value::as_bool)
}

fn get_str(map: &Map<String, Value>, key: &str) -> String {
    map.get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

impl ReplayInfoDocument {
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let decoded = decode_fstring(bytes)?;
        let format_style = detect_json_style(&decoded.text);
        let parsed: Value = serde_json::from_str(&decoded.text)?;
        let raw_fields = match parsed {
            Value::Object(map) => map,
            _ => return Err(CoreError::JsonNotObject),
        };

        let keep_field_key = if raw_fields.contains_key("bShouldKeep") {
            "bShouldKeep".to_string()
        } else if raw_fields.contains_key("bKeep") {
            "bKeep".to_string()
        } else {
            "bShouldKeep".to_string()
        };

        let all_dead_field_key = if raw_fields.contains_key("bAllDeadOrWin") {
            "bAllDeadOrWin".to_string()
        } else if raw_fields.contains_key("AllDeadOrWin") {
            "AllDeadOrWin".to_string()
        } else {
            "bAllDeadOrWin".to_string()
        };

        let info = Self::extract_info(&raw_fields, &keep_field_key, &all_dead_field_key);

        Ok(Self {
            encoding: decoded.encoding,
            has_null_terminator: decoded.has_null_terminator,
            trailing_bytes: decoded.trailing_bytes,
            format_style,
            keep_field_key,
            all_dead_field_key,
            raw_fields,
            info,
        })
    }

    pub fn from_file(path: &Path) -> Result<Self> {
        let bytes = std::fs::read(path)?;
        Self::from_bytes(&bytes)
    }

    fn extract_info(
        raw_fields: &Map<String, Value>,
        keep_field_key: &str,
        all_dead_field_key: &str,
    ) -> ReplayInfo {
        let game_version = raw_fields
            .get("GameVersion")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);

        ReplayInfo {
            length_in_ms: get_i64(raw_fields, "LengthInMS"),
            network_version: get_u32(raw_fields, "NetworkVersion"),
            changelist: get_u32(raw_fields, "Changelist"),
            game_version,
            friendly_name: get_str(raw_fields, "FriendlyName"),
            timestamp: parse_pubg_timestamp(raw_fields.get("Timestamp")),
            is_live: get_bool(raw_fields, "bIsLive").unwrap_or(false),
            is_incomplete: get_bool(raw_fields, "bIncomplete").unwrap_or(false),
            is_keep: get_bool(raw_fields, keep_field_key)
                .or_else(|| get_bool(raw_fields, "bShouldKeep"))
                .or_else(|| get_bool(raw_fields, "bKeep"))
                .unwrap_or(false),
            mode: get_str(raw_fields, "Mode"),
            record_user_id: get_str(raw_fields, "RecordUserId"),
            record_user_nick_name: get_str(raw_fields, "RecordUserNickName"),
            map_name: get_str(raw_fields, "MapName"),
            all_dead_or_win: get_bool(raw_fields, all_dead_field_key)
                .or_else(|| get_bool(raw_fields, "bAllDeadOrWin"))
                .or_else(|| get_bool(raw_fields, "AllDeadOrWin"))
                .unwrap_or(false),
        }
    }

    pub fn set_keep(&mut self, keep: bool) {
        self.raw_fields
            .insert(self.keep_field_key.clone(), Value::Bool(keep));
        self.info.is_keep = keep;
    }

    pub fn set_friendly_name(&mut self, name: impl Into<String>) {
        let name = name.into();
        self.raw_fields
            .insert("FriendlyName".to_string(), Value::String(name.clone()));
        self.info.friendly_name = name;
    }

    pub fn set_is_live(&mut self, is_live: bool) {
        self.raw_fields
            .insert("bIsLive".to_string(), Value::Bool(is_live));
        self.info.is_live = is_live;
    }

    pub fn set_incomplete(&mut self, incomplete: bool) {
        self.raw_fields
            .insert("bIncomplete".to_string(), Value::Bool(incomplete));
        self.info.is_incomplete = incomplete;
    }

    pub fn set_patch_signature(&mut self, sig: &PatchSignature) {
        self.raw_fields.insert(
            "NetworkVersion".to_string(),
            Value::Number(sig.network_version.into()),
        );
        self.raw_fields.insert(
            "Changelist".to_string(),
            Value::Number(sig.changelist.into()),
        );
        if let Some(gv) = &sig.game_version {
            self.raw_fields
                .insert("GameVersion".to_string(), Value::String(gv.clone()));
        }
        self.info.network_version = sig.network_version;
        self.info.changelist = sig.changelist;
        if sig.game_version.is_some() {
            self.info.game_version = sig.game_version.clone();
        }
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        let json = serialize_json_with_style(&self.raw_fields, self.format_style)?;
        encode_fstring(
            &json,
            self.encoding,
            self.has_null_terminator,
            &self.trailing_bytes,
        )
    }

    pub fn write_to_file(&self, path: &Path) -> Result<()> {
        let bytes = self.to_bytes()?;
        std::fs::write(path, bytes)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_unreal_json() -> String {
        concat!(
            "{\r\n",
            "\t\"LengthInMS\": 1109919,\r\n",
            "\t\"NetworkVersion\": 24313858,\r\n",
            "\t\"Changelist\": 0,\r\n",
            "\t\"FriendlyName\": \"match.bro.official.pc-2018-44.steam.duo.as.2026.12.21.18.0256e2ea\",\r\n",
            "\t\"Timestamp\": 1797880443622,\r\n",
            "\t\"bIsLive\": false,\r\n",
            "\t\"bIncomplete\": false,\r\n",
            "\t\"bShouldKeep\": false,\r\n",
            "\t\"GameVersion\": \"2612.1.2.7\",\r\n",
            "\t\"Mode\": \"duo\",\r\n",
            "\t\"RecordUserId\": \"408412201c148629b9c9d447e1d84e3e\",\r\n",
            "\t\"RecordUserNickName\": \"YLDSTCHAN\",\r\n",
            "\t\"MapName\": \"Savage_Main\",\r\n",
            "\t\"bAllDeadOrWin\": true,\r\n",
            "\t\"FutureUnknownField\": {\r\n",
            "\t\t\"nested\": [\r\n",
            "\t\t\t1,\r\n",
            "\t\t\t2,\r\n",
            "\t\t\t3\r\n",
            "\t\t]\r\n",
            "\t},\r\n",
            "\t\"MK3DReplayVerstion\": 100\r\n",
            "}"
        )
        .to_string()
    }

    #[test]
    fn roundtrip_utf8_byte_exact() {
        let json = sample_unreal_json();
        let original = encode_fstring(&json, StringEncoding::Utf8, true, &[0xDE, 0xAD]).unwrap();
        let doc = ReplayInfoDocument::from_bytes(&original).unwrap();
        assert_eq!(doc.encoding, StringEncoding::Utf8);
        assert_eq!(doc.trailing_bytes, vec![0xDE, 0xAD]);
        assert_eq!(doc.info.network_version, 24313858);
        assert_eq!(doc.info.game_version.as_deref(), Some("2612.1.2.7"));
        assert_eq!(doc.info.map_name, "Savage_Main");
        assert!(doc.info.all_dead_or_win);
        assert!(!doc.info.is_keep);

        let reencoded = doc.to_bytes().unwrap();
        assert_eq!(original, reencoded);
    }

    #[test]
    fn roundtrip_utf16le_korean_friendly_name_and_unknown_keys() {
        let json = r#"{"LengthInMS":900000,"NetworkVersion":851970,"Changelist":25123456,"FriendlyName":"에란겔 치킨 12킬","Timestamp":638700000000000000,"bIsLive":true,"bIncomplete":false,"bKeep":true,"Mode":"squad-fpp","RecordUserId":"u1","RecordUserNickName":"Tester","MapName":"Baltic_Main","AllDeadOrWin":true,"ExtraPatchedKey":"keep-me"}"#;
        let original = encode_fstring(json, StringEncoding::Utf16Le, true, &[0x01, 0x02]).unwrap();
        let mut doc = ReplayInfoDocument::from_bytes(&original).unwrap();
        assert_eq!(doc.encoding, StringEncoding::Utf16Le);
        assert_eq!(doc.keep_field_key, "bKeep");
        assert_eq!(doc.all_dead_field_key, "AllDeadOrWin");
        assert!(doc.info.is_keep);
        assert!(doc.info.is_live);
        assert_eq!(doc.info.friendly_name, "에란겔 치킨 12킬");

        doc.set_is_live(false);
        doc.set_keep(false);
        let rewritten = doc.to_bytes().unwrap();
        let reparsed = ReplayInfoDocument::from_bytes(&rewritten).unwrap();
        assert_eq!(reparsed.encoding, StringEncoding::Utf16Le);
        assert_eq!(reparsed.trailing_bytes, vec![0x01, 0x02]);
        assert!(!reparsed.info.is_live);
        assert!(!reparsed.info.is_keep);
        assert_eq!(
            reparsed.raw_fields.get("ExtraPatchedKey"),
            Some(&Value::String("keep-me".to_string()))
        );
    }

    #[test]
    fn parses_real_local_pubg_replayinfo_if_present() {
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
        let Ok(entries) = std::fs::read_dir(&demos) else {
            return;
        };
        for entry in entries.flatten().take(5) {
            let ri = entry.path().join("PUBG.replayinfo");
            if ri.is_file() {
                let raw = std::fs::read(&ri).unwrap();
                let doc = ReplayInfoDocument::from_bytes(&raw).unwrap();
                let reencoded = doc.to_bytes().unwrap();
                assert_eq!(raw, reencoded, "byte-exact roundtrip failed for {:?}", ri);
            }
        }
    }
}
