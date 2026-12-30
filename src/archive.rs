use crate::config::DuplicatePolicy;
use crate::safety::{
    apply_duplicate_policy, apply_safe_posix_mode, decode_entry_name_bytes, display_safe_name,
    ensure_confined_destination, has_bidi_override, prepare_extraction_root, read_archive_motw,
    write_extracted_motw, CollisionDetector, CollisionOutcome, FlagSeverity, LimitedReader,
    LinkSafetyChecker, SafetyFlag, SafetyFlagKind, SafetyLimits, ZipBombBreaker,
};
use crate::smart::{
    detect_available_ram_bytes, resolve_decoder_window_log_max, resolve_zstd_window_plan,
    scan_file_entropy, sort_for_solid_compression, SortableEntry, ZstdWindowPlan,
    DEFAULT_ZSTD_RAM_MB,
};
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine;
use bzip2::read::MultiBzDecoder;
use bzip2::write::BzEncoder;
use cael_core::storage::{open_verified_local_file, verify_save_target};
use cael_core::util::{
    has_ntfs_ads_colon, is_symlink_or_reparse_path, is_unc_or_device_path_str, strip_verbatim,
};
use flate2::read::MultiGzDecoder;
use flate2::write::GzEncoder;
use flate2::Compression as GzCompression;
use globset::{Glob, GlobSet, GlobSetBuilder};
use lzma_rust2::{XzOptions, XzReader, XzWriter};
use serde::{Deserialize, Serialize};
use sevenz_rust2::{
    encoder_options::Lzma2Options as SzLzma2Options, ArchiveEntry as SzArchiveEntry, ArchiveReader,
    ArchiveWriter, EncoderConfiguration, EncoderMethod, Password,
};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tar::{Archive as TarArchive, Builder as TarBuilder, EntryType, Header as TarHeader};
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod as ZipMethod, ZipArchive, ZipWriter};

pub const IO_COPY_BUF_BYTES: usize = 64 * 1024;
const PROGRESS_INTERVAL: Duration = Duration::from_millis(66);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArchiveFormat {
    Zip,
    SevenZ,
    Tar,
    TarGz,
    TarZst,
    TarBz2,
    TarXz,
}

impl ArchiveFormat {
    pub fn label(self) -> &'static str {
        match self {
            ArchiveFormat::Zip => "ZIP",
            ArchiveFormat::SevenZ => "7z",
            ArchiveFormat::Tar => "TAR",
            ArchiveFormat::TarGz => "TAR.GZ",
            ArchiveFormat::TarZst => "TAR.ZST",
            ArchiveFormat::TarBz2 => "TAR.BZ2",
            ArchiveFormat::TarXz => "TAR.XZ",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            ArchiveFormat::Zip => "zip",
            ArchiveFormat::SevenZ => "7z",
            ArchiveFormat::Tar => "tar",
            ArchiveFormat::TarGz => "tar.gz",
            ArchiveFormat::TarZst => "tar.zst",
            ArchiveFormat::TarBz2 => "tar.bz2",
            ArchiveFormat::TarXz => "tar.xz",
        }
    }

    pub fn is_solid_capable(self) -> bool {
        matches!(
            self,
            ArchiveFormat::SevenZ
                | ArchiveFormat::TarGz
                | ArchiveFormat::TarZst
                | ArchiveFormat::TarBz2
                | ArchiveFormat::TarXz
        )
    }

    pub fn from_id(id: &str) -> Option<Self> {
        match id.trim().to_ascii_lowercase().as_str() {
            "zip" => Some(ArchiveFormat::Zip),
            "7z" | "sevenz" | "seven_z" => Some(ArchiveFormat::SevenZ),
            "tar" => Some(ArchiveFormat::Tar),
            "tar.gz" | "tgz" | "tar_gz" => Some(ArchiveFormat::TarGz),
            "tar.zst" | "tzst" | "tar_zst" => Some(ArchiveFormat::TarZst),
            "tar.bz2" | "tbz2" | "tar_bz2" => Some(ArchiveFormat::TarBz2),
            "tar.xz" | "txz" | "tar_xz" => Some(ArchiveFormat::TarXz),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub enum ArchiveError {
    Io(String),
    FormatUnsupported(String),
    RarDeferred,
    SafetyBlocked(String),
    BombDetected(String),
    Cancelled,
    Corrupt(String),
    NotFound(String),
}

impl ArchiveError {
    pub fn message(&self) -> String {
        match self {
            ArchiveError::Io(s)
            | ArchiveError::FormatUnsupported(s)
            | ArchiveError::SafetyBlocked(s)
            | ArchiveError::BombDetected(s)
            | ArchiveError::Corrupt(s)
            | ArchiveError::NotFound(s) => s.clone(),
            ArchiveError::RarDeferred => {
                "RAR read-only support is deferred pending an open-source license audit. CaelZip does not bundle proprietary unrar.".to_string()
            }
            ArchiveError::Cancelled => "Operation cancelled.".to_string(),
        }
    }
}

impl std::fmt::Display for ArchiveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message())
    }
}

impl std::error::Error for ArchiveError {}

