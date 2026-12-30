use cael_core::storage::open_verified_local_file;
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::path::Path;

pub const ENTROPY_SAMPLE_BYTES: usize = 64 * 1024;
pub const HIGH_ENTROPY_THRESHOLD: f64 = 7.85;
pub const MAGIC_ENTROPY_THRESHOLD: f64 = 7.20;
pub const TINY_STORE_BYTES: u64 = 64;

pub const DEFAULT_ZSTD_RAM_MB: u32 = 128;
pub const MIN_ZSTD_RAM_MB: u32 = 16;
pub const MAX_ZSTD_RAM_MB: u32 = 2048;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum EntropyDecision {
    Compress { entropy: f64 },
    Store { reason: String, entropy: f64 },
}

impl EntropyDecision {
    pub fn should_store(&self) -> bool {
        matches!(self, EntropyDecision::Store { .. })
    }
}

/// Computes Shannon entropy (0.0..=8.0 bits/byte) in O(N) using a fixed 256-bin histogram.
pub fn shannon_entropy(sample: &[u8]) -> f64 {
    if sample.is_empty() {
        return 0.0;
    }
    let mut counts = [0u32; 256];
    for &b in sample {
        counts[b as usize] += 1;
    }
    let len = sample.len() as f64;
    let mut entropy = 0.0;
    for &c in &counts {
        if c == 0 {
            continue;
        }
        let p = (c as f64) / len;
        entropy -= p * p.log2();
    }
    entropy.clamp(0.0, 8.0)
}

/// Inspects magic bytes only (never trusts file extensions) for already-compressed formats.
pub fn has_compressed_magic(sample: &[u8]) -> Option<&'static str> {
    if sample.len() < 4 {
        return None;
    }
    // JPEG
    if sample.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Some("jpeg");
    }
    // PNG
    if sample.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        return Some("png");
    }
    // GIF
    if sample.starts_with(b"GIF87a") || sample.starts_with(b"GIF89a") {
        return Some("gif");
    }
    // WebP (RIFF....WEBP)
    if sample.len() >= 12 && sample.starts_with(b"RIFF") && &sample[8..12] == b"WEBP" {
        return Some("webp");
    }
    // MP4 / MOV / M4A / AVIF / HEIC (....ftyp)
    if sample.len() >= 12 && &sample[4..8] == b"ftyp" {
        return Some("isobmff");
    }
    // MKV / WebM (EBML)
    if sample.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) {
        return Some("matroska");
    }
    // FLAC / OGG / Opus / MP3
    if sample.starts_with(b"fLaC") {
        return Some("flac");
    }
    if sample.starts_with(b"OggS") {
        return Some("ogg");
    }
    if sample.starts_with(b"ID3") {
        return Some("mp3");
    }
    // ZIP / DOCX / XLSX / APK / JAR
    if sample.starts_with(&[0x50, 0x4B, 0x03, 0x04])
        || sample.starts_with(&[0x50, 0x4B, 0x05, 0x06])
    {
        return Some("zip");
    }
    // 7z
    if sample.starts_with(&[0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C]) {
        return Some("7z");
    }
    // RAR4 / RAR5
    if sample.starts_with(&[0x52, 0x61, 0x72, 0x21, 0x1A, 0x07]) {
        return Some("rar");
    }
    // gzip
    if sample.starts_with(&[0x1F, 0x8B]) {
        return Some("gzip");
    }
    // bzip2
    if sample.starts_with(b"BZh") {
        return Some("bzip2");
    }
    // xz
    if sample.starts_with(&[0xFD, 0x37, 0x7A, 0x58, 0x5A, 0x00]) {
        return Some("xz");
    }
    // zstd
    if sample.starts_with(&[0x28, 0xB5, 0x2F, 0xFD]) {
        return Some("zstd");
    }
    // woff2
    if sample.starts_with(b"wOF2") {
        return Some("woff2");
    }
    // JPEG XL (naked codestream or container)
    if sample.starts_with(&[0xFF, 0x0A])
        || sample.starts_with(&[
            0x00, 0x00, 0x00, 0x0C, 0x4A, 0x58, 0x4C, 0x20, 0x0D, 0x0A, 0x87, 0x0A,
        ])
    {
        return Some("jxl");
    }
    None
}

