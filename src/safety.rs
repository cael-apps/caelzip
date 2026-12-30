use crate::config::DuplicatePolicy;
use cael_core::storage::is_windows_reserved_name;
use cael_core::util::{
    canonical_local_path, has_ntfs_ads_colon, is_symlink_or_reparse_path,
    is_unc_or_device_path_str, paths_equal, strip_bidi_controls, strip_verbatim,
    symlink_targets_unc,
};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

pub const MAX_PREVIEW_TEXT_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_PREVIEW_IMAGE_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_PATH_DEPTH: usize = 64;
pub const MAX_ENTRY_PATH_BYTES: usize = 4096;
pub const MAX_SYMLINK_HOPS: usize = 8;
pub const MAX_NESTING_DEPTH: usize = 8;
pub const MIN_RATIO_CHECK_BYTES: u64 = 1024 * 1024;
pub const MAX_MOTW_BYTES: u64 = 8 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SafetyLimits {
    pub max_total_bytes: u64,
    pub max_entry_bytes: u64,
    pub max_entries: u64,
    pub max_ratio: u32,
    pub min_ratio_check_bytes: u64,
    pub max_nesting_depth: usize,
    pub max_symlink_hops: usize,
    pub max_preview_text_bytes: usize,
    pub max_preview_image_bytes: usize,
}

impl Default for SafetyLimits {
    fn default() -> Self {
        Self {
            max_total_bytes: 16 * 1024 * 1024 * 1024,
            max_entry_bytes: 8 * 1024 * 1024 * 1024,
            max_entries: 100_000,
            max_ratio: 200,
            min_ratio_check_bytes: MIN_RATIO_CHECK_BYTES,
            max_nesting_depth: MAX_NESTING_DEPTH,
            max_symlink_hops: MAX_SYMLINK_HOPS,
            max_preview_text_bytes: MAX_PREVIEW_TEXT_BYTES,
            max_preview_image_bytes: MAX_PREVIEW_IMAGE_BYTES,
        }
    }
}