impl From<io::Error> for ArchiveError {
    fn from(e: io::Error) -> Self {
        if e.kind() == io::ErrorKind::NotFound {
            ArchiveError::NotFound(e.to_string())
        } else {
            ArchiveError::Io(e.to_string())
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryKind {
    File,
    Directory,
    Symlink,
    Hardlink,
    Other,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArchiveEntryInfo {
    pub index: usize,
    pub path: String,
    pub display_name: String,
    pub kind: EntryKind,
    pub size: u64,
    pub compressed_size: u64,
    pub ratio_percent: Option<u32>,
    pub mtime: Option<String>,
    pub crc32: Option<String>,
    pub method: String,
    pub link_target: Option<String>,
    pub invalid_utf8: bool,
    pub suspicious: bool,
    pub duplicate_skip: bool,
    pub flags: Vec<SafetyFlagKind>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PreflightReport {
    pub total_entries: usize,
    pub file_count: usize,
    pub dir_count: usize,
    pub link_count: usize,
    pub total_declared_bytes: u64,
    pub total_compressed_bytes: u64,
    pub overall_ratio: f64,
    pub has_motw: bool,
    pub blocked_count: usize,
    pub warning_count: usize,
    pub duplicate_count: usize,
    pub invalid_utf8_count: usize,
    pub flags: Vec<SafetyFlag>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InspectResult {
    pub archive_path: String,
    pub archive_display: String,
    pub archive_size_bytes: u64,
    pub format: ArchiveFormat,
    pub format_label: String,
    pub entries: Vec<ArchiveEntryInfo>,
    pub preflight: PreflightReport,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SmartCompressionOptions {
    pub auto_store: bool,
    pub similarity_sort: bool,
    pub zstd_long: bool,
    pub zstd_ram_mb: u32,
}

impl Default for SmartCompressionOptions {
    fn default() -> Self {
        Self {
            auto_store: true,
            similarity_sort: true,
            zstd_long: true,
            zstd_ram_mb: DEFAULT_ZSTD_RAM_MB,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateOptions {
    pub sources: Vec<PathBuf>,
    pub output_path: PathBuf,
    pub format: ArchiveFormat,
    pub level: u32,
    pub smart: SmartCompressionOptions,
    pub exclude_globs: Vec<String>,
    pub root_folder: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateReport {
    pub output_path: String,
    pub format_label: String,
    pub entries_written: usize,
    pub source_bytes: u64,
    pub archive_bytes: u64,
    pub stored_count: usize,
    pub compressed_count: usize,
    pub skipped_count: usize,
    pub skipped_reasons: Vec<String>,
    pub zstd_plan: Option<ZstdWindowPlan>,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtractOptions {
    pub duplicate_policy: DuplicatePolicy,
    pub selected_indices: Option<Vec<usize>>,
}

impl Default for ExtractOptions {
    fn default() -> Self {
        Self {
            duplicate_policy: DuplicatePolicy::SafeSkip,
            selected_indices: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtractReport {
    pub destination: String,
    pub extracted_files: usize,
    pub created_dirs: usize,
    pub skipped_entries: usize,
    pub blocked_entries: usize,
    pub bytes_written: u64,
    pub motw_propagated: bool,
    pub warnings: Vec<SafetyFlag>,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PreviewResult {
    Text {
        entry_path: String,
        content: String,
        truncated: bool,
        total_bytes: u64,
        is_markup_escaped: bool,
    },
    Image {
        entry_path: String,
        mime: String,
        data_uri: String,
        total_bytes: u64,
    },
    Binary {
        entry_path: String,
        total_bytes: u64,
        hex_sample: String,
        reason: String,
    },
    Blocked {
        entry_path: String,
        reason: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TestReport {
    pub archive_path: String,
    pub format_label: String,
    pub ok: bool,
    pub entries_tested: usize,
    pub bytes_verified: u64,
    pub failed_entries: Vec<String>,
    pub warnings: Vec<SafetyFlag>,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProgressSnapshot {
    pub phase: String,
    pub done: u64,
    pub total: u64,
    pub current_item: String,
}

/// Detects archive format from magic bytes first, falling back to file extension.
pub fn detect_format(path: &Path) -> Result<ArchiveFormat, ArchiveError> {
    let mut file = open_verified_local_file(path)?;
    let mut header = [0u8; 512];
    let n = file.read(&mut header)?;
    let h = &header[..n];

    // RAR4 / RAR5 magic
    if h.starts_with(&[0x52, 0x61, 0x72, 0x21, 0x1A, 0x07]) {
        return Err(ArchiveError::RarDeferred);
    }
    // ZIP (local header, empty archive EOCD, spanned archive)
    if h.starts_with(&[0x50, 0x4B, 0x03, 0x04])
        || h.starts_with(&[0x50, 0x4B, 0x05, 0x06])
        || h.starts_with(&[0x50, 0x4B, 0x07, 0x08])
    {
        return Ok(ArchiveFormat::Zip);
    }
    // 7z
    if h.starts_with(&[0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C]) {
        return Ok(ArchiveFormat::SevenZ);
    }
    // gzip
    if h.starts_with(&[0x1F, 0x8B]) {
        return Ok(ArchiveFormat::TarGz);
    }
    // zstd
    if h.starts_with(&[0x28, 0xB5, 0x2F, 0xFD]) {
        return Ok(ArchiveFormat::TarZst);
    }
    // bzip2
    if h.starts_with(b"BZh") {
        return Ok(ArchiveFormat::TarBz2);
    }
    // xz
    if h.starts_with(&[0xFD, 0x37, 0x7A, 0x58, 0x5A, 0x00]) {
        return Ok(ArchiveFormat::TarXz);
    }
    // POSIX ustar TAR magic at offset 257
    if h.len() >= 262 && &h[257..262] == b"ustar" {
        return Ok(ArchiveFormat::Tar);
    }

    // Fallback to extension.
    let lower = path
        .file_name()
        .map(|s| s.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if lower.ends_with(".rar") {
        return Err(ArchiveError::RarDeferred);
    }
    if lower.ends_with(".zip") {
        return Ok(ArchiveFormat::Zip);
    }
    if lower.ends_with(".7z") {
        return Ok(ArchiveFormat::SevenZ);
    }
    if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
        return Ok(ArchiveFormat::TarGz);
    }
    if lower.ends_with(".tar.zst") || lower.ends_with(".tzst") {
        return Ok(ArchiveFormat::TarZst);
    }
    if lower.ends_with(".tar.bz2") || lower.ends_with(".tbz2") {
        return Ok(ArchiveFormat::TarBz2);
    }
    if lower.ends_with(".tar.xz") || lower.ends_with(".txz") {
        return Ok(ArchiveFormat::TarXz);
    }
    if lower.ends_with(".tar") {
        return Ok(ArchiveFormat::Tar);
    }
    Err(ArchiveError::FormatUnsupported(
        "Unsupported archive format. Supported formats: .zip, .7z, .tar, .tar.gz/.tgz, .tar.zst, .tar.bz2, .tar.xz.".to_string(),
    ))
}

fn format_unix_time(secs: i64) -> Option<String> {
    OffsetDateTime::from_unix_timestamp(secs)
        .ok()
        .and_then(|dt| dt.format(&Rfc3339).ok())
}

fn format_ratio_percent(uncompressed: u64, compressed: u64) -> Option<u32> {
    if uncompressed == 0 {
        return None;
    }
    let saved = 100.0 * (1.0 - (compressed as f64) / (uncompressed as f64));
    let clamped = saved.round().clamp(-999.0, 100.0);
    if clamped < 0.0 {
        Some(0)
    } else {
        Some(clamped as u32)
    }
}

fn check_cancelled(cancel: &AtomicBool) -> Result<(), ArchiveError> {
    if cancel.load(Ordering::Relaxed) {
        Err(ArchiveError::Cancelled)
    } else {
        Ok(())
    }
}

struct ProgressThrottle {
    last: Instant,
}

impl ProgressThrottle {
    fn new() -> Self {
        Self {
            last: Instant::now() - PROGRESS_INTERVAL,
        }
    }

    fn emit<F>(&mut self, force: bool, phase: &str, done: u64, total: u64, item: &str, cb: &mut F)
    where
        F: FnMut(ProgressSnapshot),
    {
        if force || self.last.elapsed() >= PROGRESS_INTERVAL {
            self.last = Instant::now();
            cb(ProgressSnapshot {
                phase: phase.to_string(),
                done,
                total,
                current_item: display_safe_name(item),
            });
        }
    }
}

fn open_tar_decoder<'a>(
    file: File,
    format: ArchiveFormat,
    breaker: &'a mut ZipBombBreaker,
) -> Result<Box<dyn Read + 'a>, ArchiveError> {
    let file_len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let buf_reader = BufReader::with_capacity(IO_COPY_BUF_BYTES, file);
    let raw: Box<dyn Read> = match format {
        ArchiveFormat::Tar => Box::new(buf_reader),
        ArchiveFormat::TarGz => Box::new(MultiGzDecoder::new(buf_reader)),
        ArchiveFormat::TarBz2 => Box::new(MultiBzDecoder::new(buf_reader)),
        ArchiveFormat::TarZst => {
            let mut dec = zstd::stream::read::Decoder::new(buf_reader)
                .map_err(|e| ArchiveError::Corrupt(format!("Invalid zstd stream: {e}")))?;
            let max_log = resolve_decoder_window_log_max(
                DEFAULT_ZSTD_RAM_MB * 2,
                detect_available_ram_bytes(),
            );
            let _ = dec.window_log_max(max_log);
            Box::new(dec)
        }
        ArchiveFormat::TarXz => {
            let mem_kb = detect_available_ram_bytes()
                .map(|b| (b / 4 / 1024).clamp(64 * 1024, 512 * 1024) as u32)
                .unwrap_or(256 * 1024);
            Box::new(XzReader::new_mem_limit(buf_reader, true, mem_kb))
        }
        _ => {
            return Err(ArchiveError::FormatUnsupported(
                "Not a TAR archive format.".to_string(),
            ))
        }
    };
    let compressed_ref = if format == ArchiveFormat::Tar {
        0
    } else {
        file_len.max(1)
    };
    Ok(Box::new(LimitedReader::new(
        raw,
        breaker,
        compressed_ref,
        None,
    )))
}

fn open_tar_decoder_for_zstd_cap<'a>(
    file: File,
    format: ArchiveFormat,
    breaker: &'a mut ZipBombBreaker,
    zstd_cap_mb: u32,
    avail_ram_override: Option<u64>,
) -> Result<Box<dyn Read + 'a>, ArchiveError> {
    let file_len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let buf_reader = BufReader::with_capacity(IO_COPY_BUF_BYTES, file);
    let raw: Box<dyn Read> = match format {
        ArchiveFormat::TarZst => {
            let mut dec = zstd::stream::read::Decoder::new(buf_reader)
                .map_err(|e| ArchiveError::Corrupt(format!("Invalid zstd stream: {e}")))?;
            let max_log = resolve_decoder_window_log_max(
                zstd_cap_mb,
                avail_ram_override.or_else(detect_available_ram_bytes),
            );
            dec.window_log_max(max_log)
                .map_err(|e| ArchiveError::SafetyBlocked(format!("zstd window cap failed: {e}")))?;
            Box::new(dec)
        }
        other => return open_tar_decoder(buf_reader.into_inner(), other, breaker),
    };
    Ok(Box::new(LimitedReader::new(
        raw,
        breaker,
        file_len.max(1),
        None,
    )))
}

fn sevenz_mem_limit_kb() -> usize {
    detect_available_ram_bytes()
        .map(|b| (b / 4 / 1024).clamp(64 * 1024, 1024 * 1024) as usize)
        .unwrap_or(256 * 1024)
}

#[allow(clippy::too_many_arguments)]
fn record_entry_safety(
    raw_name: &str,
    invalid_utf8: bool,
    kind: &EntryKind,
    link_target: Option<&str>,
    size: u64,
    compressed_size: u64,
    limits: &SafetyLimits,
    links: &mut LinkSafetyChecker,
    collisions: &mut CollisionDetector,
    flags_out: &mut Vec<SafetyFlag>,
    blocked_count: &mut usize,
    warning_count: &mut usize,
    duplicate_count: &mut usize,
    invalid_utf8_count: &mut usize,
) -> (Vec<SafetyFlagKind>, bool, bool) {
    let mut entry_flags = Vec::new();
    let mut suspicious = false;
    let mut duplicate_skip = false;
    let disp = display_safe_name(raw_name);

    if invalid_utf8 {
        *invalid_utf8_count += 1;
        *blocked_count += 1;
        suspicious = true;
        entry_flags.push(SafetyFlagKind::InvalidUtf8);
        flags_out.push(SafetyFlag {
            kind: SafetyFlagKind::InvalidUtf8,
            severity: FlagSeverity::Block,
            entry_path: disp.clone(),
            detail: "Entry name contains invalid UTF-8 bytes.".to_string(),
        });
    }
    if has_bidi_override(raw_name) {
        *warning_count += 1;
        suspicious = true;
        entry_flags.push(SafetyFlagKind::BidiControl);
        flags_out.push(SafetyFlag {
            kind: SafetyFlagKind::BidiControl,
            severity: FlagSeverity::Warning,
            entry_path: disp.clone(),
            detail: "Entry name contains hidden BiDi override control characters.".to_string(),
        });
    }

    let validated = crate::safety::validate_entry_path(raw_name, invalid_utf8);
    match validated {
        Err(v) => {
            if !invalid_utf8 || v != crate::safety::PathViolation::InvalidUtf8 {
                *blocked_count += 1;
                suspicious = true;
                let k = v.flag_kind();
                entry_flags.push(k.clone());
                flags_out.push(SafetyFlag {
                    kind: k,
                    severity: FlagSeverity::Block,
                    entry_path: disp.clone(),
                    detail: v.message(),
                });
            }
        }
        Ok(rel) => match kind {
            EntryKind::Symlink => {
                suspicious = true;
                let tgt = link_target.unwrap_or("");
                match links.register_symlink(&rel, tgt) {
                    Ok(()) => {
                        *warning_count += 1;
                        entry_flags.push(SafetyFlagKind::SymlinkSkipped);
                        flags_out.push(SafetyFlag {
                            kind: SafetyFlagKind::SymlinkSkipped,
                            severity: FlagSeverity::Warning,
                            entry_path: disp.clone(),
                            detail: format!(
                                "Symbolic link (-> {}) will be skipped for safety.",
                                display_safe_name(tgt)
                            ),
                        });
                    }
                    Err(reason) => {
                        *blocked_count += 1;
                        entry_flags.push(SafetyFlagKind::SymlinkEscape);
                        flags_out.push(SafetyFlag {
                            kind: SafetyFlagKind::SymlinkEscape,
                            severity: FlagSeverity::Block,
                            entry_path: disp.clone(),
                            detail: reason,
                        });
                    }
                }
            }
            EntryKind::Hardlink => {
                suspicious = true;
                let tgt = link_target.unwrap_or("");
                match links.check_hardlink(&rel, tgt) {
                    Ok(()) => {
                        *warning_count += 1;
                        entry_flags.push(SafetyFlagKind::HardlinkSkipped);
                        flags_out.push(SafetyFlag {
                            kind: SafetyFlagKind::HardlinkSkipped,
                            severity: FlagSeverity::Warning,
                            entry_path: disp.clone(),
                            detail: format!(
                                "Hardlink (-> {}) will be skipped for safety.",
                                display_safe_name(tgt)
                            ),
                        });
                    }
                    Err(reason) => {
                        *blocked_count += 1;
                        entry_flags.push(SafetyFlagKind::HardlinkEscape);
                        flags_out.push(SafetyFlag {
                            kind: SafetyFlagKind::HardlinkEscape,
                            severity: FlagSeverity::Block,
                            entry_path: disp.clone(),
                            detail: reason,
                        });
                    }
                }
            }
            EntryKind::Other => {
                *blocked_count += 1;
                suspicious = true;
                entry_flags.push(SafetyFlagKind::SpecialNodeSkipped);
                flags_out.push(SafetyFlag {
                    kind: SafetyFlagKind::SpecialNodeSkipped,
                    severity: FlagSeverity::Block,
                    entry_path: disp.clone(),
                    detail: "Special filesystem node (FIFO/device) blocked.".to_string(),
                });
            }
            EntryKind::File | EntryKind::Directory => {
                if let Some(sym) = links.path_traverses_symlink(&rel) {
                    *blocked_count += 1;
                    suspicious = true;
                    entry_flags.push(SafetyFlagKind::SymlinkEscape);
                    flags_out.push(SafetyFlag {
                        kind: SafetyFlagKind::SymlinkEscape,
                        severity: FlagSeverity::Block,
                        entry_path: disp.clone(),
                        detail: format!("Entry traverses through symlink '{sym}'."),
                    });
                }
                let outcome = collisions.register(&rel, matches!(kind, EntryKind::Directory));
                match outcome {
                    CollisionOutcome::Unique => {}
                    CollisionOutcome::DuplicateExact(_) => {
                        *duplicate_count += 1;
                        *warning_count += 1;
                        duplicate_skip = true;
                        suspicious = true;
                        entry_flags.push(SafetyFlagKind::DuplicateExact);
                        flags_out.push(SafetyFlag {
                            kind: SafetyFlagKind::DuplicateExact,
                            severity: FlagSeverity::Warning,
                            entry_path: disp.clone(),
                            detail: "Exact duplicate entry (safe-skip default).".to_string(),
                        });
                    }
                    CollisionOutcome::DuplicateCaseFolded(orig) => {
                        *duplicate_count += 1;
                        *warning_count += 1;
                        duplicate_skip = true;
                        suspicious = true;
                        entry_flags.push(SafetyFlagKind::DuplicateCaseFolded);
                        flags_out.push(SafetyFlag {
                            kind: SafetyFlagKind::DuplicateCaseFolded,
                            severity: FlagSeverity::Warning,
                            entry_path: disp.clone(),
                            detail: format!(
                                "Case-folded collision with '{}' (safe-skip default).",
                                display_safe_name(&orig)
                            ),
                        });
                    }
                    CollisionOutcome::FileDirConflict(orig) => {
                        *blocked_count += 1;
                        duplicate_skip = true;
                        suspicious = true;
                        entry_flags.push(SafetyFlagKind::FileDirCollision);
                        flags_out.push(SafetyFlag {
                            kind: SafetyFlagKind::FileDirCollision,
                            severity: FlagSeverity::Block,
                            entry_path: disp.clone(),
                            detail: format!(
                                "File/directory collision with '{}'.",
                                display_safe_name(&orig)
                            ),
                        });
                    }
                }
            }
        },
    }

    if size >= limits.min_ratio_check_bytes {
        let ratio = size / compressed_size.max(1);
        if ratio > u64::from(limits.max_ratio) {
            *blocked_count += 1;
            suspicious = true;
            entry_flags.push(SafetyFlagKind::HighRatio);
            flags_out.push(SafetyFlag {
                kind: SafetyFlagKind::HighRatio,
                severity: FlagSeverity::Block,
                entry_path: disp,
                detail: format!(
                    "Declared ratio ({ratio}:1) exceeds safety limit ({}:1).",
                    limits.max_ratio
                ),
            });
        }
    }

    (entry_flags, suspicious, duplicate_skip)
}

/// Lists and security-scans an archive without extracting files to disk.
pub fn inspect_archive(path: &Path, limits: &SafetyLimits) -> Result<InspectResult, ArchiveError> {
    let format = detect_format(path)?;
    let has_motw = read_archive_motw(path).is_some();
    let file = open_verified_local_file(path)?;
    let archive_size_bytes = file.metadata().map(|m| m.len()).unwrap_or(0);

    let mut entries = Vec::new();
    let mut flags = Vec::new();
    let mut links = LinkSafetyChecker::new(limits.max_symlink_hops);
    let mut collisions = CollisionDetector::new();
    let mut blocked_count = 0usize;
    let mut warning_count = 0usize;
    let mut duplicate_count = 0usize;
    let mut invalid_utf8_count = 0usize;
    let mut file_count = 0usize;
    let mut dir_count = 0usize;
    let mut link_count = 0usize;
    let mut total_declared_bytes = 0u64;
    let mut total_compressed_bytes = 0u64;

    match format {
        ArchiveFormat::Zip => {
            let mut archive = ZipArchive::new(BufReader::with_capacity(IO_COPY_BUF_BYTES, file))
                .map_err(|e| ArchiveError::Corrupt(format!("Invalid ZIP archive: {e}")))?;
            if archive.len() as u64 > limits.max_entries {
                return Err(ArchiveError::BombDetected(format!(
                    "Archive has {} entries, exceeding limit {}.",
                    archive.len(),
                    limits.max_entries
                )));
            }
            for i in 0..archive.len() {
                let zf = archive
                    .by_index_raw(i)
                    .map_err(|e| ArchiveError::Corrupt(format!("ZIP entry {i} unreadable: {e}")))?;
                let (raw_name, invalid_utf8) = decode_entry_name_bytes(zf.name_raw());
                let kind = if zf.is_symlink() {
                    EntryKind::Symlink
                } else if zf.is_dir() {
                    EntryKind::Directory
                } else {
                    EntryKind::File
                };
                let link_target = None;
                let size = zf.size();
                let comp = zf.compressed_size();
                match kind {
                    EntryKind::File => file_count += 1,
                    EntryKind::Directory => dir_count += 1,
                    _ => link_count += 1,
                }
                total_declared_bytes = total_declared_bytes.saturating_add(size);
                total_compressed_bytes = total_compressed_bytes.saturating_add(comp);
                let (eflags, suspicious, dup_skip) = record_entry_safety(
                    &raw_name,
                    invalid_utf8,
                    &kind,
                    link_target,
                    size,
                    comp,
                    limits,
                    &mut links,
                    &mut collisions,
                    &mut flags,
                    &mut blocked_count,
                    &mut warning_count,
                    &mut duplicate_count,
                    &mut invalid_utf8_count,
                );
                let mtime = zf.last_modified().and_then(|dt| {
                    time::Date::from_calendar_date(
                        dt.year() as i32,
                        time::Month::try_from(dt.month()).ok()?,
                        dt.day(),
                    )
                    .ok()
                    .and_then(|d| d.with_hms(dt.hour(), dt.minute(), dt.second()).ok())
                    .and_then(|p| p.assume_utc().format(&Rfc3339).ok())
                });
                entries.push(ArchiveEntryInfo {
                    index: i,
                    path: raw_name.clone(),
                    display_name: display_safe_name(&raw_name),
                    kind,
                    size,
                    compressed_size: comp,
                    ratio_percent: format_ratio_percent(size, comp),
                    mtime,
                    crc32: Some(format!("{:08X}", zf.crc32())),
                    method: format!("{:?}", zf.compression()),
                    link_target: None,
                    invalid_utf8,
                    suspicious,
                    duplicate_skip: dup_skip,
                    flags: eflags,
                });
            }
        }
        ArchiveFormat::SevenZ => {
            let mem_kb = sevenz_mem_limit_kb();
            let mut reader = ArchiveReader::new_with_memory_limit(file, Password::empty(), mem_kb)
                .map_err(|e| ArchiveError::Corrupt(format!("Invalid 7z archive: {e}")))?;
            let files = &reader.archive().files;
            if files.len() as u64 > limits.max_entries {
                return Err(ArchiveError::BombDetected(format!(
                    "Archive has {} entries, exceeding limit {}.",
                    files.len(),
                    limits.max_entries
                )));
            }
            for (i, e) in files.iter().enumerate() {
                let raw_name = e.name().to_string();
                let kind = if e.is_directory() {
                    dir_count += 1;
                    EntryKind::Directory
                } else {
                    file_count += 1;
                    EntryKind::File
                };
                let size = e.size();
                let comp = if e.compressed_size == 0 && reader.archive().is_solid {
                    0
                } else {
                    e.compressed_size
                };
                total_declared_bytes = total_declared_bytes.saturating_add(size);
                total_compressed_bytes = total_compressed_bytes.saturating_add(comp);
                let ratio_comp = if comp == 0 && reader.archive().is_solid {
                    archive_size_bytes.max(1)
                } else {
                    comp
                };
                let (eflags, suspicious, dup_skip) = record_entry_safety(
                    &raw_name,
                    false,
                    &kind,
                    None,
                    size,
                    ratio_comp,
                    limits,
                    &mut links,
                    &mut collisions,
                    &mut flags,
                    &mut blocked_count,
                    &mut warning_count,
                    &mut duplicate_count,
                    &mut invalid_utf8_count,
                );
                let mtime = if e.has_last_modified_date {
                    let st: SystemTime = e.last_modified_date.into();
                    let dt = OffsetDateTime::from(st);
                    dt.format(&Rfc3339).ok()
                } else {
                    None
                };
                let crc32 = if e.has_crc {
                    Some(format!("{:08X}", e.crc))
                } else {
                    None
                };
                let method = if e.compressed_size == 0 && e.size() > 0 && reader.archive().is_solid
                {
                    "LZMA2 (Solid)".to_string()
                } else if e.compressed_size == e.size() && e.size() > 0 {
                    "Copy".to_string()
                } else {
                    "7z".to_string()
                };
                entries.push(ArchiveEntryInfo {
                    index: i,
                    path: raw_name.clone(),
                    display_name: display_safe_name(&raw_name),
                    kind,
                    size,
                    compressed_size: comp,
                    ratio_percent: if comp > 0 {
                        format_ratio_percent(size, comp)
                    } else {
                        None
                    },
                    mtime,
                    crc32,
                    method,
                    link_target: None,
                    invalid_utf8: false,
                    suspicious,
                    duplicate_skip: dup_skip,
                    flags: eflags,
                });
            }
            let _ = &mut reader;
        }
        ArchiveFormat::Tar
        | ArchiveFormat::TarGz
        | ArchiveFormat::TarZst
        | ArchiveFormat::TarBz2
        | ArchiveFormat::TarXz => {
            let mut breaker = ZipBombBreaker::new(limits.clone());
            let decoder = open_tar_decoder(file, format, &mut breaker)?;
            let mut tar = TarArchive::new(decoder);
            let tar_entries = tar
                .entries()
                .map_err(|e| ArchiveError::Corrupt(format!("Invalid TAR stream: {e}")))?;
            for (i, item) in tar_entries.enumerate() {
                if (i as u64) >= limits.max_entries {
                    return Err(ArchiveError::BombDetected(format!(
                        "TAR archive exceeds entry count limit ({}).",
                        limits.max_entries
                    )));
                }
                let entry =
                    item.map_err(|e| ArchiveError::Corrupt(format!("TAR entry error: {e}")))?;
                let (raw_name, invalid_utf8) = decode_entry_name_bytes(&entry.path_bytes());
                let etype = entry.header().entry_type();
                let kind = match etype {
                    EntryType::Regular | EntryType::Continuous => {
                        file_count += 1;
                        EntryKind::File
                    }
                    EntryType::Directory => {
                        dir_count += 1;
                        EntryKind::Directory
                    }
                    EntryType::Symlink => {
                        link_count += 1;
                        EntryKind::Symlink
                    }
                    EntryType::Link => {
                        link_count += 1;
                        EntryKind::Hardlink
                    }
                    _ => EntryKind::Other,
                };
                let link_target = entry
                    .link_name_bytes()
                    .map(|b| decode_entry_name_bytes(&b).0);
                let size = entry.header().size().unwrap_or(0);
                total_declared_bytes = total_declared_bytes.saturating_add(size);
                let (eflags, suspicious, dup_skip) = record_entry_safety(
                    &raw_name,
                    invalid_utf8,
                    &kind,
                    link_target.as_deref(),
                    size,
                    if format == ArchiveFormat::Tar {
                        size
                    } else {
                        archive_size_bytes.max(1)
                    },
                    limits,
                    &mut links,
                    &mut collisions,
                    &mut flags,
                    &mut blocked_count,
                    &mut warning_count,
                    &mut duplicate_count,
                    &mut invalid_utf8_count,
                );
                let mtime = entry
                    .header()
                    .mtime()
                    .ok()
                    .and_then(|s| format_unix_time(s as i64));
                entries.push(ArchiveEntryInfo {
                    index: i,
                    path: raw_name.clone(),
                    display_name: display_safe_name(&raw_name),
                    kind,
                    size,
                    compressed_size: 0,
                    ratio_percent: None,
                    mtime,
                    crc32: None,
                    method: format.label().to_string(),
                    link_target: link_target.map(|s| display_safe_name(&s)),
                    invalid_utf8,
                    suspicious,
                    duplicate_skip: dup_skip,
                    flags: eflags,
                });
            }
            total_compressed_bytes = archive_size_bytes;
        }
    }

    let overall_ratio = if total_compressed_bytes > 0 {
        (total_declared_bytes as f64) / (total_compressed_bytes as f64)
    } else if archive_size_bytes > 0 {
        (total_declared_bytes as f64) / (archive_size_bytes as f64)
    } else {
        1.0
    };
    if total_declared_bytes >= limits.min_ratio_check_bytes {
        let denom = if format.is_solid_capable() && format != ArchiveFormat::SevenZ {
            archive_size_bytes.max(1)
        } else {
            total_compressed_bytes.max(archive_size_bytes).max(1)
        };
        let ratio = (total_declared_bytes as f64) / (denom as f64);
        if ratio > f64::from(limits.max_ratio) {
            blocked_count += 1;
            flags.push(SafetyFlag {
                kind: SafetyFlagKind::HighRatio,
                severity: FlagSeverity::Block,
                entry_path: display_safe_name(&path.to_string_lossy()),
                detail: format!(
                    "Overall archive compression ratio ({ratio:.1}:1) exceeds safety limit ({}:1).",
                    limits.max_ratio
                ),
            });
        }
    }

    let path_str = path.to_string_lossy().to_string();
    Ok(InspectResult {
        archive_display: display_safe_name(&path_str),
        archive_path: path_str,
        archive_size_bytes,
        format,
        format_label: format.label().to_string(),
        preflight: PreflightReport {
            total_entries: entries.len(),
            file_count,
            dir_count,
            link_count,
            total_declared_bytes,
            total_compressed_bytes,
            overall_ratio,
            has_motw,
            blocked_count,
            warning_count,
            duplicate_count,
            invalid_utf8_count,
            flags,
        },
        entries,
    })
}

/// Tests `tar.zst` decompression strictly against a configured `window_log_max` RAM cap.
pub fn test_zstd_with_ram_cap(
    path: &Path,
    zstd_cap_mb: u32,
    avail_ram_override: Option<u64>,
    limits: &SafetyLimits,
) -> Result<(), ArchiveError> {
    let file = open_verified_local_file(path)?;
    let mut breaker = ZipBombBreaker::new(limits.clone());
    let mut dec = open_tar_decoder_for_zstd_cap(
        file,
        ArchiveFormat::TarZst,
        &mut breaker,
        zstd_cap_mb,
        avail_ram_override,
    )?;
    let mut sink = io::sink();
    io::copy(&mut dec, &mut sink).map_err(|e| ArchiveError::BombDetected(e.to_string()))?;
    Ok(())
}

struct CollectedSource {
    disk_path: PathBuf,
    rel_path: String,
    size: u64,
    is_dir: bool,
    auto_store: bool,
}

fn compile_exclusions(globs: &[String]) -> Result<GlobSet, ArchiveError> {
    let mut builder = GlobSetBuilder::new();
    for g in globs {
        let trimmed = g.trim();
        if trimmed.is_empty() {
            continue;
        }
        let compiled = Glob::new(trimmed).map_err(|e| {
            ArchiveError::FormatUnsupported(format!("Invalid glob '{trimmed}': {e}"))
        })?;
        builder.add(compiled);
    }
    builder
        .build()
        .map_err(|e| ArchiveError::FormatUnsupported(format!("Invalid exclusion globset: {e}")))
}

fn collect_sources(
    options: &CreateOptions,
    cancel: &AtomicBool,
) -> Result<(Vec<CollectedSource>, usize, Vec<String>), ArchiveError> {
    let exclusions = compile_exclusions(&options.exclude_globs)?;
    let root_prefix = options
        .root_folder
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(rp) = root_prefix {
        crate::safety::validate_entry_path(rp, false).map_err(|v| {
            ArchiveError::SafetyBlocked(format!("Invalid root folder: {}", v.message()))
        })?;
    }

    let mut out = Vec::new();
    let mut skipped_count = 0usize;
    let mut skipped_reasons = Vec::new();

    for src in &options.sources {
        check_cancelled(cancel)?;
        let raw = src.to_string_lossy();
        if is_unc_or_device_path_str(&raw) || has_ntfs_ads_colon(src) {
            skipped_count += 1;
            skipped_reasons.push(format!(
                "Blocked unsafe source: {}",
                display_safe_name(&raw)
            ));
            continue;
        }
        let Ok(meta) = std::fs::symlink_metadata(src) else {
            skipped_count += 1;
            skipped_reasons.push(format!("Missing source: {}", display_safe_name(&raw)));
            continue;
        };
        if is_symlink_or_reparse_path(src, &meta) {
            skipped_count += 1;
            skipped_reasons.push(format!(
                "Skipped symlink source: {}",
                display_safe_name(&raw)
            ));
            continue;
        }
        let base_name = src
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "item".to_string());
        if meta.file_type().is_file() {
            let rel = match root_prefix {
                Some(rp) => format!("{rp}/{base_name}"),
                None => base_name,
            };
            if exclusions.is_match(&rel) {
                continue;
            }
            let auto_store = if options.smart.auto_store {
                scan_file_entropy(src)
                    .map(|d| d.should_store())
                    .unwrap_or(false)
            } else {
                false
            };
            out.push(CollectedSource {
                disk_path: src.clone(),
                rel_path: rel,
                size: meta.len(),
                is_dir: false,
                auto_store,
            });
        } else if meta.file_type().is_dir() {
            let start_rel = match root_prefix {
                Some(rp) => format!("{rp}/{base_name}"),
                None => base_name,
            };
            walk_dir_safe(
                src,
                &start_rel,
                &exclusions,
                options.smart.auto_store,
                0,
                cancel,
                &mut out,
                &mut skipped_count,
                &mut skipped_reasons,
            )?;
        }
    }
    Ok((out, skipped_count, skipped_reasons))
}

#[allow(clippy::too_many_arguments)]
fn walk_dir_safe(
    dir: &Path,
    rel_dir: &str,
    exclusions: &GlobSet,
    auto_store_enabled: bool,
    depth: usize,
    cancel: &AtomicBool,
    out: &mut Vec<CollectedSource>,
    skipped_count: &mut usize,
    skipped_reasons: &mut Vec<String>,
) -> Result<(), ArchiveError> {
    if depth > 64 {
        *skipped_count += 1;
        skipped_reasons.push(format!("Depth limit hit at {}", display_safe_name(rel_dir)));
        return Ok(());
    }
    check_cancelled(cancel)?;
    let mut dir_entries: Vec<_> = std::fs::read_dir(dir)?.filter_map(|e| e.ok()).collect();
    dir_entries.sort_by_key(|e| e.file_name());
    if dir_entries.is_empty() && !exclusions.is_match(rel_dir) {
        out.push(CollectedSource {
            disk_path: dir.to_path_buf(),
            rel_path: format!("{rel_dir}/"),
            size: 0,
            is_dir: true,
            auto_store: false,
        });
        return Ok(());
    }
    for entry in dir_entries {
        check_cancelled(cancel)?;
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        let rel = format!("{rel_dir}/{name}");
        if exclusions.is_match(&rel) || exclusions.is_match(&name) {
            continue;
        }
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            *skipped_count += 1;
            continue;
        };
        if is_symlink_or_reparse_path(&path, &meta) {
            *skipped_count += 1;
            skipped_reasons.push(format!("Skipped symlink: {}", display_safe_name(&rel)));
            continue;
        }
        if meta.file_type().is_file() {
            let auto_store = if auto_store_enabled {
                scan_file_entropy(&path)
                    .map(|d| d.should_store())
                    .unwrap_or(false)
            } else {
                false
            };
            out.push(CollectedSource {
                disk_path: path,
                rel_path: rel,
                size: meta.len(),
                is_dir: false,
                auto_store,
            });
        } else if meta.file_type().is_dir() {
            walk_dir_safe(
                &path,
                &rel,
                exclusions,
                auto_store_enabled,
                depth + 1,
                cancel,
                out,
                skipped_count,
                skipped_reasons,
            )?;
        }
    }
    Ok(())
}

struct LazyLocalFileReader {
    path: PathBuf,
    file: Option<File>,
    done: bool,
}

impl LazyLocalFileReader {
    fn new(path: PathBuf) -> Self {
        Self {
            path,
            file: None,
            done: false,
        }
    }
}

impl Read for LazyLocalFileReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.done {
            return Ok(0);
        }
        if self.file.is_none() {
            self.file = Some(open_verified_local_file(&self.path)?);
        }
        let n = self.file.as_mut().unwrap().read(buf)?;
        if n == 0 {
            self.file = None;
            self.done = true;
        }
        Ok(n)
    }
}

struct TempArchiveGuard(Option<PathBuf>);

impl TempArchiveGuard {
    fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for TempArchiveGuard {
    fn drop(&mut self) {
        if let Some(p) = self.0.take() {
            let _ = std::fs::remove_file(p);
        }
    }
}

fn create_temp_sibling(dest: &Path) -> Result<(PathBuf, File), ArchiveError> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let final_dest =
        verify_save_target(dest, None).map_err(|e| ArchiveError::SafetyBlocked(e.to_string()))?;
    let parent = final_dest
        .parent()
        .ok_or_else(|| ArchiveError::SafetyBlocked("Output path missing parent.".to_string()))?;
    let pid = std::process::id();
    for _ in 0..16 {
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!(".caelzip-{pid}-{seq}.tmp"));
        match OpenOptions::new()
            .write(true)
            .read(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(f) => return Ok((candidate, f)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(ArchiveError::Io(e.to_string())),
        }
    }
    Err(ArchiveError::Io(
        "Failed to allocate temporary archive file.".to_string(),
    ))
}

/// Creates a standard-format archive with Smart Compression (entropy auto-`Store`,
/// deterministic similarity sorting, RAM-capped `zstd --long`) written via temp-then-rename.
pub fn create_archive<F>(
    options: &CreateOptions,
    cancel: &AtomicBool,
    mut on_progress: F,
) -> Result<CreateReport, ArchiveError>
where
    F: FnMut(ProgressSnapshot),
{
    let started = Instant::now();
    let final_dest = verify_save_target(&options.output_path, None)
        .map_err(|e| ArchiveError::SafetyBlocked(e.to_string()))?;
    let (mut items, skipped_count, skipped_reasons) = collect_sources(options, cancel)?;

    if options.smart.similarity_sort {
        sort_for_solid_compression(&mut items, |it| SortableEntry {
            rel_path: it.rel_path.clone(),
            size: it.size,
            already_compressed: it.auto_store,
        });
    } else {
        items.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    }

    let source_bytes: u64 = items.iter().filter(|i| !i.is_dir).map(|i| i.size).sum();
    let total_items = items.len() as u64;
    let stored_count = items.iter().filter(|i| !i.is_dir && i.auto_store).count();
    let compressed_count = items.iter().filter(|i| !i.is_dir && !i.auto_store).count();

    let (tmp_path, tmp_file) = create_temp_sibling(&final_dest)?;
    let mut guard = TempArchiveGuard(Some(tmp_path.clone()));
    let mut throttle = ProgressThrottle::new();
    let mut zstd_plan: Option<ZstdWindowPlan> = None;

    match options.format {
        ArchiveFormat::Zip => {
            let mut zw = ZipWriter::new(BufWriter::with_capacity(IO_COPY_BUF_BYTES, tmp_file));
            let level = options.level.clamp(0, 9) as i64;
            for (idx, it) in items.iter().enumerate() {
                check_cancelled(cancel)?;
                throttle.emit(
                    idx == 0,
                    "compress",
                    idx as u64,
                    total_items,
                    &it.rel_path,
                    &mut on_progress,
                );
                if it.is_dir {
                    let opts = SimpleFileOptions::default().compression_method(ZipMethod::Stored);
                    zw.add_directory(&it.rel_path, opts)
                        .map_err(|e| ArchiveError::Io(e.to_string()))?;
                } else {
                    let method = if level == 0 || (options.smart.auto_store && it.auto_store) {
                        ZipMethod::Stored
                    } else {
                        ZipMethod::Deflated
                    };
                    let opts = SimpleFileOptions::default()
                        .compression_method(method)
                        .compression_level(if method == ZipMethod::Stored {
                            None
                        } else {
                            Some(level)
                        });
                    zw.start_file(&it.rel_path, opts)
                        .map_err(|e| ArchiveError::Io(e.to_string()))?;
                    let mut src_f = open_verified_local_file(&it.disk_path)?;
                    io::copy(&mut src_f, &mut zw)?;
                }
            }
            let out_w = zw.finish().map_err(|e| ArchiveError::Io(e.to_string()))?;
            let f = out_w
                .into_inner()
                .map_err(|e| ArchiveError::Io(e.to_string()))?;
            f.sync_all()?;
        }
        ArchiveFormat::SevenZ => {
            let mut sz = ArchiveWriter::new(tmp_file)
                .map_err(|e| ArchiveError::Io(format!("7z init failed: {e}")))?;
            let level = options.level.clamp(0, 9);
            let mut solid_entries = Vec::new();
            let mut solid_readers: Vec<sevenz_rust2::SourceReader<LazyLocalFileReader>> =
                Vec::new();
            let mut copy_items = Vec::new();

            for (idx, it) in items.iter().enumerate() {
                check_cancelled(cancel)?;
                throttle.emit(
                    idx == 0,
                    "compress",
                    idx as u64,
                    total_items,
                    &it.rel_path,
                    &mut on_progress,
                );
                if it.is_dir {
                    sz.push_archive_entry::<File>(
                        SzArchiveEntry::new_directory(&it.rel_path),
                        None,
                    )
                    .map_err(|e| ArchiveError::Io(e.to_string()))?;
                } else if level == 0 || (options.smart.auto_store && it.auto_store) {
                    copy_items.push(it);
                } else {
                    solid_entries.push(SzArchiveEntry::from_path(
                        &it.disk_path,
                        it.rel_path.clone(),
                    ));
                    solid_readers.push(sevenz_rust2::SourceReader::new(LazyLocalFileReader::new(
                        it.disk_path.clone(),
                    )));
                }
            }

            if !solid_entries.is_empty() {
                let opts = SzLzma2Options::from_level(level.max(1));
                sz.set_content_methods(vec![EncoderConfiguration::new(EncoderMethod::LZMA2)
                    .with_options(sevenz_rust2::encoder_options::EncoderOptions::Lzma2(opts))]);
                sz.push_archive_entries(solid_entries, solid_readers)
                    .map_err(|e| ArchiveError::Io(format!("7z solid write failed: {e}")))?;
            }

            if !copy_items.is_empty() {
                sz.set_content_methods(vec![EncoderConfiguration::new(EncoderMethod::COPY)]);
                for it in copy_items {
                    check_cancelled(cancel)?;
                    let f = open_verified_local_file(&it.disk_path)?;
                    let entry = SzArchiveEntry::from_path(&it.disk_path, it.rel_path.clone());
                    sz.push_archive_entry(entry, Some(f))
                        .map_err(|e| ArchiveError::Io(format!("7z copy write failed: {e}")))?;
                }
            }

            let f = sz
                .finish()
                .map_err(|e| ArchiveError::Io(format!("7z finish failed: {e}")))?;
            f.sync_all()?;
        }
        ArchiveFormat::Tar
        | ArchiveFormat::TarGz
        | ArchiveFormat::TarZst
        | ArchiveFormat::TarBz2
        | ArchiveFormat::TarXz => {
            let level = options.level.clamp(0, 9);
            let out_buf = BufWriter::with_capacity(IO_COPY_BUF_BYTES, tmp_file);
            match options.format {
                ArchiveFormat::Tar => {
                    let mut tb = TarBuilder::new(out_buf);
                    write_tar_entries(&mut tb, &items, cancel, &mut throttle, &mut on_progress)?;
                    let w = tb.into_inner()?;
                    let f = w
                        .into_inner()
                        .map_err(|e| ArchiveError::Io(e.to_string()))?;
                    f.sync_all()?;
                }
                ArchiveFormat::TarGz => {
                    let enc = GzEncoder::new(out_buf, GzCompression::new(level));
                    let mut tb = TarBuilder::new(enc);
                    write_tar_entries(&mut tb, &items, cancel, &mut throttle, &mut on_progress)?;
                    let enc = tb.into_inner()?;
                    let w = enc.finish()?;
                    let f = w
                        .into_inner()
                        .map_err(|e| ArchiveError::Io(e.to_string()))?;
                    f.sync_all()?;
                }
                ArchiveFormat::TarBz2 => {
                    let enc = BzEncoder::new(out_buf, bzip2::Compression::new(level.max(1)));
                    let mut tb = TarBuilder::new(enc);
                    write_tar_entries(&mut tb, &items, cancel, &mut throttle, &mut on_progress)?;
                    let enc = tb.into_inner()?;
                    let w = enc.finish()?;
                    let f = w
                        .into_inner()
                        .map_err(|e| ArchiveError::Io(e.to_string()))?;
                    f.sync_all()?;
                }
                ArchiveFormat::TarZst => {
                    let zstd_level = map_level_to_zstd(level);
                    let plan = resolve_zstd_window_plan(
                        options.smart.zstd_ram_mb,
                        detect_available_ram_bytes(),
                        source_bytes,
                        options.smart.zstd_long,
                    );
                    let mut enc = zstd::stream::write::Encoder::new(out_buf, zstd_level)
                        .map_err(|e| ArchiveError::Io(format!("zstd init failed: {e}")))?;
                    let _ = enc.window_log(plan.window_log);
                    let _ = enc.long_distance_matching(plan.long_distance);
                    let _ = enc.include_checksum(true);
                    let mut tb = TarBuilder::new(enc);
                    write_tar_entries(&mut tb, &items, cancel, &mut throttle, &mut on_progress)?;
                    let enc = tb.into_inner()?;
                    let w = enc
                        .finish()
                        .map_err(|e| ArchiveError::Io(format!("zstd finish failed: {e}")))?;
                    let f = w
                        .into_inner()
                        .map_err(|e| ArchiveError::Io(e.to_string()))?;
                    f.sync_all()?;
                    zstd_plan = Some(plan);
                }
                ArchiveFormat::TarXz => {
                    let opts = XzOptions::with_preset(level.clamp(0, 9));
                    let enc = XzWriter::new(out_buf, opts)
                        .map_err(|e| ArchiveError::Io(format!("xz init failed: {e}")))?;
                    let mut tb = TarBuilder::new(enc);
                    write_tar_entries(&mut tb, &items, cancel, &mut throttle, &mut on_progress)?;
                    let enc = tb.into_inner()?;
                    let w = enc
                        .finish()
                        .map_err(|e| ArchiveError::Io(format!("xz finish failed: {e}")))?;
                    let f = w
                        .into_inner()
                        .map_err(|e| ArchiveError::Io(e.to_string()))?;
                    f.sync_all()?;
                }
                _ => unreachable!(),
            }
        }
    }

    let archive_bytes = std::fs::metadata(&tmp_path).map(|m| m.len()).unwrap_or(0);
    std::fs::rename(&tmp_path, &final_dest)?;
    guard.disarm();
    throttle.emit(
        true,
        "compress",
        total_items,
        total_items,
        "",
        &mut on_progress,
    );

    Ok(CreateReport {
        output_path: final_dest.to_string_lossy().to_string(),
        format_label: options.format.label().to_string(),
        entries_written: items.len(),
        source_bytes,
        archive_bytes,
        stored_count,
        compressed_count,
        skipped_count,
        skipped_reasons,
        zstd_plan,
        duration_ms: started.elapsed().as_millis() as u64,
    })
}

fn map_level_to_zstd(level: u32) -> i32 {
    match level {
        0 => 1,
        1 => 1,
        2 => 3,
        3 => 5,
        4 => 7,
        5 => 9,
        6 => 11,
        7 => 14,
        8 => 17,
        _ => 19,
    }
}

fn write_tar_entries<W: Write, F>(
    tb: &mut TarBuilder<W>,
    items: &[CollectedSource],
    cancel: &AtomicBool,
    throttle: &mut ProgressThrottle,
    on_progress: &mut F,
) -> Result<(), ArchiveError>
where
    F: FnMut(ProgressSnapshot),
{
    let total = items.len() as u64;
    for (idx, it) in items.iter().enumerate() {
        check_cancelled(cancel)?;
        throttle.emit(
            idx == 0,
            "compress",
            idx as u64,
            total,
            &it.rel_path,
            on_progress,
        );
        if it.is_dir {
            let mut hdr = TarHeader::new_gnu();
            hdr.set_entry_type(EntryType::Directory);
            hdr.set_size(0);
            hdr.set_mode(0o755);
            hdr.set_cksum();
            tb.append_data(&mut hdr, &it.rel_path, io::empty())?;
        } else {
            let mut src_f = open_verified_local_file(&it.disk_path)?;
            let meta = src_f.metadata()?;
            let mut hdr = TarHeader::new_gnu();
            hdr.set_entry_type(EntryType::Regular);
            hdr.set_size(meta.len());
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                hdr.set_mode(crate::safety::sanitize_posix_mode(
                    meta.permissions().mode(),
                ));
            }
            #[cfg(not(unix))]
            {
                hdr.set_mode(0o644);
            }
            if let Ok(mtime) = meta.modified() {
                if let Ok(dur) = mtime.duration_since(UNIX_EPOCH) {
                    hdr.set_mtime(dur.as_secs());
                }
            }
            hdr.set_cksum();
            tb.append_data(&mut hdr, &it.rel_path, &mut src_f)?;
        }
    }
    Ok(())
}

struct PartialFileGuard(Option<PathBuf>);
impl PartialFileGuard {
    fn disarm(&mut self) {
        self.0 = None;
    }
}
impl Drop for PartialFileGuard {
    fn drop(&mut self) {
        if let Some(p) = self.0.take() {
            let _ = std::fs::remove_file(p);
        }
    }
}

/// Safely extracts an archive beneath `dest_dir` with full zip-slip, link-escape,
/// duplicate-policy, zip-bomb, MOTW, and POSIX setuid/setgid protections.
pub fn extract_archive<F>(
    archive_path: &Path,
    dest_dir: &Path,
    options: &ExtractOptions,
    limits: &SafetyLimits,
    cancel: &AtomicBool,
    mut on_progress: F,
) -> Result<ExtractReport, ArchiveError>
where
    F: FnMut(ProgressSnapshot),
{
    let started = Instant::now();
    let format = detect_format(archive_path)?;
    let motw = read_archive_motw(archive_path);
    let canon_root = prepare_extraction_root(dest_dir)
        .map_err(|e| ArchiveError::SafetyBlocked(e.to_string()))?;
    let selected: Option<std::collections::HashSet<usize>> = options
        .selected_indices
        .as_ref()
        .map(|v| v.iter().copied().collect());

    let file = open_verified_local_file(archive_path)?;
    let archive_file_len = file.metadata().map(|m| m.len()).unwrap_or(1).max(1);
    let mut links = LinkSafetyChecker::new(limits.max_symlink_hops);
    let mut collisions = CollisionDetector::new();
    let mut breaker = ZipBombBreaker::new(limits.clone());
    let mut throttle = ProgressThrottle::new();

    let mut extracted_files = 0usize;
    let mut created_dirs = 0usize;
    let mut skipped_entries = 0usize;
    let mut blocked_entries = 0usize;
    let mut warnings = Vec::new();
    let mut motw_propagated = false;

    match format {
        ArchiveFormat::Zip => {
            let mut archive = ZipArchive::new(BufReader::with_capacity(IO_COPY_BUF_BYTES, file))
                .map_err(|e| ArchiveError::Corrupt(format!("Invalid ZIP archive: {e}")))?;
            let total = archive.len() as u64;
            for i in 0..archive.len() {
                check_cancelled(cancel)?;
                let mut zf = archive
                    .by_index(i)
                    .map_err(|e| ArchiveError::Corrupt(format!("ZIP entry {i} error: {e}")))?;
                let (raw_name, invalid_utf8) = decode_entry_name_bytes(zf.name_raw());
                throttle.emit(
                    i == 0,
                    "extract",
                    i as u64,
                    total,
                    &raw_name,
                    &mut on_progress,
                );
                if selected.as_ref().is_some_and(|s| !s.contains(&i)) {
                    continue;
                }
                let is_symlink = zf.is_symlink();
                let is_dir = zf.is_dir();
                let rel = match crate::safety::validate_entry_path(&raw_name, invalid_utf8) {
                    Ok(r) => r,
                    Err(v) => {
                        blocked_entries += 1;
                        warnings.push(SafetyFlag {
                            kind: v.flag_kind(),
                            severity: FlagSeverity::Block,
                            entry_path: display_safe_name(&raw_name),
                            detail: v.message(),
                        });
                        continue;
                    }
                };
                if is_symlink {
                    skipped_entries += 1;
                    let mut tgt = String::new();
                    let _ = zf.by_ref().take(4096).read_to_string(&mut tgt);
                    let _ = links.register_symlink(&rel, tgt.trim());
                    warnings.push(SafetyFlag {
                        kind: SafetyFlagKind::SymlinkSkipped,
                        severity: FlagSeverity::Warning,
                        entry_path: display_safe_name(&raw_name),
                        detail: "Symbolic link skipped during extraction.".to_string(),
                    });
                    continue;
                }
                if links.path_traverses_symlink(&rel).is_some() {
                    blocked_entries += 1;
                    warnings.push(SafetyFlag {
                        kind: SafetyFlagKind::SymlinkEscape,
                        severity: FlagSeverity::Block,
                        entry_path: display_safe_name(&raw_name),
                        detail: "Blocked entry traversing through a symlink path.".to_string(),
                    });
                    continue;
                }
                let (resolved_rel, col) =
                    apply_duplicate_policy(options.duplicate_policy, &mut collisions, &rel, is_dir);
                let Some(dest_rel) = resolved_rel else {
                    skipped_entries += 1;
                    warnings.push(SafetyFlag {
                        kind: match col {
                            CollisionOutcome::DuplicateCaseFolded(_) => {
                                SafetyFlagKind::DuplicateCaseFolded
                            }
                            CollisionOutcome::FileDirConflict(_) => {
                                SafetyFlagKind::FileDirCollision
                            }
                            _ => SafetyFlagKind::DuplicateExact,
                        },
                        severity: FlagSeverity::Warning,
                        entry_path: display_safe_name(&raw_name),
                        detail: "Skipped duplicate or colliding entry.".to_string(),
                    });
                    continue;
                };
                let declared = zf.size();
                let compressed = zf.compressed_size();
                breaker
                    .register_entry_header(declared, compressed)
                    .map_err(ArchiveError::BombDetected)?;

                let dest_path = ensure_confined_destination(&canon_root, &dest_rel, is_dir)
                    .map_err(|e| ArchiveError::SafetyBlocked(e.to_string()))?;
                if is_dir {
                    created_dirs += 1;
                    continue;
                }
                let mut out_file = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&dest_path)?;
                let mut partial = PartialFileGuard(Some(dest_path.clone()));
                let mut limited =
                    LimitedReader::new(&mut zf, &mut breaker, compressed, Some(declared))
                        .with_declared_check(true);
                if let Err(e) = io::copy(&mut limited, &mut out_file) {
                    let msg = limited.aborted_reason.unwrap_or_else(|| e.to_string());
                    return Err(ArchiveError::BombDetected(msg));
                }
                drop(out_file);
                partial.disarm();
                if let Some(mode) = zf.unix_mode() {
                    apply_safe_posix_mode(&dest_path, mode);
                }
                if let Some(ref m) = motw {
                    write_extracted_motw(&dest_path, m);
                    motw_propagated = true;
                }
                extracted_files += 1;
            }
        }
        ArchiveFormat::SevenZ => {
            let mem_kb = sevenz_mem_limit_kb();
            let mut reader = ArchiveReader::new_with_memory_limit(file, Password::empty(), mem_kb)
                .map_err(|e| ArchiveError::Corrupt(format!("Invalid 7z archive: {e}")))?;
            let total = reader.archive().files.len() as u64;
            let mut idx = 0usize;
            let mut fatal_err: Option<ArchiveError> = None;

            let res = reader.for_each_entries(|entry, data_reader| {
                let cur_idx = idx;
                idx += 1;
                if cancel.load(Ordering::Relaxed) {
                    fatal_err = Some(ArchiveError::Cancelled);
                    return Ok(false);
                }
                let raw_name = entry.name().to_string();
                throttle.emit(
                    cur_idx == 0,
                    "extract",
                    cur_idx as u64,
                    total,
                    &raw_name,
                    &mut on_progress,
                );
                if selected.as_ref().is_some_and(|s| !s.contains(&cur_idx)) {
                    return Ok(true);
                }
                let is_dir = entry.is_directory();
                let rel = match crate::safety::validate_entry_path(&raw_name, false) {
                    Ok(r) => r,
                    Err(v) => {
                        blocked_entries += 1;
                        warnings.push(SafetyFlag {
                            kind: v.flag_kind(),
                            severity: FlagSeverity::Block,
                            entry_path: display_safe_name(&raw_name),
                            detail: v.message(),
                        });
                        return Ok(true);
                    }
                };
                let (resolved_rel, col) =
                    apply_duplicate_policy(options.duplicate_policy, &mut collisions, &rel, is_dir);
                let Some(dest_rel) = resolved_rel else {
                    skipped_entries += 1;
                    warnings.push(SafetyFlag {
                        kind: match col {
                            CollisionOutcome::DuplicateCaseFolded(_) => {
                                SafetyFlagKind::DuplicateCaseFolded
                            }
                            CollisionOutcome::FileDirConflict(_) => {
                                SafetyFlagKind::FileDirCollision
                            }
                            _ => SafetyFlagKind::DuplicateExact,
                        },
                        severity: FlagSeverity::Warning,
                        entry_path: display_safe_name(&raw_name),
                        detail: "Skipped duplicate or colliding entry.".to_string(),
                    });
                    return Ok(true);
                };
                let comp_for_ratio = if entry.compressed_size == 0 && entry.size() > 0 {
                    archive_file_len
                } else {
                    entry.compressed_size
                };
                if let Err(msg) = breaker.register_entry_header(entry.size(), comp_for_ratio) {
                    fatal_err = Some(ArchiveError::BombDetected(msg));
                    return Ok(false);
                }
                let dest_path = match ensure_confined_destination(&canon_root, &dest_rel, is_dir) {
                    Ok(p) => p,
                    Err(e) => {
                        fatal_err = Some(ArchiveError::SafetyBlocked(e.to_string()));
                        return Ok(false);
                    }
                };
                if is_dir {
                    created_dirs += 1;
                    return Ok(true);
                }
                let mut out_file = match OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&dest_path)
                {
                    Ok(f) => f,
                    Err(e) => {
                        fatal_err = Some(ArchiveError::Io(e.to_string()));
                        return Ok(false);
                    }
                };
                let mut partial = PartialFileGuard(Some(dest_path.clone()));
                let mut limited = LimitedReader::new(
                    data_reader,
                    &mut breaker,
                    comp_for_ratio,
                    Some(entry.size()),
                )
                .with_declared_check(true);
                if let Err(e) = io::copy(&mut limited, &mut out_file) {
                    let msg = limited.aborted_reason.unwrap_or_else(|| e.to_string());
                    fatal_err = Some(ArchiveError::BombDetected(msg));
                    return Ok(false);
                }
                drop(out_file);
                partial.disarm();
                if entry.has_windows_attributes && (entry.windows_attributes & 0x8000) != 0 {
                    apply_safe_posix_mode(&dest_path, entry.windows_attributes >> 16);
                }
                if let Some(ref m) = motw {
                    write_extracted_motw(&dest_path, m);
                    motw_propagated = true;
                }
                extracted_files += 1;
                Ok(true)
            });
            if let Some(err) = fatal_err {
                return Err(err);
            }
            res.map_err(|e| ArchiveError::Corrupt(format!("7z extraction failed: {e}")))?;
        }
        ArchiveFormat::Tar
        | ArchiveFormat::TarGz
        | ArchiveFormat::TarZst
        | ArchiveFormat::TarBz2
        | ArchiveFormat::TarXz => {
            let mut tar_breaker = ZipBombBreaker::new(limits.clone());
            let decoder = open_tar_decoder(file, format, &mut tar_breaker)?;
            let mut tar = TarArchive::new(decoder);
            let entries = tar
                .entries()
                .map_err(|e| ArchiveError::Corrupt(format!("Invalid TAR stream: {e}")))?;
            for (i, item) in entries.enumerate() {
                check_cancelled(cancel)?;
                let mut entry =
                    item.map_err(|e| ArchiveError::Corrupt(format!("TAR entry error: {e}")))?;
                let (raw_name, invalid_utf8) = decode_entry_name_bytes(&entry.path_bytes());
                throttle.emit(i == 0, "extract", i as u64, 0, &raw_name, &mut on_progress);
                if selected.as_ref().is_some_and(|s| !s.contains(&i)) {
                    continue;
                }
                let etype = entry.header().entry_type();
                let rel = match crate::safety::validate_entry_path(&raw_name, invalid_utf8) {
                    Ok(r) => r,
                    Err(v) => {
                        blocked_entries += 1;
                        warnings.push(SafetyFlag {
                            kind: v.flag_kind(),
                            severity: FlagSeverity::Block,
                            entry_path: display_safe_name(&raw_name),
                            detail: v.message(),
                        });
                        continue;
                    }
                };
                match etype {
                    EntryType::Symlink => {
                        skipped_entries += 1;
                        let tgt = entry
                            .link_name_bytes()
                            .map(|b| decode_entry_name_bytes(&b).0)
                            .unwrap_or_default();
                        let _ = links.register_symlink(&rel, &tgt);
                        warnings.push(SafetyFlag {
                            kind: SafetyFlagKind::SymlinkSkipped,
                            severity: FlagSeverity::Warning,
                            entry_path: display_safe_name(&raw_name),
                            detail: "Symbolic link skipped during extraction.".to_string(),
                        });
                        continue;
                    }
                    EntryType::Link => {
                        skipped_entries += 1;
                        warnings.push(SafetyFlag {
                            kind: SafetyFlagKind::HardlinkSkipped,
                            severity: FlagSeverity::Warning,
                            entry_path: display_safe_name(&raw_name),
                            detail: "Hardlink skipped during extraction.".to_string(),
                        });
                        continue;
                    }
                    EntryType::Regular | EntryType::Continuous | EntryType::Directory => {}
                    _ => {
                        blocked_entries += 1;
                        warnings.push(SafetyFlag {
                            kind: SafetyFlagKind::SpecialNodeSkipped,
                            severity: FlagSeverity::Block,
                            entry_path: display_safe_name(&raw_name),
                            detail: "Special node blocked during extraction.".to_string(),
                        });
                        continue;
                    }
                }
                if links.path_traverses_symlink(&rel).is_some() {
                    blocked_entries += 1;
                    warnings.push(SafetyFlag {
                        kind: SafetyFlagKind::SymlinkEscape,
                        severity: FlagSeverity::Block,
                        entry_path: display_safe_name(&raw_name),
                        detail: "Blocked entry traversing through a symlink path.".to_string(),
                    });
                    continue;
                }
                let is_dir = etype == EntryType::Directory;
                let (resolved_rel, col) =
                    apply_duplicate_policy(options.duplicate_policy, &mut collisions, &rel, is_dir);
                let Some(dest_rel) = resolved_rel else {
                    skipped_entries += 1;
                    warnings.push(SafetyFlag {
                        kind: match col {
                            CollisionOutcome::DuplicateCaseFolded(_) => {
                                SafetyFlagKind::DuplicateCaseFolded
                            }
                            CollisionOutcome::FileDirConflict(_) => {
                                SafetyFlagKind::FileDirCollision
                            }
                            _ => SafetyFlagKind::DuplicateExact,
                        },
                        severity: FlagSeverity::Warning,
                        entry_path: display_safe_name(&raw_name),
                        detail: "Skipped duplicate or colliding entry.".to_string(),
                    });
                    continue;
                };
                let declared = entry.header().size().unwrap_or(0);
                let comp_ref = if format == ArchiveFormat::Tar {
                    declared
                } else {
                    archive_file_len
                };
                breaker
                    .register_entry_header(declared, comp_ref)
                    .map_err(ArchiveError::BombDetected)?;
                let dest_path = ensure_confined_destination(&canon_root, &dest_rel, is_dir)
                    .map_err(|e| ArchiveError::SafetyBlocked(e.to_string()))?;
                if is_dir {
                    created_dirs += 1;
                    continue;
                }
                let mut out_file = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&dest_path)?;
                let mut partial = PartialFileGuard(Some(dest_path.clone()));
                let mut limited = LimitedReader::new(&mut entry, &mut breaker, 0, Some(declared))
                    .with_declared_check(true);
                if let Err(e) = io::copy(&mut limited, &mut out_file) {
                    let msg = limited.aborted_reason.unwrap_or_else(|| e.to_string());
                    return Err(ArchiveError::BombDetected(msg));
                }
                drop(out_file);
                partial.disarm();
                if let Ok(mode) = entry.header().mode() {
                    apply_safe_posix_mode(&dest_path, mode);
                }
                if let Some(ref m) = motw {
                    write_extracted_motw(&dest_path, m);
                    motw_propagated = true;
                }
                extracted_files += 1;
            }
        }
    }

    throttle.emit(
        true,
        "extract",
        extracted_files as u64,
        extracted_files as u64,
        "",
        &mut on_progress,
    );
    Ok(ExtractReport {
        destination: strip_verbatim(&canon_root).to_string_lossy().to_string(),
        extracted_files,
        created_dirs,
        skipped_entries,
        blocked_entries,
        bytes_written: breaker.total_actual_bytes(),
        motw_propagated,
        warnings,
        duration_ms: started.elapsed().as_millis() as u64,
    })
}

fn is_active_markup_ext(lower_path: &str) -> bool {
    lower_path.ends_with(".html")
        || lower_path.ends_with(".htm")
        || lower_path.ends_with(".xhtml")
        || lower_path.ends_with(".svg")
        || lower_path.ends_with(".svgz")
        || lower_path.ends_with(".xml")
        || lower_path.ends_with(".xslt")
}

fn sniff_raster_image_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        Some("image/png")
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else if bytes.starts_with(b"BM") {
        Some("image/bmp")
    } else if bytes.starts_with(&[0x00, 0x00, 0x01, 0x00]) {
        Some("image/x-icon")
    } else {
        None
    }
}

fn format_hex_sample(bytes: &[u8]) -> String {
    let take = bytes.len().min(512);
    let mut out = String::new();
    for (row_idx, chunk) in bytes[..take].chunks(16).enumerate() {
        out.push_str(&format!("{:04X}: ", row_idx * 16));
        for (i, b) in chunk.iter().enumerate() {
            out.push_str(&format!("{b:02X} "));
            if i == 7 {
                out.push(' ');
            }
        }
        for i in chunk.len()..16 {
            out.push_str("   ");
            if i == 7 {
                out.push(' ');
            }
        }
        out.push(' ');
        for &b in chunk {
            let ch = if (0x20..=0x7E).contains(&b) {
                b as char
            } else {
                '.'
            };
            out.push(ch);
        }
        out.push('\n');
    }
    out
}

fn build_preview_from_bytes(
    entry_path: String,
    bytes: &[u8],
    total_bytes: u64,
    limits: &SafetyLimits,
) -> PreviewResult {
    let disp = display_safe_name(&entry_path);
    let lower = entry_path.to_ascii_lowercase();

    // Never render SVG/HTML/XML as inline active content; force escaped text preview.
    let is_markup = is_active_markup_ext(&lower);
    if !is_markup {
        if let Some(mime) = sniff_raster_image_mime(bytes) {
            if total_bytes as usize > limits.max_preview_image_bytes {
                return PreviewResult::Blocked {
                    entry_path: disp,
                    reason: format!(
                        "Image exceeds {} MiB in-memory preview cap.",
                        limits.max_preview_image_bytes / (1024 * 1024)
                    ),
                };
            }
            let b64 = BASE64_STANDARD.encode(bytes);
            return PreviewResult::Image {
                entry_path: disp,
                mime: mime.to_string(),
                data_uri: format!("data:{mime};base64,{b64}"),
                total_bytes,
            };
        }
    }

    let text_cap = limits.max_preview_text_bytes;
    let slice = &bytes[..bytes.len().min(text_cap)];
    let is_binary = !is_markup && slice.contains(&0);
    if is_binary {
        return PreviewResult::Binary {
            entry_path: disp,
            total_bytes,
            hex_sample: format_hex_sample(slice),
            reason: "Binary content — showing first 512 bytes.".to_string(),
        };
    }

    let content = String::from_utf8_lossy(slice).into_owned();
    let truncated = (total_bytes as usize) > text_cap || bytes.len() > text_cap;
    PreviewResult::Text {
        entry_path: disp,
        content,
        truncated,
        total_bytes,
        is_markup_escaped: is_markup,
    }
}

/// Safely previews a single archive entry strictly in memory (4 MiB text / 16 MiB image cap).
pub fn preview_entry(
    archive_path: &Path,
    entry_index: usize,
    limits: &SafetyLimits,
) -> Result<PreviewResult, ArchiveError> {
    let format = detect_format(archive_path)?;
    let file = open_verified_local_file(archive_path)?;
    let read_cap = limits
        .max_preview_image_bytes
        .max(limits.max_preview_text_bytes) as u64;

    match format {
        ArchiveFormat::Zip => {
            let mut archive = ZipArchive::new(BufReader::with_capacity(IO_COPY_BUF_BYTES, file))
                .map_err(|e| ArchiveError::Corrupt(format!("Invalid ZIP archive: {e}")))?;
            if entry_index >= archive.len() {
                return Err(ArchiveError::NotFound(
                    "Entry index out of range.".to_string(),
                ));
            }
            let mut zf = archive
                .by_index(entry_index)
                .map_err(|e| ArchiveError::Corrupt(e.to_string()))?;
            let (raw_name, _) = decode_entry_name_bytes(zf.name_raw());
            if zf.is_dir() || zf.is_symlink() {
                return Ok(PreviewResult::Blocked {
                    entry_path: display_safe_name(&raw_name),
                    reason: "Directories and symlinks cannot be previewed.".to_string(),
                });
            }
            let total = zf.size();
            let mut buf = Vec::new();
            zf.by_ref()
                .take(read_cap.saturating_add(1))
                .read_to_end(&mut buf)?;
            Ok(build_preview_from_bytes(
                raw_name,
                &buf,
                total.max(buf.len() as u64),
                limits,
            ))
        }
        ArchiveFormat::SevenZ => {
            let mem_kb = sevenz_mem_limit_kb();
            let mut reader = ArchiveReader::new_with_memory_limit(file, Password::empty(), mem_kb)
                .map_err(|e| ArchiveError::Corrupt(format!("Invalid 7z archive: {e}")))?;
            let mut idx = 0usize;
            let mut result = None;
            let _ = reader.for_each_entries(|entry, data_reader| {
                let cur = idx;
                idx += 1;
                if cur != entry_index {
                    return Ok(true);
                }
                let raw_name = entry.name().to_string();
                if entry.is_directory() {
                    result = Some(PreviewResult::Blocked {
                        entry_path: display_safe_name(&raw_name),
                        reason: "Directories cannot be previewed.".to_string(),
                    });
                    return Ok(false);
                }
                let mut buf = Vec::new();
                let _ = data_reader
                    .take(read_cap.saturating_add(1))
                    .read_to_end(&mut buf);
                result = Some(build_preview_from_bytes(
                    raw_name,
                    &buf,
                    entry.size().max(buf.len() as u64),
                    limits,
                ));
                Ok(false)
            });
            result.ok_or_else(|| ArchiveError::NotFound("Entry index out of range.".to_string()))
        }
        ArchiveFormat::Tar
        | ArchiveFormat::TarGz
        | ArchiveFormat::TarZst
        | ArchiveFormat::TarBz2
        | ArchiveFormat::TarXz => {
            let mut breaker = ZipBombBreaker::new(limits.clone());
            let decoder = open_tar_decoder(file, format, &mut breaker)?;
            let mut tar = TarArchive::new(decoder);
            let entries = tar
                .entries()
                .map_err(|e| ArchiveError::Corrupt(format!("Invalid TAR stream: {e}")))?;
            for (i, item) in entries.enumerate() {
                let mut entry =
                    item.map_err(|e| ArchiveError::Corrupt(format!("TAR entry error: {e}")))?;
                if i != entry_index {
                    continue;
                }
                let (raw_name, _) = decode_entry_name_bytes(&entry.path_bytes());
                if entry.header().entry_type() != EntryType::Regular
                    && entry.header().entry_type() != EntryType::Continuous
                {
                    return Ok(PreviewResult::Blocked {
                        entry_path: display_safe_name(&raw_name),
                        reason: "Non-regular entry cannot be previewed.".to_string(),
                    });
                }
                let total = entry.header().size().unwrap_or(0);
                let mut buf = Vec::new();
                entry
                    .by_ref()
                    .take(read_cap.saturating_add(1))
                    .read_to_end(&mut buf)?;
                return Ok(build_preview_from_bytes(
                    raw_name,
                    &buf,
                    total.max(buf.len() as u64),
                    limits,
                ));
            }
            Err(ArchiveError::NotFound(
                "Entry index out of range.".to_string(),
            ))
        }
    }
}

/// Verifies integrity (CRCs / decompression streams / zip-bomb bounds) without writing to disk.
pub fn test_archive<F>(
    archive_path: &Path,
    limits: &SafetyLimits,
    cancel: &AtomicBool,
    mut on_progress: F,
) -> Result<TestReport, ArchiveError>
where
    F: FnMut(ProgressSnapshot),
{
    let started = Instant::now();
    let format = detect_format(archive_path)?;
    let file = open_verified_local_file(archive_path)?;
    let archive_file_len = file.metadata().map(|m| m.len()).unwrap_or(1).max(1);
    let mut breaker = ZipBombBreaker::new(limits.clone());
    let mut throttle = ProgressThrottle::new();
    let mut entries_tested = 0usize;
    let mut failed_entries = Vec::new();
    let warnings = Vec::new();

    match format {
        ArchiveFormat::Zip => {
            let mut archive = ZipArchive::new(BufReader::with_capacity(IO_COPY_BUF_BYTES, file))
                .map_err(|e| ArchiveError::Corrupt(format!("Invalid ZIP archive: {e}")))?;
            let total = archive.len() as u64;
            for i in 0..archive.len() {
                check_cancelled(cancel)?;
                let mut zf = match archive.by_index(i) {
                    Ok(z) => z,
                    Err(e) => {
                        failed_entries.push(format!("Entry #{i}: {e}"));
                        continue;
                    }
                };
                let (raw_name, _) = decode_entry_name_bytes(zf.name_raw());
                throttle.emit(i == 0, "test", i as u64, total, &raw_name, &mut on_progress);
                if zf.is_dir() {
                    entries_tested += 1;
                    continue;
                }
                let declared = zf.size();
                let compressed = zf.compressed_size();
                if let Err(msg) = breaker.register_entry_header(declared, compressed) {
                    failed_entries.push(format!("{}: {msg}", display_safe_name(&raw_name)));
                    break;
                }
                let mut limited =
                    LimitedReader::new(&mut zf, &mut breaker, compressed, Some(declared))
                        .with_declared_check(true);
                match io::copy(&mut limited, &mut io::sink()) {
                    Ok(_) => entries_tested += 1,
                    Err(e) => {
                        let msg = limited.aborted_reason.unwrap_or_else(|| e.to_string());
                        failed_entries.push(format!("{}: {msg}", display_safe_name(&raw_name)));
                    }
                }
            }
        }
        ArchiveFormat::SevenZ => {
            let mem_kb = sevenz_mem_limit_kb();
            let mut reader = ArchiveReader::new_with_memory_limit(file, Password::empty(), mem_kb)
                .map_err(|e| ArchiveError::Corrupt(format!("Invalid 7z archive: {e}")))?;
            let total = reader.archive().files.len() as u64;
            let mut idx = 0usize;
            let res = reader.for_each_entries(|entry, data_reader| {
                let cur = idx;
                idx += 1;
                if cancel.load(Ordering::Relaxed) {
                    return Ok(false);
                }
                let name = display_safe_name(entry.name());
                throttle.emit(cur == 0, "test", cur as u64, total, &name, &mut on_progress);
                if entry.is_directory() {
                    entries_tested += 1;
                    return Ok(true);
                }
                let comp_ref = if entry.compressed_size == 0 && entry.size() > 0 {
                    archive_file_len
                } else {
                    entry.compressed_size
                };
                if let Err(msg) = breaker.register_entry_header(entry.size(), comp_ref) {
                    failed_entries.push(format!("{name}: {msg}"));
                    return Ok(false);
                }
                let mut limited =
                    LimitedReader::new(data_reader, &mut breaker, comp_ref, Some(entry.size()))
                        .with_declared_check(true);
                match io::copy(&mut limited, &mut io::sink()) {
                    Ok(_) => entries_tested += 1,
                    Err(e) => {
                        let msg = limited.aborted_reason.unwrap_or_else(|| e.to_string());
                        failed_entries.push(format!("{name}: {msg}"));
                    }
                }
                Ok(true)
            });
            if let Err(e) = res {
                failed_entries.push(format!("7z stream error: {e}"));
            }
        }
        ArchiveFormat::Tar
        | ArchiveFormat::TarGz
        | ArchiveFormat::TarZst
        | ArchiveFormat::TarBz2
        | ArchiveFormat::TarXz => {
            let mut tar_breaker = ZipBombBreaker::new(limits.clone());
            let decoder = open_tar_decoder(file, format, &mut tar_breaker)?;
            let mut tar = TarArchive::new(decoder);
            let entries = tar
                .entries()
                .map_err(|e| ArchiveError::Corrupt(format!("Invalid TAR stream: {e}")))?;
            for (i, item) in entries.enumerate() {
                check_cancelled(cancel)?;
                let mut entry = match item {
                    Ok(e) => e,
                    Err(e) => {
                        failed_entries.push(format!("TAR entry #{i}: {e}"));
                        break;
                    }
                };
                let (raw_name, _) = decode_entry_name_bytes(&entry.path_bytes());
                throttle.emit(i == 0, "test", i as u64, 0, &raw_name, &mut on_progress);
                let declared = entry.header().size().unwrap_or(0);
                let mut limited = LimitedReader::new(&mut entry, &mut breaker, 0, Some(declared))
                    .with_declared_check(true);
                match io::copy(&mut limited, &mut io::sink()) {
                    Ok(_) => entries_tested += 1,
                    Err(e) => {
                        let msg = limited.aborted_reason.unwrap_or_else(|| e.to_string());
                        failed_entries.push(format!("{}: {msg}", display_safe_name(&raw_name)));
                        break;
                    }
                }
            }
        }
    }

    Ok(TestReport {
        archive_path: archive_path.to_string_lossy().to_string(),
        format_label: format.label().to_string(),
        ok: failed_entries.is_empty(),
        entries_tested,
        bytes_verified: breaker.total_actual_bytes(),
        failed_entries,
        warnings,
        duration_ms: started.elapsed().as_millis() as u64,
    })
}

/// Computes a map of normalized path -> (size, SHA-256 hex) for archive-to-archive diffing.
pub fn hash_archive_entries(
    archive_path: &Path,
    limits: &SafetyLimits,
    cancel: &AtomicBool,
) -> Result<BTreeMap<String, (u64, String)>, ArchiveError> {
    let format = detect_format(archive_path)?;
    let file = open_verified_local_file(archive_path)?;
    let archive_file_len = file.metadata().map(|m| m.len()).unwrap_or(1).max(1);
    let mut breaker = ZipBombBreaker::new(limits.clone());
    let mut map = BTreeMap::new();

    match format {
        ArchiveFormat::Zip => {
            let mut archive = ZipArchive::new(BufReader::with_capacity(IO_COPY_BUF_BYTES, file))
                .map_err(|e| ArchiveError::Corrupt(format!("Invalid ZIP archive: {e}")))?;
            for i in 0..archive.len() {
                check_cancelled(cancel)?;
                let mut zf = archive
                    .by_index(i)
                    .map_err(|e| ArchiveError::Corrupt(e.to_string()))?;
                if zf.is_dir() {
                    continue;
                }
                let (raw_name, invalid_utf8) = decode_entry_name_bytes(zf.name_raw());
                let key = match crate::safety::validate_entry_path(&raw_name, invalid_utf8) {
                    Ok(rel) => rel.as_str().to_string(),
                    Err(_) => display_safe_name(&raw_name),
                };
                let declared = zf.size();
                let compressed = zf.compressed_size();
                breaker
                    .register_entry_header(declared, compressed)
                    .map_err(ArchiveError::BombDetected)?;
                let mut limited =
                    LimitedReader::new(&mut zf, &mut breaker, compressed, Some(declared))
                        .with_declared_check(true);
                let (size, hex) = stream_sha256(&mut limited).map_err(|e| {
                    ArchiveError::BombDetected(
                        limited.aborted_reason.unwrap_or_else(|| e.to_string()),
                    )
                })?;
                map.entry(key).or_insert((size, hex));
            }
        }
        ArchiveFormat::SevenZ => {
            let mem_kb = sevenz_mem_limit_kb();
            let mut reader = ArchiveReader::new_with_memory_limit(file, Password::empty(), mem_kb)
                .map_err(|e| ArchiveError::Corrupt(format!("Invalid 7z archive: {e}")))?;
            let mut fatal_err = None;
            let res = reader.for_each_entries(|entry, data_reader| {
                if cancel.load(Ordering::Relaxed) {
                    fatal_err = Some(ArchiveError::Cancelled);
                    return Ok(false);
                }
                if entry.is_directory() {
                    return Ok(true);
                }
                let raw_name = entry.name().to_string();
                let key = match crate::safety::validate_entry_path(&raw_name, false) {
                    Ok(rel) => rel.as_str().to_string(),
                    Err(_) => display_safe_name(&raw_name),
                };
                let comp_ref = if entry.compressed_size == 0 && entry.size() > 0 {
                    archive_file_len
                } else {
                    entry.compressed_size
                };
                if let Err(msg) = breaker.register_entry_header(entry.size(), comp_ref) {
                    fatal_err = Some(ArchiveError::BombDetected(msg));
                    return Ok(false);
                }
                let mut limited =
                    LimitedReader::new(data_reader, &mut breaker, comp_ref, Some(entry.size()))
                        .with_declared_check(true);
                match stream_sha256(&mut limited) {
                    Ok((size, hex)) => {
                        map.entry(key).or_insert((size, hex));
                        Ok(true)
                    }
                    Err(e) => {
                        fatal_err = Some(ArchiveError::BombDetected(
                            limited.aborted_reason.unwrap_or_else(|| e.to_string()),
                        ));
                        Ok(false)
                    }
                }
            });
            if let Some(err) = fatal_err {
                return Err(err);
            }
            res.map_err(|e| ArchiveError::Corrupt(format!("7z hash error: {e}")))?;
        }
        ArchiveFormat::Tar
        | ArchiveFormat::TarGz
        | ArchiveFormat::TarZst
        | ArchiveFormat::TarBz2
        | ArchiveFormat::TarXz => {
            let mut tar_breaker = ZipBombBreaker::new(limits.clone());
            let decoder = open_tar_decoder(file, format, &mut tar_breaker)?;
            let mut tar = TarArchive::new(decoder);
            for item in tar
                .entries()
                .map_err(|e| ArchiveError::Corrupt(format!("Invalid TAR stream: {e}")))?
            {
                check_cancelled(cancel)?;
                let mut entry =
                    item.map_err(|e| ArchiveError::Corrupt(format!("TAR entry error: {e}")))?;
                if entry.header().entry_type() == EntryType::Directory {
                    continue;
                }
                let (raw_name, invalid_utf8) = decode_entry_name_bytes(&entry.path_bytes());
                let key = match crate::safety::validate_entry_path(&raw_name, invalid_utf8) {
                    Ok(rel) => rel.as_str().to_string(),
                    Err(_) => display_safe_name(&raw_name),
                };
                let declared = entry.header().size().unwrap_or(0);
                let mut limited = LimitedReader::new(&mut entry, &mut breaker, 0, Some(declared))
                    .with_declared_check(true);
                let (size, hex) = stream_sha256(&mut limited).map_err(|e| {
                    ArchiveError::BombDetected(
                        limited.aborted_reason.unwrap_or_else(|| e.to_string()),
                    )
                })?;
                map.entry(key).or_insert((size, hex));
            }
        }
    }
    Ok(map)
}

fn stream_sha256<R: Read>(reader: &mut R) -> io::Result<(u64, String)> {
    let mut hasher = Sha256::new();
    let mut buf = [0u8; IO_COPY_BUF_BYTES];
    let mut total = 0u64;
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total = total.saturating_add(n as u64);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for b in digest {
        hex.push_str(&format!("{b:02x}"));
    }
    Ok((total, hex))
}