/// Evaluates an in-memory sample (capped at 64 KiB) to decide `Store` vs `Compress`.
/// Never trusts file extensions alone: a zero-filled `fake.jpg` compresses; a random `fake.txt` stores.
pub fn classify_sample(sample: &[u8], full_file_len: u64) -> EntropyDecision {
    let bounded = &sample[..sample.len().min(ENTROPY_SAMPLE_BYTES)];
    let entropy = shannon_entropy(bounded);
    let magic = has_compressed_magic(bounded);

    if let Some(kind) = magic {
        if entropy >= MAGIC_ENTROPY_THRESHOLD {
            return EntropyDecision::Store {
                reason: format!("Already compressed ({kind}, {entropy:.2} b/B)"),
                entropy,
            };
        }
    }
    if bounded.len() >= 256 && entropy >= HIGH_ENTROPY_THRESHOLD {
        return EntropyDecision::Store {
            reason: format!("High entropy data ({entropy:.2} b/B)"),
            entropy,
        };
    }
    if full_file_len > 0 && full_file_len < TINY_STORE_BYTES {
        return EntropyDecision::Store {
            reason: format!("Tiny file ({full_file_len} B)"),
            entropy,
        };
    }
    EntropyDecision::Compress { entropy }
}

/// Safely reads at most 64 KiB from a verified local regular file (`O_NOFOLLOW`, no UNC/ADS)
/// and decides `Store` vs `Compress`.
pub fn scan_file_entropy(path: &Path) -> std::io::Result<EntropyDecision> {
    let file = open_verified_local_file(path)?;
    let full_len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let mut sample = Vec::with_capacity(full_len.min(ENTROPY_SAMPLE_BYTES as u64) as usize);
    file.take(ENTROPY_SAMPLE_BYTES as u64)
        .read_to_end(&mut sample)?;
    Ok(classify_sample(&sample, full_len))
}

#[derive(Debug, Clone)]
pub struct SortableEntry {
    pub rel_path: String,
    pub size: u64,
    pub already_compressed: bool,
}

fn content_group_rank(ext: &str, already_compressed: bool) -> u8 {
    if already_compressed {
        return 7;
    }
    match ext {
        // Source & config
        "rs" | "c" | "cc" | "cpp" | "h" | "hpp" | "go" | "py" | "js" | "mjs" | "ts" | "tsx"
        | "jsx" | "java" | "cs" | "swift" | "kt" | "rb" | "php" | "sh" | "ps1" | "bat" | "sql"
        | "lua" | "zig" | "toml" | "yaml" | "yml" | "ini" | "cfg" | "conf" => 0,
        // Markup & structured text
        "html" | "htm" | "xml" | "svg" | "css" | "scss" | "json" | "jsonl" | "ndjson" | "csv"
        | "tsv" | "md" | "txt" | "rst" | "log" | "tex" => 1,
        // Documents / spreadsheets (uncompressed or structured)
        "rtf" | "eml" | "vcf" | "ics" => 2,
        // Uncompressed media / raw data
        "bmp" | "wav" | "aiff" | "tga" | "raw" | "pcm" | "ppm" => 3,
        // Executables / libraries / object files
        "exe" | "dll" | "so" | "dylib" | "wasm" | "o" | "obj" | "lib" | "a" | "pdb" => 4,
        // Generic binaries
        "bin" | "dat" | "db" | "sqlite" | "sqlite3" | "iso" => 5,
        // Unknown
        _ => 6,
    }
}