impl SafetyLimits {
    pub fn from_config(cfg: &crate::config::AppConfig) -> Self {
        Self {
            max_total_bytes: cfg.max_extract_bytes,
            max_entry_bytes: cfg.max_extract_bytes,
            max_entries: cfg.max_extract_entries,
            max_ratio: cfg.max_ratio,
            ..Self::default()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SafetyFlagKind {
    ZipSlip,
    AbsolutePath,
    DrivePrefix,
    UncOrDevice,
    NtfsAds,
    ReservedName,
    TrailingDotOrSpace,
    InvalidChars,
    InvalidUtf8,
    ControlChars,
    PathTooDeep,
    PathTooLong,
    SymlinkSkipped,
    SymlinkEscape,
    HardlinkSkipped,
    HardlinkEscape,
    SpecialNodeSkipped,
    DuplicateExact,
    DuplicateCaseFolded,
    FileDirCollision,
    HighRatio,
    SizeMismatch,
    BomLimitExceeded,
    BidiControl,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FlagSeverity {
    Block,
    Warning,
    Info,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SafetyFlag {
    pub kind: SafetyFlagKind,
    pub severity: FlagSeverity,
    pub entry_path: String,
    pub detail: String,
}

/// Validated, normalized, relative archive path using forward slashes.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SafeRelPath {
    normalized: String,
    segments: Vec<String>,
}

impl SafeRelPath {
    pub fn as_str(&self) -> &str {
        &self.normalized
    }

    pub fn segments(&self) -> &[String] {
        &self.segments
    }

    pub fn case_fold_key(&self) -> String {
        self.segments
            .iter()
            .map(|s| s.trim_end_matches(['.', ' ']).to_lowercase())
            .collect::<Vec<_>>()
            .join("/")
    }

    pub fn to_dest_path(&self, root: &Path) -> PathBuf {
        let mut p = root.to_path_buf();
        for seg in &self.segments {
            p.push(seg);
        }
        p
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathViolation {
    Empty,
    TooLong,
    TooDeep,
    ControlChars,
    InvalidUtf8,
    UncOrDevice,
    DrivePrefix,
    AbsolutePath,
    ParentTraversal,
    NtfsAds,
    ReservedName(String),
    TrailingDotOrSpace(String),
    InvalidChars(String),
}

impl PathViolation {
    pub fn flag_kind(&self) -> SafetyFlagKind {
        match self {
            PathViolation::Empty | PathViolation::InvalidChars(_) => SafetyFlagKind::InvalidChars,
            PathViolation::TooLong => SafetyFlagKind::PathTooLong,
            PathViolation::TooDeep => SafetyFlagKind::PathTooDeep,
            PathViolation::ControlChars => SafetyFlagKind::ControlChars,
            PathViolation::InvalidUtf8 => SafetyFlagKind::InvalidUtf8,
            PathViolation::UncOrDevice => SafetyFlagKind::UncOrDevice,
            PathViolation::DrivePrefix => SafetyFlagKind::DrivePrefix,
            PathViolation::AbsolutePath => SafetyFlagKind::AbsolutePath,
            PathViolation::ParentTraversal => SafetyFlagKind::ZipSlip,
            PathViolation::NtfsAds => SafetyFlagKind::NtfsAds,
            PathViolation::ReservedName(_) => SafetyFlagKind::ReservedName,
            PathViolation::TrailingDotOrSpace(_) => SafetyFlagKind::TrailingDotOrSpace,
        }
    }

    pub fn message(&self) -> String {
        match self {
            PathViolation::Empty => "Entry path is empty.".to_string(),
            PathViolation::TooLong => "Entry path exceeds maximum safe length.".to_string(),
            PathViolation::TooDeep => "Entry path exceeds maximum safe folder depth.".to_string(),
            PathViolation::ControlChars => "Entry path contains control characters.".to_string(),
            PathViolation::InvalidUtf8 => "Entry name contains invalid UTF-8 bytes.".to_string(),
            PathViolation::UncOrDevice => "UNC or device path is blocked.".to_string(),
            PathViolation::DrivePrefix => "Drive-letter prefix is blocked.".to_string(),
            PathViolation::AbsolutePath => "Absolute path is blocked.".to_string(),
            PathViolation::ParentTraversal => "Path traversal ('..') is blocked.".to_string(),
            PathViolation::NtfsAds => "NTFS Alternate Data Stream colon is blocked.".to_string(),
            PathViolation::ReservedName(n) => {
                format!(
                    "Reserved Windows device name '{}' is blocked.",
                    strip_bidi_controls(n)
                )
            }
            PathViolation::TrailingDotOrSpace(n) => {
                format!(
                    "Trailing dot or space in '{}' is blocked.",
                    strip_bidi_controls(n)
                )
            }
            PathViolation::InvalidChars(n) => {
                format!(
                    "Invalid filename characters in '{}'.",
                    strip_bidi_controls(n)
                )
            }
        }
    }
}

/// Converts raw bytes to a display-safe UTF-8 string and reports whether invalid UTF-8 occurred.
pub fn decode_entry_name_bytes(raw: &[u8]) -> (String, bool) {
    match std::str::from_utf8(raw) {
        Ok(s) => (s.to_string(), false),
        Err(_) => (String::from_utf8_lossy(raw).into_owned(), true),
    }
}

/// Strips Unicode BiDi overrides for safe display in tables, logs, and pre-flight modals.
pub fn display_safe_name(raw: &str) -> String {
    strip_bidi_controls(raw)
}

/// Returns `true` if `raw` contains any Unicode BiDi override/isolate character.
pub fn has_bidi_override(raw: &str) -> bool {
    raw.chars().any(|c| {
        matches!(
            c,
            '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
        )
    })
}

fn has_drive_prefix(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':'
}

fn has_disallowed_segment_chars(seg: &str) -> bool {
    seg.chars().any(|c| {
        c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
    })
}

/// Validates an archive entry path for safe extraction beneath an arbitrary root directory.
/// Rejects zip-slip (`..`), backslash traversal, absolute paths, drive prefixes, UNC/device
/// namespaces, NTFS ADS colons, Windows reserved device names, trailing dots/spaces, control
/// characters, invalid UTF-8, and excessive length/depth.
pub fn validate_entry_path(
    raw: &str,
    had_invalid_utf8: bool,
) -> Result<SafeRelPath, PathViolation> {
    if had_invalid_utf8 {
        return Err(PathViolation::InvalidUtf8);
    }
    if raw.len() > MAX_ENTRY_PATH_BYTES {
        return Err(PathViolation::TooLong);
    }
    if raw.contains('\0') || raw.chars().any(|c| c.is_control()) {
        return Err(PathViolation::ControlChars);
    }
    let trimmed_for_prefix = raw.trim_start();
    if is_unc_or_device_path_str(trimmed_for_prefix)
        || trimmed_for_prefix.starts_with(r"\\?\")
        || trimmed_for_prefix.starts_with(r"\\.\")
        || trimmed_for_prefix.starts_with(r"\??\")
    {
        return Err(PathViolation::UncOrDevice);
    }
    if has_drive_prefix(trimmed_for_prefix) {
        return Err(PathViolation::DrivePrefix);
    }
    if raw.starts_with('/') || raw.starts_with('\\') {
        return Err(PathViolation::AbsolutePath);
    }

    let mut segments = Vec::new();
    for part in raw.split(['/', '\\']) {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            return Err(PathViolation::ParentTraversal);
        }
        if part.contains(':') {
            return Err(PathViolation::NtfsAds);
        }
        if has_disallowed_segment_chars(part) {
            return Err(PathViolation::InvalidChars(part.to_string()));
        }
        if part.ends_with(['.', ' ']) {
            return Err(PathViolation::TrailingDotOrSpace(part.to_string()));
        }
        if is_windows_reserved_name(part) {
            return Err(PathViolation::ReservedName(part.to_string()));
        }
        segments.push(part.to_string());
    }

    if segments.is_empty() {
        return Err(PathViolation::Empty);
    }
    if segments.len() > MAX_PATH_DEPTH {
        return Err(PathViolation::TooDeep);
    }

    let normalized = segments.join("/");
    Ok(SafeRelPath {
        normalized,
        segments,
    })
}

/// Validates and canonicalizes an extraction root directory, ensuring it is not UNC/device/ADS
/// or a symlink pointing outside/to UNC. Creates the directory if missing.
pub fn prepare_extraction_root(root: &Path) -> io::Result<PathBuf> {
    let raw = root.to_string_lossy();
    if raw.trim().is_empty() || raw.contains('\0') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Extraction folder path is empty or invalid.",
        ));
    }
    if is_unc_or_device_path_str(&raw) || has_ntfs_ads_colon(root) || symlink_targets_unc(root) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Extraction to UNC, device, or NTFS ADS paths is blocked.",
        ));
    }
    if !root.exists() {
        std::fs::create_dir_all(root)?;
    }
    let meta = std::fs::symlink_metadata(root)?;
    if is_symlink_or_reparse_path(root, &meta) || !meta.file_type().is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Extraction destination must be a regular local directory.",
        ));
    }
    let canon = canonical_local_path(root).map_err(|_| {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Extraction destination failed local canonicalization.",
        )
    })?;
    Ok(strip_verbatim(&canon))
}

