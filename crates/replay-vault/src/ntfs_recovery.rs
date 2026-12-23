use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use chrono::{DateTime, TimeZone, Utc};
use replay_core::{
    IntegrityStatus, PatchSignature, ReplayInfoDocument, ReplayRecord, map_display_name,
    parse_folder_name,
};
use serde::{Deserialize, Serialize};
use walkdir::WalkDir;

use crate::backup_tx::backup_match_directory;
use crate::db::VaultDb;
use crate::error::{Result, VaultError};
use crate::fs_retry::remove_dir_all_with_retry;
use crate::paths::{VaultPaths, same_ntfs_volume};

const USA_SECTOR_STRIDE: usize = 512;
const MFT_FLAG_IN_USE: u16 = 0x0001;
const MFT_FLAG_IS_DIR: u16 = 0x0002;
const ATTR_STANDARD_INFORMATION: u32 = 0x10;
const ATTR_FILE_NAME: u32 = 0x30;
const ATTR_DATA: u32 = 0x80;
const ATTR_END: u32 = 0xFFFF_FFFF;
const FILETIME_UNIX_EPOCH_DIFF_100NS: u64 = 116_444_736_000_000_000;
const MFT_BITMAP_RECORD_ID: u64 = 6;
const MAX_RECOVERABLE_FILE_BYTES: u64 = 512 * 1024 * 1024; // 512 MiB sanity cap per file

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RecoverySourceKind {
    /// Clean snapshot inside Windows Volume Shadow Copy (`VSS`).
    ShadowCopy,
    /// Deleted replay folder still sitting inside Windows `$Recycle.Bin`.
    RecycleBin,
    /// Reconstructed directly from deleted NTFS `$MFT` records and unallocated clusters.
    NtfsMft,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum RecoveryGrade {
    /// 100% intact (Shadow Copy / Recycle Bin or all core clusters free in `$Bitmap`).
    Excellent,
    /// Core `PUBG.replayinfo` + `PUBG.demo` intact, minor auxiliary files missing/overwritten.
    Good,
    /// Some clusters of `PUBG.demo` or metadata were overwritten; best-effort recovery.
    Partial,
    /// Heavily overwritten or missing `PUBG.demo`.
    Poor,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataRun {
    /// Logical Cluster Number (`None` for NTFS sparse zero-filled runs).
    pub lcn: Option<u64>,
    pub cluster_count: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecoverableFileSpec {
    pub rel_path: String,
    pub mft_record_id: u64,
    pub size_bytes: u64,
    pub resident_data: Option<Vec<u8>>,
    pub data_runs: Vec<DataRun>,
    pub intact_clusters: u64,
    pub total_clusters: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeletedReplayCandidate {
    pub candidate_id: String,
    pub folder_name: String,
    pub source_kind: RecoverySourceKind,
    pub source_path: Option<PathBuf>,
    pub volume_device: Option<String>,
    pub grade: RecoveryGrade,
    pub intact_percent: f32,
    pub has_replayinfo: bool,
    pub has_demo: bool,
    pub file_count: usize,
    pub total_bytes: u64,
    pub already_in_vault: bool,
    pub already_in_demos: bool,
    pub map_code: Option<String>,
    pub map_display: String,
    pub game_mode: Option<String>,
    pub record_user_nick: Option<String>,
    pub duration_ms: Option<i64>,
    pub recorded_at: Option<DateTime<Utc>>,
    pub patch_signature: Option<PatchSignature>,
    pub files: Vec<RecoverableFileSpec>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RecoveryScanReport {
    pub candidates: Vec<DeletedReplayCandidate>,
    pub mft_scanned_records: u64,
    pub requires_admin_for_ntfs: bool,
    pub same_drive_warning: bool,
    pub warning_message: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RecoveryBatchReport {
    pub recovered_count: usize,
    pub imported_to_vault: Vec<ReplayRecord>,
    pub exported_paths: Vec<PathBuf>,
    pub failed: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NtfsBootSector {
    pub bytes_per_sector: usize,
    pub sectors_per_cluster: usize,
    pub cluster_size: usize,
    pub total_sectors: u64,
    pub mft_start_lcn: u64,
    pub mft_record_size: usize,
}

impl NtfsBootSector {
    pub fn parse(sector0: &[u8]) -> Result<Self> {
        if sector0.len() < 512 {
            return Err(VaultError::InvalidPackage(
                "NTFS boot sector buffer smaller than 512 bytes".into(),
            ));
        }
        if &sector0[3..11] != b"NTFS    " {
            return Err(VaultError::InvalidPackage(
                "volume is not formatted as NTFS".into(),
            ));
        }
        let bytes_per_sector = u16::from_le_bytes([sector0[11], sector0[12]]) as usize;
        if bytes_per_sector == 0 || !bytes_per_sector.is_power_of_two() {
            return Err(VaultError::InvalidPackage(format!(
                "invalid NTFS bytes_per_sector: {bytes_per_sector}"
            )));
        }
        let spc_raw = sector0[13];
        let sectors_per_cluster = if spc_raw == 0 {
            return Err(VaultError::InvalidPackage(
                "invalid NTFS sectors_per_cluster: 0".into(),
            ));
        } else if spc_raw <= 128 {
            spc_raw as usize
        } else {
            1usize << (256u32 - spc_raw as u32)
        };
        let cluster_size = bytes_per_sector
            .checked_mul(sectors_per_cluster)
            .ok_or_else(|| VaultError::InvalidPackage("NTFS cluster_size overflow".into()))?;
        let total_sectors = u64::from_le_bytes(sector0[40..48].try_into().unwrap());
        let mft_start_lcn = u64::from_le_bytes(sector0[48..56].try_into().unwrap());
        let cpmr = sector0[64] as i8;
        let mft_record_size = if cpmr > 0 {
            (cpmr as usize) * cluster_size
        } else {
            1usize << ((-cpmr) as u32)
        };
        if !(512..=16384).contains(&mft_record_size) {
            return Err(VaultError::InvalidPackage(format!(
                "unsupported NTFS MFT record size: {mft_record_size}"
            )));
        }
        Ok(Self {
            bytes_per_sector,
            sectors_per_cluster,
            cluster_size,
            total_sectors,
            mft_start_lcn,
            mft_record_size,
        })
    }
}

/// Applies NTFS Update Sequence Array (USA) fixups to a raw MFT record in-place.
pub fn apply_usa_fixup(record: &mut [u8]) -> bool {
    if record.len() < 48 || &record[0..4] != b"FILE" {
        return false;
    }
    let usa_offset = u16::from_le_bytes([record[4], record[5]]) as usize;
    let usa_count = u16::from_le_bytes([record[6], record[7]]) as usize;
    if usa_count < 2 || usa_offset + usa_count * 2 > record.len() {
        return false;
    }
    let usn = [record[usa_offset], record[usa_offset + 1]];
    for i in 1..usa_count {
        let sector_end = i * USA_SECTOR_STRIDE;
        if sector_end > record.len() {
            break;
        }
        let fix_pos = sector_end - 2;
        if record[fix_pos] != usn[0] || record[fix_pos + 1] != usn[1] {
            return false;
        }
        let orig_pos = usa_offset + i * 2;
        record[fix_pos] = record[orig_pos];
        record[fix_pos + 1] = record[orig_pos + 1];
    }
    true
}

/// Decodes NTFS non-resident attribute data runs (compressed mapping pairs).
pub fn parse_data_runs(bytes: &[u8]) -> Vec<DataRun> {
    let mut runs = Vec::new();
    let mut pos = 0usize;
    let mut current_lcn: i64 = 0;

    while pos < bytes.len() {
        let header = bytes[pos];
        if header == 0 {
            break;
        }
        let len_size = (header & 0x0F) as usize;
        let off_size = ((header >> 4) & 0x0F) as usize;
        pos += 1;

        if len_size == 0 || len_size > 8 || off_size > 8 || pos + len_size + off_size > bytes.len()
        {
            break;
        }

        let mut len_buf = [0u8; 8];
        len_buf[..len_size].copy_from_slice(&bytes[pos..pos + len_size]);
        let cluster_count = u64::from_le_bytes(len_buf);
        pos += len_size;

        if off_size == 0 {
            runs.push(DataRun {
                lcn: None,
                cluster_count,
            });
        } else {
            let sign_negative = (bytes[pos + off_size - 1] & 0x80) != 0;
            let mut off_buf = if sign_negative { [0xFFu8; 8] } else { [0u8; 8] };
            off_buf[..off_size].copy_from_slice(&bytes[pos..pos + off_size]);
            let delta = i64::from_le_bytes(off_buf);
            pos += off_size;

            current_lcn = current_lcn.saturating_add(delta);
            if current_lcn >= 0 {
                runs.push(DataRun {
                    lcn: Some(current_lcn as u64),
                    cluster_count,
                });
            }
        }
    }
    runs
}

#[derive(Debug, Clone)]
struct ParsedMftRecord {
    record_id: u64,
    is_dir: bool,
    base_record_id: Option<u64>,
    parent_id: Option<u64>,
    file_name: Option<String>,
    modified_at: Option<DateTime<Utc>>,
    data_size: u64,
    resident_data: Option<Vec<u8>>,
    data_runs: Vec<(u64, Vec<DataRun>)>, // (start_vcn, runs)
}

fn filetime_to_datetime(ft: u64) -> Option<DateTime<Utc>> {
    if ft < FILETIME_UNIX_EPOCH_DIFF_100NS {
        return None;
    }
    let unix_100ns = ft - FILETIME_UNIX_EPOCH_DIFF_100NS;
    let secs = (unix_100ns / 10_000_000) as i64;
    let nanos = ((unix_100ns % 10_000_000) * 100) as u32;
    Utc.timestamp_opt(secs, nanos).single()
}

fn parse_mft_record(record_id: u64, raw: &mut [u8]) -> Option<ParsedMftRecord> {
    if !apply_usa_fixup(raw) {
        return None;
    }
    let first_attr = u16::from_le_bytes([raw[20], raw[21]]) as usize;
    let flags = u16::from_le_bytes([raw[22], raw[23]]);
    let used_size = u32::from_le_bytes([raw[24], raw[25], raw[26], raw[27]]) as usize;
    let base_ref = u64::from_le_bytes(raw[32..40].try_into().ok()?) & 0x0000_FFFF_FFFF_FFFF;

    let limit = used_size.min(raw.len());
    if first_attr < 42 || first_attr >= limit {
        return None;
    }

    let mut parsed = ParsedMftRecord {
        record_id,
        is_dir: (flags & MFT_FLAG_IS_DIR) != 0,
        base_record_id: (base_ref != 0).then_some(base_ref),
        parent_id: None,
        file_name: None,
        modified_at: None,
        data_size: 0,
        resident_data: None,
        data_runs: Vec::new(),
    };

    let mut best_namespace: u8 = 2; // 2 = DOS short name (lowest priority)
    let mut offset = first_attr;

    while offset + 16 <= limit {
        let attr_type = u32::from_le_bytes([
            raw[offset],
            raw[offset + 1],
            raw[offset + 2],
            raw[offset + 3],
        ]);
        if attr_type == ATTR_END || attr_type == 0 {
            break;
        }
        let attr_len = u32::from_le_bytes([
            raw[offset + 4],
            raw[offset + 5],
            raw[offset + 6],
            raw[offset + 7],
        ]) as usize;
        if attr_len < 16 || offset + attr_len > limit {
            break;
        }

        let non_resident = raw[offset + 8];
        let name_len = raw[offset + 9];
        let attr_slice = &raw[offset..offset + attr_len];

        match attr_type {
            ATTR_STANDARD_INFORMATION if non_resident == 0 && attr_slice.len() >= 24 => {
                let val_len = u32::from_le_bytes(attr_slice[16..20].try_into().ok()?) as usize;
                let val_off = u16::from_le_bytes(attr_slice[20..22].try_into().ok()?) as usize;
                if val_off + val_len <= attr_slice.len() && val_len >= 16 {
                    let mod_ft =
                        u64::from_le_bytes(attr_slice[val_off + 8..val_off + 16].try_into().ok()?);
                    parsed.modified_at = filetime_to_datetime(mod_ft);
                }
            }
            ATTR_FILE_NAME if non_resident == 0 && attr_slice.len() >= 24 => {
                let val_len = u32::from_le_bytes(attr_slice[16..20].try_into().ok()?) as usize;
                let val_off = u16::from_le_bytes(attr_slice[20..22].try_into().ok()?) as usize;
                if val_off + val_len <= attr_slice.len() && val_len >= 66 {
                    let fn_body = &attr_slice[val_off..val_off + val_len];
                    let parent_id =
                        u64::from_le_bytes(fn_body[0..8].try_into().ok()?) & 0x0000_FFFF_FFFF_FFFF;
                    let fn_name_len = fn_body[64] as usize;
                    let namespace = fn_body[65];
                    let name_end = 66 + fn_name_len * 2;
                    if name_end <= fn_body.len() {
                        let should_take = parsed.file_name.is_none()
                            || (best_namespace == 2 && namespace != 2)
                            || (namespace == 1 || namespace == 3);
                        if should_take {
                            let units: Vec<u16> = fn_body[66..name_end]
                                .as_chunks::<2>()
                                .0
                                .iter()
                                .map(|&c| u16::from_le_bytes(c))
                                .collect();
                            let name = String::from_utf16_lossy(&units);
                            parsed.parent_id = Some(parent_id);
                            parsed.file_name = Some(name);
                            best_namespace = namespace;
                            if parsed.modified_at.is_none() {
                                let mod_ft = u64::from_le_bytes(fn_body[16..24].try_into().ok()?);
                                parsed.modified_at = filetime_to_datetime(mod_ft);
                            }
                        }
                    }
                }
            }
            ATTR_DATA if name_len == 0 => {
                // Unnamed default $DATA stream only (skip ADS streams)
                if non_resident == 0 && attr_slice.len() >= 24 {
                    let val_len = u32::from_le_bytes(attr_slice[16..20].try_into().ok()?) as usize;
                    let val_off = u16::from_le_bytes(attr_slice[20..22].try_into().ok()?) as usize;
                    if val_off + val_len <= attr_slice.len() {
                        parsed.data_size = val_len as u64;
                        parsed.resident_data =
                            Some(attr_slice[val_off..val_off + val_len].to_vec());
                    }
                } else if non_resident == 1 && attr_slice.len() >= 64 {
                    let start_vcn = u64::from_le_bytes(attr_slice[16..24].try_into().ok()?);
                    let run_off = u16::from_le_bytes(attr_slice[32..34].try_into().ok()?) as usize;
                    let real_size = u64::from_le_bytes(attr_slice[48..56].try_into().ok()?);
                    if start_vcn == 0 {
                        parsed.data_size = real_size;
                    }
                    if run_off < attr_slice.len() {
                        let runs = parse_data_runs(&attr_slice[run_off..]);
                        if !runs.is_empty() {
                            parsed.data_runs.push((start_vcn, runs));
                        }
                    }
                }
            }
            _ => {}
        }

        offset += attr_len;
    }

    Some(parsed)
}

/// Trait abstracting aligned raw block volume reads so both real Windows `\\.\C:` handles
/// and synthetic NTFS volume test images share the exact same recovery engine.
pub trait RawBlockReader {
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<usize>;
}

/// File-backed raw block reader (used for synthetic NTFS volume tests & disk images).
pub struct FileBlockReader {
    file: File,
}

impl FileBlockReader {
    pub fn new(file: File) -> Self {
        Self { file }
    }
}

impl RawBlockReader for FileBlockReader {
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<usize> {
        self.file.seek(SeekFrom::Start(offset))?;
        let mut total = 0usize;
        while total < buf.len() {
            let n = self.file.read(&mut buf[total..])?;
            if n == 0 {
                break;
            }
            total += n;
        }
        Ok(total)
    }
}

#[cfg(windows)]
pub struct WindowsVolumeReader {
    handle: isize,
    sector_size: usize,
}

#[cfg(windows)]
impl WindowsVolumeReader {
    /// Opens a Windows volume device (e.g. `\\.\C:`) strictly READ-ONLY for NTFS MFT scanning.
    pub fn open_readonly(volume_device: &str) -> Result<Self> {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Foundation::{GENERIC_READ, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::Storage::FileSystem::{
            CreateFileW, FILE_FLAG_SEQUENTIAL_SCAN, FILE_SHARE_DELETE, FILE_SHARE_READ,
            FILE_SHARE_WRITE, OPEN_EXISTING,
        };

        let wide: Vec<u16> = std::ffi::OsStr::new(volume_device)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let handle = unsafe {
            CreateFileW(
                wide.as_ptr(),
                GENERIC_READ,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_SEQUENTIAL_SCAN,
                std::ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(VaultError::Io(std::io::Error::last_os_error()));
        }
        Ok(Self {
            handle: handle as isize,
            sector_size: 4096, // safe alignment multiple of both 512 and 4096
        })
    }
}

#[cfg(windows)]
impl Drop for WindowsVolumeReader {
    fn drop(&mut self) {
        unsafe {
            use windows_sys::Win32::Foundation::CloseHandle;
            if self.handle != 0 {
                CloseHandle(self.handle as *mut std::ffi::c_void);
            }
        }
    }
}

#[cfg(windows)]
impl RawBlockReader for WindowsVolumeReader {
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<usize> {
        use windows_sys::Win32::Storage::FileSystem::{FILE_BEGIN, ReadFile, SetFilePointerEx};

        if buf.is_empty() {
            return Ok(0);
        }
        let align = self.sector_size as u64;
        let aligned_start = (offset / align) * align;
        let lead = (offset - aligned_start) as usize;
        let aligned_len = (lead + buf.len()).div_ceil(self.sector_size) * self.sector_size;

        let mut new_pos: i64 = 0;
        let seek_ok = unsafe {
            SetFilePointerEx(
                self.handle as *mut std::ffi::c_void,
                aligned_start as i64,
                &mut new_pos,
                FILE_BEGIN,
            )
        };
        if seek_ok == 0 {
            return Err(VaultError::Io(std::io::Error::last_os_error()));
        }

        let mut tmp = vec![0u8; aligned_len];
        let mut read_bytes: u32 = 0;
        let ok = unsafe {
            ReadFile(
                self.handle as *mut std::ffi::c_void,
                tmp.as_mut_ptr(),
                aligned_len as u32,
                &mut read_bytes,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(VaultError::Io(std::io::Error::last_os_error()));
        }
        let avail = (read_bytes as usize).saturating_sub(lead);
        let to_copy = avail.min(buf.len());
        buf[..to_copy].copy_from_slice(&tmp[lead..lead + to_copy]);
        Ok(to_copy)
    }
}

/// Checks if a filename matches any file belonging inside a PUBG replay folder.
fn is_pubg_replay_child_filename(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "pubg.replayinfo" | "pubg.demo" | "pubg.header" | "pubg.final" | "pubg.replayinfo.gdata"
    ) || lower.starts_with("checkpoint")
        || lower.starts_with("replaysummary")
        || lower.starts_with("kill")
        || lower.starts_with("dbno")
        || lower.starts_with("groggy")
        || lower.starts_with("etc")
        || lower.starts_with("recordtarget")
        || lower.starts_with("level")
        || lower.starts_with("event")
}

fn is_pubg_replay_subdir(name: &str) -> bool {
    name.eq_ignore_ascii_case("checkpoints")
        || name.eq_ignore_ascii_case("data")
        || name.eq_ignore_ascii_case("events")
}

fn read_runs_into_vec<R: RawBlockReader>(
    reader: &mut R,
    cluster_size: usize,
    runs: &[DataRun],
    real_size: u64,
) -> Result<Vec<u8>> {
    let target = real_size.min(MAX_RECOVERABLE_FILE_BYTES) as usize;
    let mut out = Vec::with_capacity(target);
    let mut remaining = target;

    for run in runs {
        if remaining == 0 {
            break;
        }
        let run_bytes = (run.cluster_count as usize)
            .saturating_mul(cluster_size)
            .min(remaining);
        if let Some(lcn) = run.lcn {
            let offset = lcn.saturating_mul(cluster_size as u64);
            let mut chunk = vec![0u8; run_bytes];
            let n = reader.read_at(offset, &mut chunk)?;
            out.extend_from_slice(&chunk[..n]);
            if n < run_bytes {
                out.resize(out.len() + (run_bytes - n), 0u8);
            }
        } else {
            out.resize(out.len() + run_bytes, 0u8);
        }
        remaining = remaining.saturating_sub(run_bytes);
    }
    out.truncate(target);
    Ok(out)
}

fn stream_runs_to_file<R: RawBlockReader>(
    reader: &mut R,
    cluster_size: usize,
    runs: &[DataRun],
    real_size: u64,
    dest_path: &Path,
) -> Result<u64> {
    if let Some(parent) = dest_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut out = File::create(dest_path)?;
    let mut remaining = real_size.min(MAX_RECOVERABLE_FILE_BYTES);
    let mut written = 0u64;
    let chunk_cap = (4 * 1024 * 1024 / cluster_size).max(1) * cluster_size;
    let mut buf = vec![0u8; chunk_cap];

    for run in runs {
        if remaining == 0 {
            break;
        }
        let mut run_remaining = run
            .cluster_count
            .saturating_mul(cluster_size as u64)
            .min(remaining);
        let mut cur_offset = run.lcn.map(|l| l.saturating_mul(cluster_size as u64));

        while run_remaining > 0 {
            let step = (run_remaining as usize).min(buf.len());
            if let Some(off) = cur_offset {
                let n = reader.read_at(off, &mut buf[..step])?;
                if n < step {
                    buf[n..step].fill(0);
                }
                out.write_all(&buf[..step])?;
                cur_offset = Some(off + step as u64);
            } else {
                buf[..step].fill(0);
                out.write_all(&buf[..step])?;
            }
            run_remaining -= step as u64;
            remaining -= step as u64;
            written += step as u64;
        }
    }
    out.flush()?;
    Ok(written)
}

struct ClusterBitmap {
    bytes: Vec<u8>,
}

impl ClusterBitmap {
    fn is_free(&self, lcn: u64) -> bool {
        let byte_idx = (lcn / 8) as usize;
        let bit_idx = (lcn % 8) as u8;
        match self.bytes.get(byte_idx) {
            Some(&b) => (b & (1u8 << bit_idx)) == 0,
            None => true,
        }
    }

    fn count_intact(&self, runs: &[DataRun]) -> (u64, u64) {
        let mut total = 0u64;
        let mut intact = 0u64;
        for run in runs {
            total += run.cluster_count;
            match run.lcn {
                None => intact += run.cluster_count,
                Some(start) => {
                    for offset in 0..run.cluster_count {
                        if self.is_free(start + offset) {
                            intact += 1;
                        }
                    }
                }
            }
        }
        (intact, total)
    }
}

/// Core generic NTFS `$MFT` scanner operating on any `RawBlockReader` (real volume or test image).
#[allow(clippy::too_many_arguments)]
pub fn scan_ntfs_mft_reader<R: RawBlockReader>(
    reader: &mut R,
    volume_device: Option<String>,
    demos_mft_id: Option<u64>,
    existing_demos_folders: &HashSet<String>,
    existing_vault_folders: &HashSet<String>,
    map_overrides: &HashMap<String, String>,
) -> Result<(Vec<DeletedReplayCandidate>, u64)> {
    let mut sector0 = [0u8; 512];
    reader.read_at(0, &mut sector0)?;
    let boot = NtfsBootSector::parse(&sector0)?;

    // Read MFT Record #0 ($MFT itself) to get the complete (possibly fragmented) MFT data runs
    let mft0_offset = boot.mft_start_lcn * boot.cluster_size as u64;
    let mut mft0_raw = vec![0u8; boot.mft_record_size];
    reader.read_at(mft0_offset, &mut mft0_raw)?;
    let mft0 = parse_mft_record(0, &mut mft0_raw)
        .ok_or_else(|| VaultError::InvalidPackage("failed to parse NTFS $MFT record #0".into()))?;

    let mft_runs: Vec<DataRun> = mft0.data_runs.into_iter().flat_map(|(_, r)| r).collect();
    if mft_runs.is_empty() {
        return Err(VaultError::InvalidPackage(
            "NTFS $MFT record #0 contains no data runs".into(),
        ));
    }

    // Stream through all $MFT runs in 4 MB chunks for speed & bounded memory
    let rec_size = boot.mft_record_size;
    let recs_per_chunk = (4 * 1024 * 1024 / rec_size).max(1);
    let mut chunk_buf = vec![0u8; recs_per_chunk * rec_size];

    let mut deleted_match_dirs: HashMap<u64, (String, Option<DateTime<Utc>>)> = HashMap::new();
    let mut deleted_subdirs: HashMap<u64, (u64, String)> = HashMap::new(); // id -> (parent_id, name)
    let mut deleted_files: HashMap<u64, ParsedMftRecord> = HashMap::new();
    let mut extension_runs: HashMap<u64, Vec<(u64, Vec<DataRun>)>> = HashMap::new();
    let mut bitmap_runs: Option<(Vec<DataRun>, u64)> = None;

    let mut current_record_id: u64 = 0;

    for run in &mft_runs {
        let total_run_bytes = run.cluster_count * boot.cluster_size as u64;
        let total_run_records = total_run_bytes / rec_size as u64;
        let Some(start_lcn) = run.lcn else {
            current_record_id += total_run_records;
            continue;
        };

        let mut run_byte_off = 0u64;
        while run_byte_off < total_run_bytes {
            let step_bytes = ((total_run_bytes - run_byte_off) as usize).min(chunk_buf.len());
            let step_aligned = (step_bytes / rec_size) * rec_size;
            if step_aligned == 0 {
                break;
            }
            let disk_off = start_lcn * boot.cluster_size as u64 + run_byte_off;
            let read_n = reader.read_at(disk_off, &mut chunk_buf[..step_aligned])?;
            let valid_recs = read_n / rec_size;

            for i in 0..valid_recs {
                let rec_id = current_record_id + i as u64;
                let rec_slice = &mut chunk_buf[i * rec_size..(i + 1) * rec_size];
                if &rec_slice[0..4] != b"FILE" {
                    continue;
                }

                // Capture $Bitmap (MFT record #6) for cluster overwrite assessment
                if rec_id == MFT_BITMAP_RECORD_ID {
                    if let Some(bm_rec) = parse_mft_record(rec_id, rec_slice) {
                        let runs: Vec<DataRun> =
                            bm_rec.data_runs.into_iter().flat_map(|(_, r)| r).collect();
                        if !runs.is_empty() {
                            bitmap_runs = Some((runs, bm_rec.data_size));
                        }
                    }
                    continue;
                }

                // Fast check: we only care about DELETED records (IN_USE == 0)
                let flags = u16::from_le_bytes([rec_slice[22], rec_slice[23]]);
                if (flags & MFT_FLAG_IN_USE) != 0 {
                    continue;
                }

                let Some(parsed) = parse_mft_record(rec_id, rec_slice) else {
                    continue;
                };

                // Extension record contributing extra non-resident $DATA runs to a base record
                if let Some(base_id) = parsed.base_record_id {
                    if !parsed.data_runs.is_empty() {
                        extension_runs
                            .entry(base_id)
                            .or_default()
                            .extend(parsed.data_runs);
                    }
                    continue;
                }

                let Some(name) = parsed.file_name.as_deref() else {
                    continue;
                };

                if parsed.is_dir {
                    let is_match_dir = name.starts_with("match.bro.")
                        || (demos_mft_id.is_some()
                            && parsed.parent_id == demos_mft_id
                            && name.contains("match."));
                    if is_match_dir {
                        deleted_match_dirs.insert(rec_id, (name.to_string(), parsed.modified_at));
                    } else if is_pubg_replay_subdir(name)
                        && let Some(pid) = parsed.parent_id
                    {
                        deleted_subdirs.insert(rec_id, (pid, name.to_ascii_lowercase()));
                    }
                } else if is_pubg_replay_child_filename(name) {
                    deleted_files.insert(rec_id, parsed);
                }
            }

            current_record_id += valid_recs as u64;
            run_byte_off += step_aligned as u64;
        }
    }

    // Merge extension record data runs into their base deleted file records
    for (base_id, extra) in extension_runs {
        if let Some(file_rec) = deleted_files.get_mut(&base_id) {
            file_rec.data_runs.extend(extra);
        }
    }

    // Load $Bitmap if small enough (<= 128 MB covers up to 4 TB of 4KB clusters!)
    let bitmap = bitmap_runs.and_then(|(runs, sz)| {
        if sz <= 128 * 1024 * 1024 {
            read_runs_into_vec(reader, boot.cluster_size, &runs, sz)
                .ok()
                .map(|bytes| ClusterBitmap { bytes })
        } else {
            None
        }
    });

    // Pass 2a: Pre-discover orphan match parent IDs whose directory MFT slot was already reused
    // by Windows, by looking for deleted `PUBG.replayinfo` or `PUBG.demo` records!
    for file_rec in deleted_files.values() {
        let Some(parent_id) = file_rec.parent_id else {
            continue;
        };
        let Some(fname) = file_rec.file_name.as_deref() else {
            continue;
        };
        if fname.eq_ignore_ascii_case("PUBG.replayinfo") || fname.eq_ignore_ascii_case("PUBG.demo")
        {
            deleted_match_dirs
                .entry(parent_id)
                .or_insert_with(|| (format!("recovered_mft_{parent_id}"), file_rec.modified_at));
        }
    }

    // Pass 2b: Group ALL deleted files & subdirectories under their owning match directory ID
    let mut grouped_files: HashMap<u64, Vec<(String, ParsedMftRecord)>> = HashMap::new();
    for (_, file_rec) in deleted_files {
        let Some(parent_id) = file_rec.parent_id else {
            continue;
        };
        let Some(fname) = file_rec.file_name.clone() else {
            continue;
        };

        if deleted_match_dirs.contains_key(&parent_id) {
            grouped_files
                .entry(parent_id)
                .or_default()
                .push((fname, file_rec));
        } else if let Some((grandparent_id, subdir_name)) = deleted_subdirs.get(&parent_id)
            && deleted_match_dirs.contains_key(grandparent_id)
        {
            let rel = format!("{subdir_name}/{fname}");
            grouped_files
                .entry(*grandparent_id)
                .or_default()
                .push((rel, file_rec));
        }
    }

    let mut candidates = Vec::new();
    for (dir_mft_id, (mut folder_name, dir_mtime)) in deleted_match_dirs {
        let Some(raw_files) = grouped_files.remove(&dir_mft_id) else {
            continue;
        };
        if raw_files.is_empty() {
            continue;
        }

        let mut file_specs = Vec::with_capacity(raw_files.len());
        let mut has_replayinfo = false;
        let mut has_demo = false;
        let mut total_bytes = 0u64;
        let mut total_clusters = 0u64;
        let mut intact_clusters = 0u64;
        let mut core_demo_intact_ratio = 0.0f32;
        let mut parsed_doc: Option<ReplayInfoDocument> = None;

        for (rel_path, mut rec) in raw_files {
            rec.data_runs.sort_by_key(|(vcn, _)| *vcn);
            let flat_runs: Vec<DataRun> = rec.data_runs.into_iter().flat_map(|(_, r)| r).collect();

            let (f_intact, f_total) = if rec.resident_data.is_some() {
                (1, 1)
            } else if let Some(bm) = &bitmap {
                bm.count_intact(&flat_runs)
            } else {
                let t: u64 = flat_runs.iter().map(|r| r.cluster_count).sum();
                (t, t)
            };

            total_clusters += f_total;
            intact_clusters += f_intact;
            total_bytes += rec.data_size;

            if rel_path.eq_ignore_ascii_case("PUBG.replayinfo") {
                has_replayinfo = true;
                let ri_bytes = if let Some(res) = &rec.resident_data {
                    Some(res.clone())
                } else if rec.data_size > 0 && rec.data_size < 1024 * 1024 {
                    read_runs_into_vec(reader, boot.cluster_size, &flat_runs, rec.data_size).ok()
                } else {
                    None
                };
                if let Some(bytes) = ri_bytes
                    && let Ok(doc) = ReplayInfoDocument::from_bytes(&bytes)
                {
                    if folder_name.starts_with("recovered_mft_")
                        && !doc.info.friendly_name.is_empty()
                    {
                        folder_name = if doc.info.record_user_id.is_empty()
                            || doc.info.friendly_name.contains("__USER__")
                        {
                            doc.info.friendly_name.clone()
                        } else {
                            format!(
                                "{}__USER__{}",
                                doc.info.friendly_name, doc.info.record_user_id
                            )
                        };
                    }
                    parsed_doc = Some(doc);
                }
            } else if rel_path.eq_ignore_ascii_case("PUBG.demo") {
                has_demo = true;
                core_demo_intact_ratio = if f_total > 0 {
                    f_intact as f32 / f_total as f32
                } else {
                    0.0
                };
            }

            file_specs.push(RecoverableFileSpec {
                rel_path,
                mft_record_id: rec.record_id,
                size_bytes: rec.data_size,
                resident_data: rec.resident_data,
                data_runs: flat_runs,
                intact_clusters: f_intact,
                total_clusters: f_total,
            });
        }

        // Require PUBG.demo to exist (a replay without PUBG.demo cannot be played back)
        // and skip folders that are still alive in the active Demos directory.
        if !has_demo || existing_demos_folders.contains(&folder_name) {
            continue;
        }

        let intact_percent = if total_clusters > 0 {
            (intact_clusters as f32 / total_clusters as f32) * 100.0
        } else {
            0.0
        };

        let grade = if has_replayinfo
            && has_demo
            && core_demo_intact_ratio >= 0.999
            && intact_percent >= 98.0
        {
            RecoveryGrade::Excellent
        } else if has_replayinfo && has_demo && core_demo_intact_ratio >= 0.95 {
            RecoveryGrade::Good
        } else if has_demo && core_demo_intact_ratio >= 0.50 {
            RecoveryGrade::Partial
        } else {
            RecoveryGrade::Poor
        };

        let tokens = parse_folder_name(&folder_name);
        let map_code = parsed_doc.as_ref().map(|d| d.info.map_name.clone());
        let map_display = map_code
            .as_deref()
            .map(|c| map_display_name(c, map_overrides))
            .unwrap_or_else(|| "알 수 없음".to_string());

        candidates.push(DeletedReplayCandidate {
            candidate_id: format!("ntfs:{dir_mft_id}"),
            already_in_vault: existing_vault_folders.contains(&folder_name),
            already_in_demos: existing_demos_folders.contains(&folder_name),
            folder_name,
            source_kind: RecoverySourceKind::NtfsMft,
            source_path: None,
            volume_device: volume_device.clone(),
            grade,
            intact_percent,
            has_replayinfo,
            has_demo,
            file_count: file_specs.len(),
            total_bytes,
            map_code,
            map_display,
            game_mode: parsed_doc
                .as_ref()
                .map(|d| d.info.mode.clone())
                .or_else(|| (!tokens.mode_token.is_empty()).then_some(tokens.mode_token)),
            record_user_nick: parsed_doc
                .as_ref()
                .map(|d| d.info.record_user_nick_name.clone()),
            duration_ms: parsed_doc.as_ref().map(|d| d.info.length_in_ms),
            recorded_at: parsed_doc.as_ref().map(|d| d.info.timestamp).or(dir_mtime),
            patch_signature: parsed_doc.as_ref().map(|d| d.info.patch_signature()),
            files: file_specs,
        });
    }

    candidates.sort_by(|a, b| {
        a.grade
            .cmp(&b.grade)
            .then_with(|| {
                b.intact_percent
                    .partial_cmp(&a.intact_percent)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .then_with(|| b.recorded_at.cmp(&a.recorded_at))
            .then_with(|| b.total_bytes.cmp(&a.total_bytes))
    });

    // Deduplicate multiple deleted MFT instances of the same match folder, keeping the best one
    let mut best_by_folder = HashSet::new();
    candidates.retain(|c| best_by_folder.insert(c.folder_name.clone()));

    Ok((candidates, current_record_id))
}

/// Scans Windows Volume Shadow Copies (VSS), `$Recycle.Bin`, AND the raw NTFS `$MFT`
/// for deleted PUBG replay directories.
pub fn scan_deleted_replays(
    demos_dir: &Path,
    vault_paths: &VaultPaths,
    db: Option<&VaultDb>,
    map_overrides: &HashMap<String, String>,
) -> RecoveryScanReport {
    let mut report = RecoveryScanReport::default();

    let existing_demos: HashSet<String> = fs::read_dir(demos_dir)
        .ok()
        .map(|rd| {
            rd.flatten()
                .filter(|e| e.path().is_dir())
                .map(|e| e.file_name().to_string_lossy().to_string())
                .collect()
        })
        .unwrap_or_default();

    let existing_vault: HashSet<String> = db
        .and_then(|d| d.list_replays().ok())
        .map(|list| list.into_iter().map(|r| r.folder_name).collect())
        .unwrap_or_default();

    report.same_drive_warning = same_ntfs_volume(demos_dir, &vault_paths.vault_root);

    // Layer 2: Windows Volume Shadow Copies & Recycle Bin (100% clean intact copies if present)
    let mut seen_names = HashSet::new();
    for cand in scan_vss_and_recycle_bin(demos_dir, &existing_demos, &existing_vault, map_overrides)
    {
        seen_names.insert(cand.folder_name.clone());
        report.candidates.push(cand);
    }

    // Layer 1: Raw NTFS $MFT scan on the volume hosting Demos
    #[cfg(windows)]
    {
        if let Some(vol_dev) = resolve_windows_volume_device(demos_dir) {
            let demos_mft_id = query_windows_mft_record_id(demos_dir);
            match WindowsVolumeReader::open_readonly(&vol_dev) {
                Ok(mut vol_reader) => {
                    match scan_ntfs_mft_reader(
                        &mut vol_reader,
                        Some(vol_dev),
                        demos_mft_id,
                        &existing_demos,
                        &existing_vault,
                        map_overrides,
                    ) {
                        Ok((ntfs_cands, scanned)) => {
                            report.mft_scanned_records = scanned;
                            for c in ntfs_cands {
                                if !seen_names.contains(&c.folder_name) {
                                    report.candidates.push(c);
                                }
                            }
                        }
                        Err(e) => {
                            report.warning_message = Some(format!("NTFS MFT 스캔 중 오류: {e}"));
                        }
                    }
                }
                Err(VaultError::Io(io_err)) if io_err.raw_os_error() == Some(5) => {
                    report.requires_admin_for_ntfs = true;
                    report.warning_message = Some(
                        "삭제된 파일의 NTFS MFT 정밀 스캔에는 관리자 권한이 필요합니다. 앱을 '관리자 권한으로 실행'해 주세요."
                            .to_string(),
                    );
                }
                Err(e) => {
                    report.warning_message =
                        Some(format!("볼륨 열기 실패 (관리자 권한 확인 필요): {e}"));
                }
            }
        }
    }

    report
}

fn scan_vss_and_recycle_bin(
    demos_dir: &Path,
    existing_demos: &HashSet<String>,
    existing_vault: &HashSet<String>,
    map_overrides: &HashMap<String, String>,
) -> Vec<DeletedReplayCandidate> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();

    #[cfg(windows)]
    {
        // Strip drive prefix (e.g. `C:\Users\...` -> `Users\...`) to probe VSS snapshots
        let demos_str = demos_dir.to_string_lossy();
        if let Some(rel_after_drive) = demos_str.get(3..) {
            for idx in 1..=64u32 {
                let vss_demos = PathBuf::from(format!(
                    "\\\\?\\GLOBALROOT\\Device\\HarddiskVolumeShadowCopy{idx}\\{rel_after_drive}"
                ));
                if !vss_demos.is_dir() {
                    continue;
                }
                if let Ok(rd) = fs::read_dir(&vss_demos) {
                    for entry in rd.flatten() {
                        let p = entry.path();
                        if !p.is_dir() {
                            continue;
                        }
                        let name = entry.file_name().to_string_lossy().to_string();
                        if !name.starts_with("match.bro.")
                            || existing_demos.contains(&name)
                            || !seen.insert(name.clone())
                        {
                            continue;
                        }
                        if let Some(cand) = build_directory_candidate(
                            format!("vss:{idx}:{name}"),
                            &p,
                            name,
                            RecoverySourceKind::ShadowCopy,
                            existing_demos,
                            existing_vault,
                            map_overrides,
                        ) {
                            out.push(cand);
                        }
                    }
                }
            }
        }

        // Check `$Recycle.Bin` on the Demos drive
        if let Some(drive_root) = demos_str.get(0..3) {
            let recycle_root = PathBuf::from(drive_root).join("$Recycle.Bin");
            if let Ok(sids) = fs::read_dir(&recycle_root) {
                for sid in sids.flatten() {
                    if let Ok(items) = fs::read_dir(sid.path()) {
                        for item in items.flatten() {
                            let p = item.path();
                            if !p.is_dir() || !p.join("PUBG.replayinfo").is_file() {
                                continue;
                            }
                            let Ok(doc) = ReplayInfoDocument::from_file(&p.join("PUBG.replayinfo"))
                            else {
                                continue;
                            };
                            let folder_name = if doc.info.record_user_id.is_empty() {
                                doc.info.friendly_name.clone()
                            } else {
                                format!(
                                    "{}__USER__{}",
                                    doc.info.friendly_name, doc.info.record_user_id
                                )
                            };
                            if folder_name.is_empty() || !seen.insert(folder_name.clone()) {
                                continue;
                            }
                            if let Some(cand) = build_directory_candidate(
                                format!("recycle:{}", item.file_name().to_string_lossy()),
                                &p,
                                folder_name,
                                RecoverySourceKind::RecycleBin,
                                existing_demos,
                                existing_vault,
                                map_overrides,
                            ) {
                                out.push(cand);
                            }
                        }
                    }
                }
            }
        }
    }

    let _ = (
        demos_dir,
        existing_demos,
        existing_vault,
        map_overrides,
        &mut seen,
    );
    out
}

fn build_directory_candidate(
    candidate_id: String,
    dir_path: &Path,
    folder_name: String,
    source_kind: RecoverySourceKind,
    existing_demos: &HashSet<String>,
    existing_vault: &HashSet<String>,
    map_overrides: &HashMap<String, String>,
) -> Option<DeletedReplayCandidate> {
    let ri_path = dir_path.join("PUBG.replayinfo");
    let doc = ReplayInfoDocument::from_file(&ri_path).ok()?;
    let mut file_count = 0usize;
    let mut total_bytes = 0u64;
    let has_demo = dir_path.join("PUBG.demo").is_file();

    for e in WalkDir::new(dir_path).into_iter().flatten() {
        if e.file_type().is_file() {
            file_count += 1;
            total_bytes += e.metadata().map(|m| m.len()).unwrap_or(0);
        }
    }

    let map_display = map_display_name(&doc.info.map_name, map_overrides);
    Some(DeletedReplayCandidate {
        candidate_id,
        already_in_vault: existing_vault.contains(&folder_name),
        already_in_demos: existing_demos.contains(&folder_name),
        folder_name,
        source_kind,
        source_path: Some(dir_path.to_path_buf()),
        volume_device: None,
        grade: if has_demo {
            RecoveryGrade::Excellent
        } else {
            RecoveryGrade::Partial
        },
        intact_percent: 100.0,
        has_replayinfo: true,
        has_demo,
        file_count,
        total_bytes,
        map_code: Some(doc.info.map_name.clone()),
        map_display,
        game_mode: Some(doc.info.mode.clone()),
        record_user_nick: Some(doc.info.record_user_nick_name.clone()),
        duration_ms: Some(doc.info.length_in_ms),
        recorded_at: Some(doc.info.timestamp),
        patch_signature: Some(doc.info.patch_signature()),
        files: Vec::new(),
    })
}

/// Recovers a single `DeletedReplayCandidate` from a `RawBlockReader` into `dest_match_dir`.
///
/// For candidates up to 256 MiB, buffers all raw cluster reads in memory BEFORE writing any file
/// to disk so recovering onto the same NTFS volume can never overwrite its own unallocated clusters.
pub fn reconstruct_ntfs_candidate_with_reader<R: RawBlockReader>(
    reader: &mut R,
    candidate: &DeletedReplayCandidate,
    dest_match_dir: &Path,
) -> Result<usize> {
    let mut sector0 = [0u8; 512];
    reader.read_at(0, &mut sector0)?;
    let boot = NtfsBootSector::parse(&sector0)?;

    const BUFFER_FIRST_LIMIT: u64 = 256 * 1024 * 1024;
    let buffer_all_first = candidate.total_bytes <= BUFFER_FIRST_LIMIT;

    let mut buffered_files: Vec<(PathBuf, Vec<u8>)> = Vec::new();
    let mut recovered_files = 0usize;

    if buffer_all_first {
        // Phase 1: Pure read-only extraction of every file's clusters into RAM
        for file_spec in &candidate.files {
            let safe_rel =
                crate::archive_zst::sanitize_archive_rel_path(Path::new(&file_spec.rel_path))?;
            if let Some(res_bytes) = &file_spec.resident_data {
                buffered_files.push((safe_rel, res_bytes.clone()));
            } else if !file_spec.data_runs.is_empty() {
                let data = read_runs_into_vec(
                    reader,
                    boot.cluster_size,
                    &file_spec.data_runs,
                    file_spec.size_bytes,
                )?;
                buffered_files.push((safe_rel, data));
            } else if file_spec.size_bytes == 0 {
                buffered_files.push((safe_rel, Vec::new()));
            }
        }

        // Phase 2: Write out buffered files safely after all source clusters have been read
        fs::create_dir_all(dest_match_dir)?;
        for (safe_rel, bytes) in buffered_files {
            let target = dest_match_dir.join(safe_rel);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&target, bytes)?;
            recovered_files += 1;
        }
    } else {
        fs::create_dir_all(dest_match_dir)?;
        for file_spec in &candidate.files {
            let safe_rel =
                crate::archive_zst::sanitize_archive_rel_path(Path::new(&file_spec.rel_path))?;
            let target = dest_match_dir.join(safe_rel);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            if let Some(res_bytes) = &file_spec.resident_data {
                fs::write(&target, res_bytes)?;
                recovered_files += 1;
            } else if !file_spec.data_runs.is_empty() {
                stream_runs_to_file(
                    reader,
                    boot.cluster_size,
                    &file_spec.data_runs,
                    file_spec.size_bytes,
                    &target,
                )?;
                recovered_files += 1;
            } else if file_spec.size_bytes == 0 {
                fs::write(&target, [])?;
                recovered_files += 1;
            }
        }
    }

    // Ensure PUBG.final sentinel exists if replayinfo is valid and not live
    let ri_path = dest_match_dir.join("PUBG.replayinfo");
    if let Ok(mut doc) = ReplayInfoDocument::from_file(&ri_path) {
        if doc.info.is_live {
            doc.set_is_live(false);
            let _ = doc.write_to_file(&ri_path);
        }
        let final_marker = dest_match_dir.join("PUBG.final");
        if !final_marker.exists() {
            let _ = fs::write(final_marker, []);
        }
    }

    Ok(recovered_files)
}

/// Recovers selected deleted replays either directly into the Vault (and SQLite index)
/// or into a caller-specified external output directory (recommended: separate drive).
pub fn recover_deleted_candidates(
    candidates: &[DeletedReplayCandidate],
    vault_paths: &VaultPaths,
    db: Option<&mut VaultDb>,
    import_to_vault: bool,
    output_dir: Option<&Path>,
) -> Result<RecoveryBatchReport> {
    let mut report = RecoveryBatchReport::default();
    let mut db_opt = db;

    for cand in candidates {
        let mut _stage_holder = None;
        let target_dir = if let Some(out_root) = output_dir {
            out_root.join(&cand.folder_name)
        } else {
            let td = tempfile::tempdir()?;
            let path = td.path().join(&cand.folder_name);
            _stage_holder = Some(td);
            path
        };

        let extract_res: Result<()> = match cand.source_kind {
            RecoverySourceKind::ShadowCopy | RecoverySourceKind::RecycleBin => {
                if let Some(src) = &cand.source_path {
                    copy_dir_recursive(src, &target_dir)?;
                    Ok(())
                } else {
                    Err(VaultError::ReplayNotFound(cand.folder_name.clone()))
                }
            }
            RecoverySourceKind::NtfsMft => {
                #[cfg(windows)]
                {
                    let Some(vol_dev) = cand.volume_device.as_deref() else {
                        return Err(VaultError::ReplayNotFound(
                            "missing volume device for NTFS candidate".into(),
                        ));
                    };
                    let mut reader = WindowsVolumeReader::open_readonly(vol_dev)?;
                    reconstruct_ntfs_candidate_with_reader(&mut reader, cand, &target_dir)?;
                    Ok(())
                }
                #[cfg(not(windows))]
                {
                    Err(VaultError::InvalidPackage(
                        "NTFS raw volume recovery is only supported on Windows".into(),
                    ))
                }
            }
        };

        if let Err(e) = extract_res {
            let _ = remove_dir_all_with_retry(&target_dir);
            report.failed.push(format!("{}: {e}", cand.folder_name));
            continue;
        }

        if import_to_vault {
            if let Some(db) = db_opt.as_deref_mut() {
                let integrity = match cand.grade {
                    RecoveryGrade::Excellent => IntegrityStatus::Verified,
                    RecoveryGrade::Good => IntegrityStatus::RepairedCopy,
                    RecoveryGrade::Partial | RecoveryGrade::Poor => {
                        IntegrityStatus::IncompleteCapture
                    }
                };
                match backup_match_directory(vault_paths, db, &target_dir, Some(integrity), None) {
                    Ok(outcome) => {
                        report.recovered_count += 1;
                        report.imported_to_vault.push(outcome.record);
                    }
                    Err(e) => {
                        report
                            .failed
                            .push(format!("{} (보관소 등록 실패): {e}", cand.folder_name));
                    }
                }
            } else {
                report.recovered_count += 1;
                report.exported_paths.push(target_dir);
            }
        } else {
            report.recovered_count += 1;
            report.exported_paths.push(target_dir);
        }
    }

    Ok(report)
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<()> {
    fs::create_dir_all(dst)?;
    for entry in WalkDir::new(src).into_iter().flatten() {
        let rel = entry.path().strip_prefix(src).unwrap_or(entry.path());
        if rel.as_os_str().is_empty() {
            continue;
        }
        let target = dst.join(rel);
        if entry.file_type().is_dir() {
            fs::create_dir_all(&target)?;
        } else if entry.file_type().is_file() {
            if let Some(p) = target.parent() {
                fs::create_dir_all(p)?;
            }
            fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

#[cfg(windows)]
fn resolve_windows_volume_device(path: &Path) -> Option<String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetVolumePathNameW;

    let target = if path.exists() {
        path
    } else {
        path.parent().unwrap_or(path)
    };
    let wide: Vec<u16> = target
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut out = vec![0u16; 260];
    let ok = unsafe { GetVolumePathNameW(wide.as_ptr(), out.as_mut_ptr(), out.len() as u32) };
    if ok == 0 {
        return None;
    }
    let end = out.iter().position(|&c| c == 0).unwrap_or(out.len());
    let root = String::from_utf16_lossy(&out[..end]);
    let trimmed = root.trim_end_matches('\\');
    if trimmed.len() == 2 && trimmed.ends_with(':') {
        Some(format!("\\\\.\\{trimmed}"))
    } else {
        None
    }
}

#[cfg(windows)]
fn query_windows_mft_record_id(path: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE, GetFileInformationByHandle, OPEN_EXISTING,
    };

    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let handle = CreateFileW(
            wide.as_ptr(),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            std::ptr::null_mut(),
        );
        if handle == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut info: BY_HANDLE_FILE_INFORMATION = std::mem::zeroed();
        let ok = GetFileInformationByHandle(handle, &mut info);
        CloseHandle(handle);
        if ok == 0 {
            return None;
        }
        let full_index = ((info.nFileIndexHigh as u64) << 32) | (info.nFileIndexLow as u64);
        Some(full_index & 0x0000_FFFF_FFFF_FFFF)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use replay_core::{StringEncoding, encode_fstring};
    use tempfile::tempdir;

    /// Builds a valid synthetic NTFS disk image with VBR, `$MFT`, `$Bitmap`,
    /// deleted `match.bro.*` directory, subdirectories (`checkpoints/`), resident & non-resident files.
    fn build_synthetic_ntfs_image(
        image_path: &Path,
        demo_payload: &[u8],
        replayinfo_bytes: &[u8],
        mark_demo_overwritten_in_bitmap: bool,
    ) {
        let cluster_size = 4096usize;
        let total_clusters = 64usize;
        let mut img = vec![0u8; total_clusters * cluster_size];

        // 1. NTFS Boot Sector (Sector 0)
        img[3..11].copy_from_slice(b"NTFS    ");
        img[11..13].copy_from_slice(&512u16.to_le_bytes()); // bytes_per_sector
        img[13] = 8; // sectors_per_cluster -> 4096B
        img[40..48].copy_from_slice(&((total_clusters * 8) as u64).to_le_bytes());
        img[48..56].copy_from_slice(&4u64.to_le_bytes()); // MFT starts at LCN 4
        img[64] = (-10i8) as u8; // MFT record size = 1024 bytes

        // Helper to write a resident attribute
        fn make_resident_attr(attr_type: u32, payload: &[u8]) -> Vec<u8> {
            let val_off = 24usize;
            let raw_len = val_off + payload.len();
            let aligned_len = raw_len.div_ceil(8) * 8;
            let mut a = vec![0u8; aligned_len];
            a[0..4].copy_from_slice(&attr_type.to_le_bytes());
            a[4..8].copy_from_slice(&(aligned_len as u32).to_le_bytes());
            a[8] = 0; // resident
            a[16..20].copy_from_slice(&(payload.len() as u32).to_le_bytes());
            a[20..22].copy_from_slice(&(val_off as u16).to_le_bytes());
            a[val_off..val_off + payload.len()].copy_from_slice(payload);
            a
        }

        // Helper to write a non-resident $DATA attribute with simple positive single/multi runs
        fn make_non_resident_data_attr(real_size: u64, runs_encoded: &[u8]) -> Vec<u8> {
            let run_off = 64usize;
            let raw_len = run_off + runs_encoded.len() + 1;
            let aligned_len = raw_len.div_ceil(8) * 8;
            let mut a = vec![0u8; aligned_len];
            a[0..4].copy_from_slice(&ATTR_DATA.to_le_bytes());
            a[4..8].copy_from_slice(&(aligned_len as u32).to_le_bytes());
            a[8] = 1; // non-resident
            a[32..34].copy_from_slice(&(run_off as u16).to_le_bytes());
            a[48..56].copy_from_slice(&real_size.to_le_bytes());
            a[run_off..run_off + runs_encoded.len()].copy_from_slice(runs_encoded);
            a[run_off + runs_encoded.len()] = 0; // terminator
            a
        }

        fn make_filename_attr(parent_id: u64, name: &str) -> Vec<u8> {
            let utf16: Vec<u16> = name.encode_utf16().collect();
            let mut body = vec![0u8; 66 + utf16.len() * 2];
            body[0..8].copy_from_slice(&parent_id.to_le_bytes());
            body[64] = utf16.len() as u8;
            body[65] = 3; // Win32 & DOS
            for (i, u) in utf16.iter().enumerate() {
                body[66 + i * 2..68 + i * 2].copy_from_slice(&u.to_le_bytes());
            }
            make_resident_attr(ATTR_FILE_NAME, &body)
        }

        fn write_mft_record(
            img: &mut [u8],
            mft_start_byte: usize,
            rec_id: usize,
            flags: u16,
            attrs: &[Vec<u8>],
        ) {
            let rec_size = 1024usize;
            let mut rec = vec![0u8; rec_size];
            rec[0..4].copy_from_slice(b"FILE");
            rec[4..6].copy_from_slice(&48u16.to_le_bytes()); // usa_offset
            rec[6..8].copy_from_slice(&3u16.to_le_bytes()); // usa_count (1 usn + 2 sectors)
            let first_attr = 56usize;
            rec[20..22].copy_from_slice(&(first_attr as u16).to_le_bytes());
            rec[22..24].copy_from_slice(&flags.to_le_bytes());

            let mut cur = first_attr;
            for a in attrs {
                rec[cur..cur + a.len()].copy_from_slice(a);
                cur += a.len();
            }
            rec[cur..cur + 4].copy_from_slice(&ATTR_END.to_le_bytes());
            cur += 4;
            rec[24..28].copy_from_slice(&(cur as u32).to_le_bytes());

            // Apply USA fixup encoding (store original last 2 bytes of sectors 0 & 1 into USA and stamp USN)
            let usn = [0x11u8, 0x22u8];
            rec[48..50].copy_from_slice(&usn);
            let s0_orig = [rec[510], rec[511]];
            let s1_orig = [rec[1022], rec[1023]];
            rec[50..52].copy_from_slice(&s0_orig);
            rec[52..54].copy_from_slice(&s1_orig);
            rec[510..512].copy_from_slice(&usn);
            rec[1022..1024].copy_from_slice(&usn);

            let off = mft_start_byte + rec_id * rec_size;
            img[off..off + rec_size].copy_from_slice(&rec);
        }

        let mft_start_byte = 4 * cluster_size;

        // MFT spans clusters 4..10 (6 clusters = 24 records)
        // Run encoding: header 0x11 (len_size=1, off_size=1), len=6, lcn=4
        write_mft_record(
            &mut img,
            mft_start_byte,
            0,
            MFT_FLAG_IN_USE,
            &[
                make_filename_attr(5, "$MFT"),
                make_non_resident_data_attr((6 * cluster_size) as u64, &[0x11, 6, 4]),
            ],
        );

        // $Bitmap at MFT record #6 -> stored at LCN 12 (1 cluster)
        let mut bitmap = vec![0u8; cluster_size];
        // Mark clusters 0..13 as allocated (in use)
        for c in 0..14usize {
            bitmap[c / 8] |= 1u8 << (c % 8);
        }
        if mark_demo_overwritten_in_bitmap {
            // Mark LCN 20 (where demo lives) as overwritten!
            bitmap[20 / 8] |= 1u8 << (20 % 8);
        }
        img[12 * cluster_size..13 * cluster_size].copy_from_slice(&bitmap);
        write_mft_record(
            &mut img,
            mft_start_byte,
            6,
            MFT_FLAG_IN_USE,
            &[
                make_filename_attr(5, "$Bitmap"),
                make_non_resident_data_attr(cluster_size as u64, &[0x11, 1, 12]),
            ],
        );

        // Active Demos dir at MFT #10
        write_mft_record(
            &mut img,
            mft_start_byte,
            10,
            MFT_FLAG_IN_USE | MFT_FLAG_IS_DIR,
            &[make_filename_attr(5, "Demos")],
        );

        // DELETED match directory at MFT #11 (flags = MFT_FLAG_IS_DIR only -> IN_USE=0!)
        let folder = "match.bro.official.pc-2018-44.steam.duo.as.2026.12.21.18.deleted01__USER__u1";
        write_mft_record(
            &mut img,
            mft_start_byte,
            11,
            MFT_FLAG_IS_DIR,
            &[make_filename_attr(10, folder)],
        );

        // DELETED PUBG.replayinfo at MFT #12 -> non-resident at LCN 18 (1 cluster)
        img[18 * cluster_size..18 * cluster_size + replayinfo_bytes.len()]
            .copy_from_slice(replayinfo_bytes);
        write_mft_record(
            &mut img,
            mft_start_byte,
            12,
            0, // deleted file
            &[
                make_filename_attr(11, "PUBG.replayinfo"),
                make_non_resident_data_attr(replayinfo_bytes.len() as u64, &[0x11, 1, 18]),
            ],
        );

        // DELETED PUBG.demo at MFT #13 -> non-resident across TWO fragmented runs:
        // Run 1: LCN 20 (2 clusters = 8192B), Run 2: negative delta -4 -> LCN 16 (1 cluster = 4096B)
        // Tests BOTH multi-run AND signed negative LCN delta decoding!
        let part1 = demo_payload.len().min(2 * cluster_size);
        img[20 * cluster_size..20 * cluster_size + part1].copy_from_slice(&demo_payload[..part1]);
        if demo_payload.len() > part1 {
            let part2 = demo_payload.len() - part1;
            img[16 * cluster_size..16 * cluster_size + part2]
                .copy_from_slice(&demo_payload[part1..]);
        }
        // Run 1: [0x11, 2, 20], Run 2: [0x11, 1, (-4i8) as u8] -> 20 + (-4) = 16!
        write_mft_record(
            &mut img,
            mft_start_byte,
            13,
            0,
            &[
                make_filename_attr(11, "PUBG.demo"),
                make_non_resident_data_attr(
                    demo_payload.len() as u64,
                    &[0x11, 2, 20, 0x11, 1, (-4i8) as u8],
                ),
            ],
        );

        // DELETED checkpoints subdir at MFT #14 + resident checkpoint0 at MFT #15
        write_mft_record(
            &mut img,
            mft_start_byte,
            14,
            MFT_FLAG_IS_DIR,
            &[make_filename_attr(11, "checkpoints")],
        );
        write_mft_record(
            &mut img,
            mft_start_byte,
            15,
            0,
            &[
                make_filename_attr(14, "checkpoint0"),
                make_resident_attr(ATTR_DATA, b"CHECKPOINT_RESIDENT_OK"),
            ],
        );

        fs::write(image_path, img).unwrap();
    }

    #[test]
    fn data_runs_decode_positive_negative_and_sparse() {
        // Run 1: len=2, lcn=+20; Run 2: len=1, lcn=-4 (=>16); Run 3: sparse len=3
        let raw = [0x11, 2, 20, 0x11, 1, (-4i8) as u8, 0x01, 3, 0x00];
        let runs = parse_data_runs(&raw);
        assert_eq!(
            runs,
            vec![
                DataRun {
                    lcn: Some(20),
                    cluster_count: 2
                },
                DataRun {
                    lcn: Some(16),
                    cluster_count: 1
                },
                DataRun {
                    lcn: None,
                    cluster_count: 3
                },
            ]
        );
    }

    #[test]
    fn scans_and_recovers_deleted_replay_from_synthetic_ntfs_image() {
        let dir = tempdir().unwrap();
        let img_path = dir.path().join("ntfs_test.img");

        let json = r#"{"LengthInMS":750000,"NetworkVersion":24313858,"Changelist":0,"FriendlyName":"match.bro.official.pc-2018-44.steam.duo.as.2026.12.21.18.deleted01","Timestamp":1797880443622,"bIsLive":false,"bIncomplete":false,"bShouldKeep":false,"GameVersion":"2612.1.2.7","Mode":"duo","RecordUserId":"u1","RecordUserNickName":"YLDSTCHAN","MapName":"Baltic_Main","bAllDeadOrWin":true}"#;
        let ri_bytes = encode_fstring(json, StringEncoding::Utf8, true, &[]).unwrap();
        let demo_payload: Vec<u8> = (0..10_000u32).map(|i| (i % 251) as u8).collect();

        build_synthetic_ntfs_image(&img_path, &demo_payload, &ri_bytes, false);

        let mut reader = FileBlockReader::new(File::open(&img_path).unwrap());
        let (cands, scanned) = scan_ntfs_mft_reader(
            &mut reader,
            None,
            Some(10),
            &HashSet::new(),
            &HashSet::new(),
            &HashMap::new(),
        )
        .unwrap();

        assert!(scanned >= 16);
        assert_eq!(cands.len(), 1);
        let c = &cands[0];
        assert_eq!(c.grade, RecoveryGrade::Excellent);
        assert_eq!(c.map_display, "에란겔");
        assert_eq!(c.record_user_nick.as_deref(), Some("YLDSTCHAN"));
        assert!(c.has_replayinfo);
        assert!(c.has_demo);
        assert_eq!(c.file_count, 3);

        // Reconstruct into output folder and verify byte-for-byte identity across fragmented negative-delta runs!
        let recovered_dir = dir.path().join("recovered").join(&c.folder_name);
        let n = reconstruct_ntfs_candidate_with_reader(&mut reader, c, &recovered_dir).unwrap();
        assert_eq!(n, 3);
        assert_eq!(
            fs::read(recovered_dir.join("PUBG.demo")).unwrap(),
            demo_payload
        );
        assert_eq!(
            fs::read(recovered_dir.join("PUBG.replayinfo")).unwrap(),
            ri_bytes
        );
        assert_eq!(
            fs::read(recovered_dir.join("checkpoints/checkpoint0")).unwrap(),
            b"CHECKPOINT_RESIDENT_OK"
        );
        assert!(recovered_dir.join("PUBG.final").is_file());

        // Also test overwritten-cluster detection via $Bitmap!
        let img_overwritten = dir.path().join("ntfs_overwritten.img");
        build_synthetic_ntfs_image(&img_overwritten, &demo_payload, &ri_bytes, true);
        let mut reader2 = FileBlockReader::new(File::open(&img_overwritten).unwrap());
        let (cands2, _) = scan_ntfs_mft_reader(
            &mut reader2,
            None,
            Some(10),
            &HashSet::new(),
            &HashSet::new(),
            &HashMap::new(),
        )
        .unwrap();
        assert_eq!(cands2[0].grade, RecoveryGrade::Partial);
        assert!(cands2[0].intact_percent < 100.0);
    }
}