/// Deterministically sorts entries by content group, extension, filename suffix/stem, and
/// normalized relative path so solid `.tar.zst` and `.7z` archives maximize cross-file matching.
pub fn sort_for_solid_compression<T, F>(items: &mut [T], key_fn: F)
where
    F: Fn(&T) -> SortableEntry,
{
    items.sort_by_cached_key(|item| {
        let meta = key_fn(item);
        let lower_path = meta.rel_path.to_lowercase();
        let file_name = lower_path
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(&lower_path)
            .to_string();
        let ext = match file_name.rfind('.') {
            Some(pos) if pos > 0 => file_name[pos + 1..].to_string(),
            _ => String::new(),
        };
        let rank = content_group_rank(&ext, meta.already_compressed);
        // Bucket roughly by order-of-magnitude size inside the same extension so similar
        // small config files sit right next to each other.
        let size_bucket = if meta.size == 0 {
            0u8
        } else {
            meta.size.ilog2().min(63) as u8
        };
        (rank, ext, size_bucket, file_name, meta.rel_path)
    });
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ZstdWindowPlan {
    pub window_log: u32,
    pub window_bytes: u64,
    pub effective_ram_mb: u32,
    pub long_distance: bool,
    pub clamped_by_host_ram: bool,
}

/// Queries available physical RAM safely with zero external crates.
pub fn detect_available_ram_bytes() -> Option<u64> {
    #[cfg(target_os = "windows")]
    {
        #[repr(C)]
        struct MemoryStatusEx {
            dw_length: u32,
            dw_memory_load: u32,
            ull_total_phys: u64,
            ull_avail_phys: u64,
            ull_total_page_file: u64,
            ull_avail_page_file: u64,
            ull_total_virtual: u64,
            ull_avail_virtual: u64,
            ull_avail_extended_virtual: u64,
        }
        extern "system" {
            fn GlobalMemoryStatusEx(lp_buffer: *mut MemoryStatusEx) -> i32;
        }
        let mut status = MemoryStatusEx {
            dw_length: std::mem::size_of::<MemoryStatusEx>() as u32,
            dw_memory_load: 0,
            ull_total_phys: 0,
            ull_avail_phys: 0,
            ull_total_page_file: 0,
            ull_avail_page_file: 0,
            ull_total_virtual: 0,
            ull_avail_virtual: 0,
            ull_avail_extended_virtual: 0,
        };
        let ok = unsafe { GlobalMemoryStatusEx(&mut status) };
        if ok != 0 && status.ull_avail_phys > 0 {
            Some(status.ull_avail_phys)
        } else {
            None
        }
    }
    #[cfg(target_os = "linux")]
    {
        let file = std::fs::File::open("/proc/meminfo").ok()?;
        let mut text = String::new();
        file.take(64 * 1024).read_to_string(&mut text).ok()?;
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix("MemAvailable:") {
                let kb: u64 = rest.split_whitespace().next()?.parse().ok()?;
                return Some(kb.saturating_mul(1024));
            }
        }
        None
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        None
    }
}

/// Computes a RAM-safe standard `zstd --long` window log plan.
/// Caps `window_bytes` to `min(requested_ram_mb * MiB, available_ram / 4, max_hard_cap)` so
/// low-memory systems cannot OOM, and avoids over-allocating on small inputs.
pub fn resolve_zstd_window_plan(
    requested_ram_mb: u32,
    available_ram_bytes: Option<u64>,
    total_source_bytes: u64,
    enable_long: bool,
) -> ZstdWindowPlan {
    let clamped_req_mb = requested_ram_mb.clamp(MIN_ZSTD_RAM_MB, MAX_ZSTD_RAM_MB);
    let req_bytes = u64::from(clamped_req_mb) * 1024 * 1024;
    let host_budget = available_ram_bytes
        .map(|a| a / 4)
        .unwrap_or(u64::from(DEFAULT_ZSTD_RAM_MB) * 1024 * 1024)
        .max(u64::from(MIN_ZSTD_RAM_MB) * 1024 * 1024);

    let max_log_arch: u32 = if cfg!(target_pointer_width = "64") {
        31
    } else {
        27
    };

    let clamped_by_host_ram = req_bytes > host_budget;
    let effective_budget = req_bytes.min(host_budget);

    // Pick largest power of two <= effective_budget.
    let mut window_log = 63u32.saturating_sub(effective_budget.max(1024).leading_zeros());
    window_log = window_log.clamp(10, max_log_arch);

    if !enable_long {
        window_log = window_log.min(22);
    }

    // Do not allocate a giant window when the entire archive input is much smaller.
    if total_source_bytes > 0 {
        let input_log = if total_source_bytes <= 1024 {
            10
        } else {
            64u32.saturating_sub((total_source_bytes - 1).leading_zeros())
        };
        window_log = window_log.min(input_log.max(10));
    }

    let window_bytes = 1u64 << window_log;
    let effective_ram_mb = (window_bytes / (1024 * 1024)).max(1) as u32;
    let long_distance = enable_long && window_log >= 20;

    ZstdWindowPlan {
        window_log,
        window_bytes,
        effective_ram_mb,
        long_distance,
        clamped_by_host_ram,
    }
}

/// Computes a safe upper bound for untrusted `.tar.zst` decoding (`DParameter::WindowLogMax`)
/// so a malicious archive declaring a 2 GiB window cannot OOM the preview/extractor.
pub fn resolve_decoder_window_log_max(
    configured_cap_mb: u32,
    available_ram_bytes: Option<u64>,
) -> u32 {
    let plan = resolve_zstd_window_plan(configured_cap_mb, available_ram_bytes, 0, true);
    plan.window_log.clamp(20, 30)
}