/// Verifies every existing ancestor component strictly below `canon_root` down to `rel`
/// is NOT a symlink or disallowed Windows reparse point/junction, and that any canonicalized
/// existing path remains strictly beneath `canon_root`.
pub fn ensure_confined_destination(
    canon_root: &Path,
    rel: &SafeRelPath,
    is_dir: bool,
) -> io::Result<PathBuf> {
    let mut cur = canon_root.to_path_buf();
    let segs = rel.segments();
    for (idx, seg) in segs.iter().enumerate() {
        cur.push(seg);
        let is_last = idx + 1 == segs.len();
        if !is_last {
            match std::fs::symlink_metadata(&cur) {
                Ok(meta) => {
                    if is_symlink_or_reparse_path(&cur, &meta) {
                        return Err(io::Error::new(
                            io::ErrorKind::PermissionDenied,
                            format!(
                                "Blocked traversal through symlink or reparse point at '{}'.",
                                display_safe_name(&rel.normalized)
                            ),
                        ));
                    }
                    if !meta.file_type().is_dir() {
                        return Err(io::Error::new(
                            io::ErrorKind::AlreadyExists,
                            format!(
                                "Blocked directory creation over existing file at '{}'.",
                                display_safe_name(&rel.normalized)
                            ),
                        ));
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    std::fs::create_dir(&cur)?;
                    let meta = std::fs::symlink_metadata(&cur)?;
                    if is_symlink_or_reparse_path(&cur, &meta) || !meta.file_type().is_dir() {
                        return Err(io::Error::new(
                            io::ErrorKind::PermissionDenied,
                            "Newly created directory failed confinement verification.",
                        ));
                    }
                }
                Err(e) => return Err(e),
            }
            let canon_cur = strip_verbatim(&std::fs::canonicalize(&cur)?);
            if !is_strictly_beneath(&canon_cur, canon_root) {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Resolved extraction directory escaped target root.",
                ));
            }
        } else {
            if let Ok(meta) = std::fs::symlink_metadata(&cur) {
                if is_symlink_or_reparse_path(&cur, &meta) {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "Refusing to extract onto an existing symlink or reparse point.",
                    ));
                }
                if is_dir && !meta.file_type().is_dir() {
                    return Err(io::Error::new(
                        io::ErrorKind::AlreadyExists,
                        "Directory entry collides with an existing file.",
                    ));
                }
                if !is_dir && meta.file_type().is_dir() {
                    return Err(io::Error::new(
                        io::ErrorKind::AlreadyExists,
                        "File entry collides with an existing directory.",
                    ));
                }
                let canon_cur = strip_verbatim(&std::fs::canonicalize(&cur)?);
                if !is_strictly_beneath(&canon_cur, canon_root) {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "Resolved extraction target escaped target root.",
                    ));
                }
            }
            if is_dir && !cur.exists() {
                std::fs::create_dir(&cur)?;
            }
        }
    }
    Ok(cur)
}

fn is_strictly_beneath(candidate: &Path, root: &Path) -> bool {
    if paths_equal(candidate, root) {
        return false;
    }
    #[cfg(target_os = "windows")]
    {
        let c = strip_verbatim(candidate).to_string_lossy().to_lowercase();
        let mut r = strip_verbatim(root).to_string_lossy().to_lowercase();
        if !r.ends_with('\\') && !r.ends_with('/') {
            r.push('\\');
        }
        c.replace('/', "\\").starts_with(&r.replace('/', "\\"))
    }
    #[cfg(not(target_os = "windows"))]
    {
        candidate.starts_with(root)
    }
}

/// Virtual link-chain analyzer that catches direct AND multi-hop symlink/hardlink escapes
/// declared inside an archive before anything is written to disk.
#[derive(Debug, Default)]
pub struct LinkSafetyChecker {
    symlinks: HashMap<String, String>,
    max_hops: usize,
}

impl LinkSafetyChecker {
    pub fn new(max_hops: usize) -> Self {
        Self {
            symlinks: HashMap::new(),
            max_hops,
        }
    }

    pub fn register_symlink(
        &mut self,
        entry_path: &SafeRelPath,
        target: &str,
    ) -> Result<(), String> {
        let target_check = Self::check_link_target(entry_path, target);
        self.symlinks
            .insert(entry_path.as_str().to_string(), target.to_string());
        target_check?;
        // Also verify full multi-hop resolution against previously registered links.
        self.resolve_chain(entry_path.as_str())
    }

    pub fn check_hardlink(&self, entry_path: &SafeRelPath, target: &str) -> Result<(), String> {
        // Hardlinks in archives are relative to archive root, never absolute/UNC/drive/..
        let target_rel = validate_entry_path(target, false)
            .map_err(|e| format!("Hardlink target rejected: {}", e.message()))?;
        if self.symlinks.contains_key(target_rel.as_str()) {
            return Err("Hardlink target references a symlink entry.".to_string());
        }
        if let Err(reason) = self.resolve_chain(target_rel.as_str()) {
            return Err(format!("Hardlink escapes through symlink chain: {reason}"));
        }
        let _ = entry_path;
        Ok(())
    }

    /// Detects if a regular path traverses through ANY previously registered symlink entry.
    pub fn path_traverses_symlink(&self, entry_path: &SafeRelPath) -> Option<String> {
        let mut prefix = String::new();
        for seg in entry_path.segments() {
            if !prefix.is_empty() {
                prefix.push('/');
            }
            prefix.push_str(seg);
            if self.symlinks.contains_key(&prefix) {
                return Some(prefix);
            }
        }
        None
    }

    /// Resolves multi-hop virtual symlink chains (up to `max_hops`) step-by-step without
    /// collapsing `..` across an unexpanded symlink segment, catching real POSIX symlink escapes
    /// like `dir/a -> ../other`, `dir/b -> a/../../outside`, as well as symlink loops.
    pub fn resolve_chain(&self, start_rel: &str) -> Result<(), String> {
        let mut stack: Vec<String> = Vec::new();
        let mut pending: std::collections::VecDeque<String> = start_rel
            .split(['/', '\\'])
            .filter(|s| !s.is_empty() && *s != ".")
            .map(|s| s.to_string())
            .collect();
        let mut expansions = 0usize;
        let mut active_chain: HashSet<String> = HashSet::new();

        while let Some(seg) = pending.pop_front() {
            if seg == "." || seg.is_empty() {
                continue;
            }
            if seg == ".." {
                if stack.pop().is_none() {
                    return Err("Symlink chain escapes extraction root.".to_string());
                }
                continue;
            }
            stack.push(seg);
            let candidate = stack.join("/");
            if let Some(target) = self.symlinks.get(&candidate) {
                if expansions >= self.max_hops {
                    return Err("Symlink chain exceeded maximum allowed hops.".to_string());
                }
                if !active_chain.insert(candidate.clone()) {
                    return Err(format!("Symlink cycle detected at '{candidate}'."));
                }
                expansions += 1;
                if is_unc_or_device_path_str(target)
                    || has_drive_prefix(target)
                    || target.starts_with('/')
                    || target.starts_with('\\')
                {
                    return Err(format!(
                        "Symlink target '{}' escapes extraction root.",
                        display_safe_name(target)
                    ));
                }
                stack.pop();
                let target_segs: Vec<String> = target
                    .split(['/', '\\'])
                    .filter(|s| !s.is_empty() && *s != ".")
                    .map(|s| s.to_string())
                    .collect();
                if pending.len().saturating_add(target_segs.len()) > 256 {
                    return Err("Symlink expansion exceeded path depth bound.".to_string());
                }
                for tseg in target_segs.into_iter().rev() {
                    pending.push_front(tseg);
                }
            }
        }
        Ok(())
    }

    fn check_link_target(entry_path: &SafeRelPath, target: &str) -> Result<(), String> {
        if target.contains('\0') || target.trim().is_empty() {
            return Err("Symlink target is empty or contains NUL.".to_string());
        }
        if is_unc_or_device_path_str(target)
            || has_drive_prefix(target)
            || target.starts_with('/')
            || target.starts_with('\\')
        {
            return Err(format!(
                "Symlink target '{}' is absolute, UNC, or device path.",
                display_safe_name(target)
            ));
        }
        let mut stack: Vec<String> = entry_path
            .segments()
            .iter()
            .take(entry_path.segments().len().saturating_sub(1))
            .cloned()
            .collect();
        for seg in target.split(['/', '\\']) {
            if seg.is_empty() || seg == "." {
                continue;
            }
            if seg == ".." {
                if stack.pop().is_none() {
                    return Err(format!(
                        "Symlink target '{}' escapes extraction root.",
                        display_safe_name(target)
                    ));
                }
            } else if seg.contains(':') || is_windows_reserved_name(seg) {
                return Err(format!(
                    "Symlink target '{}' contains ADS or reserved Windows name.",
                    display_safe_name(target)
                ));
            } else {
                stack.push(seg.to_string());
            }
        }
        Ok(())
    }
}

/// Detects exact duplicates, Windows case-folded collisions, and file-over-directory conflicts.
#[derive(Debug, Default)]
pub struct CollisionDetector {
    exact_files: HashSet<String>,
    folded_files: HashMap<String, String>,
    folded_dirs: HashSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CollisionOutcome {
    Unique,
    DuplicateExact(String),
    DuplicateCaseFolded(String),
    FileDirConflict(String),
}

impl CollisionDetector {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, rel: &SafeRelPath, is_dir: bool) -> CollisionOutcome {
        let exact = rel.as_str().to_string();
        let folded = rel.case_fold_key();
        let parts: Vec<&str> = folded.split('/').collect();

        // Check if any ancestor prefix was previously registered as a regular file.
        let mut anc = String::new();
        for part in parts.iter().take(parts.len().saturating_sub(1)) {
            if !anc.is_empty() {
                anc.push('/');
            }
            anc.push_str(part);
            if let Some(existing) = self.folded_files.get(&anc) {
                return CollisionOutcome::FileDirConflict(existing.clone());
            }
            self.folded_dirs.insert(anc.clone());
        }

        if is_dir {
            if let Some(existing) = self.folded_files.get(&folded) {
                return CollisionOutcome::FileDirConflict(existing.clone());
            }
            self.folded_dirs.insert(folded);
            return CollisionOutcome::Unique;
        }

        if self.folded_dirs.contains(&folded) {
            return CollisionOutcome::FileDirConflict(exact);
        }
        if !self.exact_files.insert(exact.clone()) {
            return CollisionOutcome::DuplicateExact(exact);
        }
        if let Some(prev) = self.folded_files.get(&folded) {
            return CollisionOutcome::DuplicateCaseFolded(prev.clone());
        }
        self.folded_files.insert(folded, exact);
        CollisionOutcome::Unique
    }

    /// Generates a deterministic non-colliding sibling path when user explicitly selects `Rename`.
    pub fn allocate_renamed(&mut self, rel: &SafeRelPath) -> SafeRelPath {
        let base_segs = rel.segments();
        let file_name = base_segs
            .last()
            .cloned()
            .unwrap_or_else(|| "file".to_string());
        let (stem, ext) = match file_name.rfind('.') {
            Some(pos) if pos > 0 => (&file_name[..pos], &file_name[pos..]),
            _ => (file_name.as_str(), ""),
        };
        for i in 1..=100_000u32 {
            let mut segs = base_segs[..base_segs.len().saturating_sub(1)].to_vec();
            segs.push(format!("{stem} ({i}){ext}"));
            let candidate = SafeRelPath {
                normalized: segs.join("/"),
                segments: segs,
            };
            if self.register(&candidate, false) == CollisionOutcome::Unique {
                return candidate;
            }
        }
        rel.clone()
    }
}

pub fn apply_duplicate_policy(
    policy: DuplicatePolicy,
    detector: &mut CollisionDetector,
    rel: &SafeRelPath,
    is_dir: bool,
) -> (Option<SafeRelPath>, CollisionOutcome) {
    let outcome = detector.register(rel, is_dir);
    match (&outcome, policy, is_dir) {
        (CollisionOutcome::Unique, _, _) => (Some(rel.clone()), outcome),
        (
            CollisionOutcome::DuplicateExact(_) | CollisionOutcome::DuplicateCaseFolded(_),
            DuplicatePolicy::Rename,
            false,
        ) => (Some(detector.allocate_renamed(rel)), outcome),
        _ => (None, outcome),
    }
}

/// Tracks both declared and actual streamed bytes to break zip bombs mid-stream.
#[derive(Debug, Clone)]
pub struct ZipBombBreaker {
    limits: SafetyLimits,
    total_actual_bytes: u64,
    total_compressed_bytes: u64,
    entries_seen: u64,
}

impl ZipBombBreaker {
    pub fn new(limits: SafetyLimits) -> Self {
        Self {
            limits,
            total_actual_bytes: 0,
            total_compressed_bytes: 0,
            entries_seen: 0,
        }
    }

    pub fn limits(&self) -> &SafetyLimits {
        &self.limits
    }

    pub fn total_actual_bytes(&self) -> u64 {
        self.total_actual_bytes
    }

    pub fn register_entry_header(
        &mut self,
        declared_uncompressed: u64,
        compressed: u64,
    ) -> Result<(), String> {
        self.entries_seen = self.entries_seen.saturating_add(1);
        if self.entries_seen > self.limits.max_entries {
            return Err(format!(
                "Entry count limit exceeded (>{}).",
                self.limits.max_entries
            ));
        }
        if declared_uncompressed > self.limits.max_entry_bytes {
            return Err(format!(
                "Declared entry size ({declared_uncompressed} bytes) exceeds limit ({} bytes).",
                self.limits.max_entry_bytes
            ));
        }
        self.total_compressed_bytes = self.total_compressed_bytes.saturating_add(compressed);
        self.check_ratio(declared_uncompressed, compressed)?;
        Ok(())
    }

    pub fn check_ratio(&self, uncompressed: u64, compressed: u64) -> Result<(), String> {
        if uncompressed < self.limits.min_ratio_check_bytes {
            return Ok(());
        }
        let denom = compressed.max(1);
        let ratio = uncompressed / denom;
        if ratio > u64::from(self.limits.max_ratio) {
            return Err(format!(
                "Compression ratio ({ratio}:1) exceeds safety limit ({}:1).",
                self.limits.max_ratio
            ));
        }
        Ok(())
    }

    pub fn record_streamed(
        &mut self,
        entry_actual: u64,
        entry_compressed: u64,
        delta: u64,
    ) -> Result<(), String> {
        if entry_actual > self.limits.max_entry_bytes {
            return Err(format!(
                "Streamed entry exceeded maximum entry size ({} bytes).",
                self.limits.max_entry_bytes
            ));
        }
        self.total_actual_bytes = self.total_actual_bytes.saturating_add(delta);
        if self.total_actual_bytes > self.limits.max_total_bytes {
            return Err(format!(
                "Cumulative extracted bytes exceeded safety limit ({} bytes).",
                self.limits.max_total_bytes
            ));
        }
        if entry_compressed > 0 {
            self.check_ratio(entry_actual, entry_compressed)?;
        }
        if self.total_compressed_bytes > 0 {
            self.check_ratio(self.total_actual_bytes, self.total_compressed_bytes)?;
        }
        Ok(())
    }
}

/// Streaming reader wrapper that enforces per-entry and cumulative byte/ratio limits while reading.
pub struct LimitedReader<'a, R: Read> {
    inner: R,
    breaker: &'a mut ZipBombBreaker,
    entry_actual: u64,
    entry_compressed: u64,
    declared_uncompressed: Option<u64>,
    check_declared_overshoot: bool,
    pub aborted_reason: Option<String>,
}

impl<'a, R: Read> LimitedReader<'a, R> {
    pub fn new(
        inner: R,
        breaker: &'a mut ZipBombBreaker,
        entry_compressed: u64,
        declared_uncompressed: Option<u64>,
    ) -> Self {
        Self {
            inner,
            breaker,
            entry_actual: 0,
            entry_compressed,
            declared_uncompressed,
            check_declared_overshoot: false,
            aborted_reason: None,
        }
    }

    pub fn with_declared_check(mut self, enabled: bool) -> Self {
        self.check_declared_overshoot = enabled;
        self
    }

    pub fn bytes_read(&self) -> u64 {
        self.entry_actual
    }
}

impl<R: Read> Read for LimitedReader<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        if n == 0 {
            return Ok(0);
        }
        let delta = n as u64;
        self.entry_actual = self.entry_actual.saturating_add(delta);
        if self.check_declared_overshoot {
            if let Some(declared) = self.declared_uncompressed {
                // Allow a generous small cushion only for formats with 0-filled unknowns;
                // for ZIP lying central directories, overshoot past declared is flagged immediately
                // if it exceeds declared by > 64 KiB (or 2x once > 1 KiB).
                let allowed = declared
                    .saturating_add(64 * 1024)
                    .max(declared.saturating_mul(2));
                if self.entry_actual > allowed {
                    let msg = format!(
                        "Actual stream length ({} bytes) grossly exceeds declared size ({declared} bytes).",
                        self.entry_actual
                    );
                    self.aborted_reason = Some(msg.clone());
                    return Err(io::Error::new(io::ErrorKind::InvalidData, msg));
                }
            }
        }
        if let Err(msg) =
            self.breaker
                .record_streamed(self.entry_actual, self.entry_compressed, delta)
        {
            self.aborted_reason = Some(msg.clone());
            return Err(io::Error::new(io::ErrorKind::InvalidData, msg));
        }
        Ok(n)
    }
}

/// Strips setuid (0o4000), setgid (0o2000), and sticky (0o1000) bits from POSIX modes.
pub fn sanitize_posix_mode(mode: u32) -> u32 {
    mode & 0o0777
}

/// Reads Windows Mark-of-the-Web (`Zone.Identifier` ADS) from an archive path, capped at 8 KiB.
#[cfg(target_os = "windows")]
pub fn read_archive_motw(archive_path: &Path) -> Option<Vec<u8>> {
    use std::ffi::OsString;
    let mut ads = OsString::from(archive_path.as_os_str());
    ads.push(":Zone.Identifier");
    let file = std::fs::File::open(PathBuf::from(ads)).ok()?;
    let mut buf = Vec::new();
    file.take(MAX_MOTW_BYTES).read_to_end(&mut buf).ok()?;
    if buf.is_empty() {
        None
    } else {
        Some(buf)
    }
}

#[cfg(not(target_os = "windows"))]
pub fn read_archive_motw(_archive_path: &Path) -> Option<Vec<u8>> {
    None
}

/// Propagates Windows Mark-of-the-Web (`Zone.Identifier` ADS) onto an extracted regular file.
#[cfg(target_os = "windows")]
pub fn write_extracted_motw(extracted_path: &Path, motw_bytes: &[u8]) {
    use std::ffi::OsString;
    use std::io::Write;
    if motw_bytes.is_empty() || motw_bytes.len() as u64 > MAX_MOTW_BYTES {
        return;
    }
    let mut ads = OsString::from(extracted_path.as_os_str());
    ads.push(":Zone.Identifier");
    if let Ok(mut f) = std::fs::File::create(PathBuf::from(ads)) {
        let _ = f.write_all(motw_bytes);
    }
}

#[cfg(not(target_os = "windows"))]
pub fn write_extracted_motw(_extracted_path: &Path, _motw_bytes: &[u8]) {}

/// Applies sanitized POSIX permissions on Unix (stripping setuid/setgid/sticky).
#[cfg(unix)]
pub fn apply_safe_posix_mode(path: &Path, raw_mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    let safe_mode = sanitize_posix_mode(raw_mode);
    if safe_mode != 0 {
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(safe_mode));
    }
}

#[cfg(not(unix))]
pub fn apply_safe_posix_mode(_path: &Path, _raw_mode: u32) {}
