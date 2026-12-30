use caelzip::archive::{
    create_archive, detect_format, extract_archive, inspect_archive, preview_entry, test_archive,
    test_zstd_with_ram_cap, ArchiveError, ArchiveFormat, CreateOptions, ExtractOptions,
    PreviewResult, SmartCompressionOptions,
};
use caelzip::config::DuplicatePolicy;
use caelzip::diff::{diff_archives, DiffStatus};
use caelzip::safety::{
    sanitize_posix_mode, validate_entry_path, CollisionDetector, CollisionOutcome,
    LinkSafetyChecker, PathViolation, SafetyFlagKind, SafetyLimits,
};
use caelzip::smart::{
    classify_sample, resolve_decoder_window_log_max, resolve_zstd_window_plan,
    sort_for_solid_compression, SortableEntry,
};
use flate2::write::DeflateEncoder;
use flate2::Compression;
use std::fs::{self, File};
use std::io::Write;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use tar::{Builder as TarBuilder, EntryType, Header as TarHeader};
use tempfile::TempDir;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

fn write_raw_zip_single(
    path: &Path,
    raw_name: &[u8],
    utf8_flag: bool,
    method: u16,
    declared_uncomp: u32,
    compressed_bytes: &[u8],
    crc: u32,
) {
    let flags: u16 = if utf8_flag { 0x0800 } else { 0x0000 };
    let mut out = Vec::new();
    let local_offset = out.len() as u32;

    // Local file header
    out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
    out.extend_from_slice(&20u16.to_le_bytes()); // version needed
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&method.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // mtime
    out.extend_from_slice(&0u16.to_le_bytes()); // mdate
    out.extend_from_slice(&crc.to_le_bytes());
    out.extend_from_slice(&(compressed_bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(&declared_uncomp.to_le_bytes());
    out.extend_from_slice(&(raw_name.len() as u16).to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // extra len
    out.extend_from_slice(raw_name);
    out.extend_from_slice(compressed_bytes);

    let cd_offset = out.len() as u32;
    // Central directory header
    out.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
    out.extend_from_slice(&20u16.to_le_bytes()); // made by
    out.extend_from_slice(&20u16.to_le_bytes()); // needed
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&method.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&crc.to_le_bytes());
    out.extend_from_slice(&(compressed_bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(&declared_uncomp.to_le_bytes());
    out.extend_from_slice(&(raw_name.len() as u16).to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // extra len
    out.extend_from_slice(&0u16.to_le_bytes()); // comment len
    out.extend_from_slice(&0u16.to_le_bytes()); // disk
    out.extend_from_slice(&0u16.to_le_bytes()); // int attrs
    out.extend_from_slice(&0u32.to_le_bytes()); // ext attrs
    out.extend_from_slice(&local_offset.to_le_bytes());
    out.extend_from_slice(raw_name);

    let cd_size = (out.len() as u32) - cd_offset;
    // EOCD
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());

    fs::write(path, out).expect("write raw zip");
}

#[test]
fn test_path_validator_blocks_zip_slip_ads_reserved_and_unc() {
    let blocked = [
        ("../escape.txt", PathViolation::ParentTraversal),
        ("a/../../escape.txt", PathViolation::ParentTraversal),
        (r"a\..\..\escape.txt", PathViolation::ParentTraversal),
        ("/etc/passwd", PathViolation::AbsolutePath),
        (r"\Windows\System32\cmd.exe", PathViolation::AbsolutePath),
        (r"C:\evil.txt", PathViolation::DrivePrefix),
        (r"\\server\share\evil.txt", PathViolation::UncOrDevice),
        (r"//server/share/evil.txt", PathViolation::UncOrDevice),
        (r"\\?\GLOBALROOT\Device\Mup\a", PathViolation::UncOrDevice),
        (r"\\.\PhysicalDrive0", PathViolation::UncOrDevice),
        ("notes.txt:Zone.Identifier", PathViolation::NtfsAds),
        ("dir:ads/a.txt", PathViolation::NtfsAds),
        ("a/b\0c.txt", PathViolation::ControlChars),
    ];
    for (input, expected) in blocked {
        assert_eq!(
            validate_entry_path(input, false),
            Err(expected),
            "expected block for {input:?}"
        );
    }

    for reserved in ["CON", "NUL.txt", "AUX", "COM1.log", "LPT9", "sub/prn.dat"] {
        assert!(
            matches!(
                validate_entry_path(reserved, false),
                Err(PathViolation::ReservedName(_))
            ),
            "expected reserved-name block for {reserved:?}"
        );
    }

    for trailing in ["foo.", "bar ", "dir /ok.txt"] {
        assert!(
            matches!(
                validate_entry_path(trailing, false),
                Err(PathViolation::TrailingDotOrSpace(_))
            ),
            "expected trailing dot/space block for {trailing:?}"
        );
    }

    assert_eq!(
        validate_entry_path("bad", true),
        Err(PathViolation::InvalidUtf8)
    );
    assert_eq!(
        validate_entry_path("safe/sub/hello.txt", false)
            .unwrap()
            .as_str(),
        "safe/sub/hello.txt"
    );
}

#[test]
fn test_multihop_symlink_and_hardlink_escape_blocking() {
    let mut checker = LinkSafetyChecker::new(8);
    assert!(checker
        .register_symlink(&validate_entry_path("dir/a", false).unwrap(), "../other")
        .is_ok());
    // Multi-hop: dir/b -> a/../../outside escapes root!
    assert!(checker
        .register_symlink(
            &validate_entry_path("dir/b", false).unwrap(),
            "a/../../outside"
        )
        .is_err());

    // Direct escape and cycle
    assert!(checker
        .register_symlink(
            &validate_entry_path("esc", false).unwrap(),
            "../../etc/passwd"
        )
        .is_err());
    assert!(checker
        .register_symlink(&validate_entry_path("cyc1", false).unwrap(), "cyc2")
        .is_ok());
    assert!(checker
        .register_symlink(&validate_entry_path("cyc2", false).unwrap(), "cyc1")
        .is_err());

    // Hardlink targeting outside or a symlink
    assert!(checker
        .check_hardlink(
            &validate_entry_path("hl", false).unwrap(),
            "../../etc/shadow"
        )
        .is_err());
    assert!(checker
        .check_hardlink(&validate_entry_path("hl2", false).unwrap(), "dir/a")
        .is_err());

    // TAR archive with escaping symlink + payload traversing it
    let tmp = TempDir::new().unwrap();
    let tar_path = tmp.path().join("evil.tar");
    {
        let f = File::create(&tar_path).unwrap();
        let mut tb = TarBuilder::new(f);
        let mut sym = TarHeader::new_gnu();
        sym.set_entry_type(EntryType::Symlink);
        sym.set_size(0);
        sym.set_mode(0o777);
        sym.set_cksum();
        tb.append_link(&mut sym, "escape_link", "../../outside")
            .unwrap();

        let data = b"pwned";
        let mut payload = TarHeader::new_gnu();
        payload.set_entry_type(EntryType::Regular);
        payload.set_size(data.len() as u64);
        payload.set_mode(0o644);
        payload.set_cksum();
        tb.append_data(&mut payload, "escape_link/drop.txt", &data[..])
            .unwrap();
        tb.finish().unwrap();
    }

    let inspect = inspect_archive(&tar_path, &SafetyLimits::default()).unwrap();
    assert!(inspect.preflight.blocked_count >= 2);
    assert!(inspect
        .preflight
        .flags
        .iter()
        .any(|f| f.kind == SafetyFlagKind::SymlinkEscape));

    let out = tmp.path().join("out");
    let cancel = AtomicBool::new(false);
    let rep = extract_archive(
        &tar_path,
        &out,
        &ExtractOptions::default(),
        &SafetyLimits::default(),
        &cancel,
        |_| {},
    )
    .unwrap();
    assert_eq!(rep.extracted_files, 0);
    assert!(!out.join("escape_link").exists());
}

#[test]
fn test_lying_central_directory_size_caught_mid_stream() {
    let tmp = TempDir::new().unwrap();
    let zip_path = tmp.path().join("lying.zip");

    // 4 MiB of zeros deflate to a few KiB, while central directory lies and claims 10 bytes.
    let big = vec![0u8; 4 * 1024 * 1024];
    let crc = crc32fast::hash(&big);
    let mut enc = DeflateEncoder::new(Vec::new(), Compression::best());
    enc.write_all(&big).unwrap();
    let compressed = enc.finish().unwrap();

    write_raw_zip_single(&zip_path, b"lie.bin", true, 8, 10, &compressed, crc);

    let out = tmp.path().join("out");
    let cancel = AtomicBool::new(false);
    let err = extract_archive(
        &zip_path,
        &out,
        &ExtractOptions::default(),
        &SafetyLimits::default(),
        &cancel,
        |_| {},
    )
    .unwrap_err();
    assert!(
        matches!(err, ArchiveError::BombDetected(_)),
        "expected BombDetected, got {err:?}"
    );
    assert!(
        !out.join("lie.bin").exists(),
        "partial file must be deleted"
    );
}

#[test]
fn test_high_ratio_zip_bomb_and_entry_limit() {
    let tmp = TempDir::new().unwrap();
    let bomb_path = tmp.path().join("bomb.zip");
    {
        let f = File::create(&bomb_path).unwrap();
        let mut zw = ZipWriter::new(f);
        let opts = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Deflated)
            .compression_level(Some(9));
        zw.start_file("zeros.bin", opts).unwrap();
        let chunk = vec![0u8; 64 * 1024];
        for _ in 0..160 {
            zw.write_all(&chunk).unwrap(); // 10 MiB zeros -> ~10 KiB (>900:1 ratio)
        }
        zw.finish().unwrap();
    }

    let limits = SafetyLimits {
        max_ratio: 100,
        min_ratio_check_bytes: 1024 * 1024,
        ..SafetyLimits::default()
    };
    let ins = inspect_archive(&bomb_path, &limits).unwrap();
    assert!(ins
        .preflight
        .flags
        .iter()
        .any(|f| f.kind == SafetyFlagKind::HighRatio));

    let cancel = AtomicBool::new(false);
    let err = extract_archive(
        &bomb_path,
        &tmp.path().join("extract"),
        &ExtractOptions::default(),
        &limits,
        &cancel,
        |_| {},
    )
    .unwrap_err();
    assert!(matches!(err, ArchiveError::BombDetected(_)));

    // Entry count limit
    let tiny_limits = SafetyLimits {
        max_entries: 0,
        ..SafetyLimits::default()
    };
    let err2 = inspect_archive(&bomb_path, &tiny_limits).unwrap_err();
    assert!(matches!(err2, ArchiveError::BombDetected(_)));
}

#[test]
fn test_invalid_utf8_entry_name_flagged_and_blocked() {
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("bad_utf8.zip");
    let data = b"hello";
    let crc = crc32fast::hash(data);
    write_raw_zip_single(&path, b"bad_\xFF\xFE.txt", false, 0, 5, data, crc);

    let ins = inspect_archive(&path, &SafetyLimits::default()).unwrap();
    assert_eq!(ins.preflight.invalid_utf8_count, 1);
    assert!(ins.entries[0].invalid_utf8);

    let out = tmp.path().join("out");
    let cancel = AtomicBool::new(false);
    let rep = extract_archive(
        &path,
        &out,
        &ExtractOptions::default(),
        &SafetyLimits::default(),
        &cancel,
        |_| {},
    )
    .unwrap();
    assert_eq!(rep.extracted_files, 0);
    assert_eq!(rep.blocked_entries, 1);
}

#[test]
fn test_duplicate_and_case_collision_safe_skip_default() {
    let mut cd = CollisionDetector::new();
    let a = validate_entry_path("README.md", false).unwrap();
    let b = validate_entry_path("readme.md", false).unwrap();
    let c = validate_entry_path("README.md", false).unwrap();
    let d = validate_entry_path("README.md/child.txt", false).unwrap();
    assert_eq!(cd.register(&a, false), CollisionOutcome::Unique);
    assert!(matches!(
        cd.register(&b, false),
        CollisionOutcome::DuplicateCaseFolded(_)
    ));
    assert!(matches!(
        cd.register(&c, false),
        CollisionOutcome::DuplicateExact(_)
    ));
    assert!(matches!(
        cd.register(&d, false),
        CollisionOutcome::FileDirConflict(_)
    ));

    let tmp = TempDir::new().unwrap();
    let zpath = tmp.path().join("dups.zip");
    {
        let f = File::create(&zpath).unwrap();
        let mut zw = ZipWriter::new(f);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        zw.start_file("Note.txt", opts).unwrap();
        zw.write_all(b"FIRST").unwrap();
        zw.start_file("note.txt", opts).unwrap();
        zw.write_all(b"SECOND").unwrap();
        zw.finish().unwrap();
    }

    let ins = inspect_archive(&zpath, &SafetyLimits::default()).unwrap();
    assert_eq!(ins.preflight.duplicate_count, 1);

    let out = tmp.path().join("out_skip");
    let cancel = AtomicBool::new(false);
    let rep = extract_archive(
        &zpath,
        &out,
        &ExtractOptions {
            duplicate_policy: DuplicatePolicy::SafeSkip,
            selected_indices: None,
        },
        &SafetyLimits::default(),
        &cancel,
        |_| {},
    )
    .unwrap();
    assert_eq!(rep.extracted_files, 1);
    assert_eq!(rep.skipped_entries, 1);
    assert_eq!(fs::read(out.join("Note.txt")).unwrap(), b"FIRST");
}

#[test]
fn test_spoofed_extension_entropy_auto_store_and_similarity_sort() {
    // High-entropy pseudo-random bytes spoofed as ".txt" -> MUST auto-Store.
    let mut rng: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut high = Vec::with_capacity(64 * 1024);
    for _ in 0..(64 * 1024) {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        high.push((rng & 0xFF) as u8);
    }
    assert!(classify_sample(&high, high.len() as u64).should_store());

    // Zero-filled bytes spoofed as ".jpg" -> MUST Compress (magic doesn't match, entropy ~0).
    let zeros = vec![0u8; 64 * 1024];
    assert!(!classify_sample(&zeros, zeros.len() as u64).should_store());

    // Determinism of similarity sorting regardless of input permutation.
    let mut a = vec![
        SortableEntry {
            rel_path: "assets/photo.jpg".into(),
            size: 1000,
            already_compressed: true,
        },
        SortableEntry {
            rel_path: "docs/b.md".into(),
            size: 200,
            already_compressed: false,
        },
        SortableEntry {
            rel_path: "src/main.rs".into(),
            size: 500,
            already_compressed: false,
        },
        SortableEntry {
            rel_path: "docs/a.md".into(),
            size: 200,
            already_compressed: false,
        },
    ];
    let mut b = a.clone();
    b.reverse();
    sort_for_solid_compression(&mut a, |x| x.clone());
    sort_for_solid_compression(&mut b, |x| x.clone());
    let paths_a: Vec<_> = a.iter().map(|x| x.rel_path.as_str()).collect();
    let paths_b: Vec<_> = b.iter().map(|x| x.rel_path.as_str()).collect();
    assert_eq!(paths_a, paths_b);
    assert_eq!(paths_a[0], "src/main.rs");
    assert_eq!(paths_a.last().copied(), Some("assets/photo.jpg"));
}

#[test]
fn test_tight_ram_zstd_long_caps() {
    // Request 2048 MiB on a machine reporting only 256 MiB free RAM -> budget is 64 MiB.
    let plan = resolve_zstd_window_plan(2048, Some(256 * 1024 * 1024), 512 * 1024 * 1024, true);
    assert!(plan.clamped_by_host_ram);
    assert!(plan.effective_ram_mb <= 64);
    assert!(plan.window_log <= 26);

    let max_log = resolve_decoder_window_log_max(16, Some(64 * 1024 * 1024));
    assert!(max_log <= 24);

    // Create a .tar.zst using window_log=22 (4 MiB) and confirm capped decoder succeeds cleanly.
    let tmp = TempDir::new().unwrap();
    let zst_path = tmp.path().join("cap.tar.zst");
    let src_file = tmp.path().join("data.txt");
    fs::write(&src_file, "hello zstd long window ".repeat(4000)).unwrap();
    let cancel = AtomicBool::new(false);
    let rep = create_archive(
        &CreateOptions {
            sources: vec![src_file],
            output_path: zst_path.clone(),
            format: ArchiveFormat::TarZst,
            level: 3,
            smart: SmartCompressionOptions {
                auto_store: true,
                similarity_sort: true,
                zstd_long: true,
                zstd_ram_mb: 16,
            },
            exclude_globs: Vec::new(),
            root_folder: None,
        },
        &cancel,
        |_| {},
    )
    .unwrap();
    assert!(rep.zstd_plan.is_some());
    assert!(test_zstd_with_ram_cap(
        &zst_path,
        16,
        Some(64 * 1024 * 1024),
        &SafetyLimits::default()
    )
    .is_ok());
}

#[test]
fn test_all_seven_formats_roundtrip_test_and_diff() {
    let tmp = TempDir::new().unwrap();
    let src_dir = tmp.path().join("sample");
    fs::create_dir_all(src_dir.join("sub")).unwrap();
    fs::write(
        src_dir.join("hello.txt"),
        "hello caelzip world!\n".repeat(64),
    )
    .unwrap();
    fs::write(
        src_dir.join("sub").join("page.html"),
        "<!doctype html><html><body><script>alert(1)</script><p>Preview test content repeated for compression check.</p></body></html>",
    )
    .unwrap();

    // High-entropy spoofed file to confirm smart auto-store runs cleanly in ZIP/7z.
    let mut rng: u64 = 0x1234_5678_9ABC_DEF0;
    let mut rand_bytes = Vec::with_capacity(4096);
    for _ in 0..4096 {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        rand_bytes.push((rng & 0xFF) as u8);
    }
    fs::write(src_dir.join("noise.txt"), &rand_bytes).unwrap();

    let formats = [
        ArchiveFormat::Zip,
        ArchiveFormat::SevenZ,
        ArchiveFormat::Tar,
        ArchiveFormat::TarGz,
        ArchiveFormat::TarZst,
        ArchiveFormat::TarBz2,
        ArchiveFormat::TarXz,
    ];
    let cancel = AtomicBool::new(false);
    let limits = SafetyLimits::default();

    for fmt in formats {
        let out_archive = tmp.path().join(format!("test.{}", fmt.extension()));
        let crep = create_archive(
            &CreateOptions {
                sources: vec![src_dir.clone()],
                output_path: out_archive.clone(),
                format: fmt,
                level: 3,
                smart: SmartCompressionOptions::default(),
                exclude_globs: Vec::new(),
                root_folder: None,
            },
            &cancel,
            |_| {},
        )
        .unwrap_or_else(|e| panic!("create {} failed: {e}", fmt.label()));
        assert_eq!(
            crep.stored_count,
            1,
            "expected noise.txt auto-stored for {}",
            fmt.label()
        );

        let ins = inspect_archive(&out_archive, &limits)
            .unwrap_or_else(|e| panic!("inspect {} failed: {e}", fmt.label()));
        assert_eq!(ins.format, fmt);
        assert!(ins.preflight.file_count == 3);

        let trep = test_archive(&out_archive, &limits, &cancel, |_| {}).unwrap();
        assert!(
            trep.ok,
            "test_archive failed for {}: {:?}",
            fmt.label(),
            trep.failed_entries
        );

        // Verify HTML preview is strictly flagged as escaped text!
        let html_idx = ins
            .entries
            .iter()
            .find(|e| e.display_name.ends_with("page.html"))
            .unwrap()
            .index;
        let prev = preview_entry(&out_archive, html_idx, &limits).unwrap();
        match prev {
            PreviewResult::Text {
                is_markup_escaped,
                content,
                ..
            } => {
                assert!(is_markup_escaped);
                assert!(content.contains("<script>"));
            }
            other => panic!("expected escaped text preview for html, got {other:?}"),
        }

        let extract_dir = tmp
            .path()
            .join(format!("ex_{}", fmt.extension().replace('.', "_")));
        let erep = extract_archive(
            &out_archive,
            &extract_dir,
            &ExtractOptions::default(),
            &limits,
            &cancel,
            |_| {},
        )
        .unwrap_or_else(|e| panic!("extract {} failed: {e}", fmt.label()));
        assert_eq!(erep.extracted_files, 3);
        assert_eq!(
            fs::read(extract_dir.join("sample").join("noise.txt")).unwrap(),
            rand_bytes
        );
    }

    // Archive-to-archive diff between modified ZIPs
    let left_zip = tmp.path().join("test.zip");
    let right_dir = tmp.path().join("sample_v2");
    fs::create_dir_all(right_dir.join("sub")).unwrap();
    fs::write(right_dir.join("hello.txt"), "modified payload").unwrap();
    fs::write(right_dir.join("added.txt"), "brand new").unwrap();
    let right_zip = tmp.path().join("right.zip");
    create_archive(
        &CreateOptions {
            sources: vec![right_dir.join("hello.txt"), right_dir.join("added.txt")],
            output_path: right_zip.clone(),
            format: ArchiveFormat::Zip,
            level: 3,
            smart: SmartCompressionOptions::default(),
            exclude_globs: Vec::new(),
            root_folder: Some("sample".to_string()),
        },
        &cancel,
        |_| {},
    )
    .unwrap();
    let diff = diff_archives(&left_zip, &right_zip, &limits, &cancel).unwrap();
    assert!(diff
        .entries
        .iter()
        .any(|e| e.status == DiffStatus::Modified));
    assert!(diff.entries.iter().any(|e| e.status == DiffStatus::Added));
    assert!(diff.entries.iter().any(|e| e.status == DiffStatus::Removed));

    // RAR magic returns explicit deferred message
    let rar = tmp.path().join("legacy.rar");
    fs::write(&rar, b"Rar!\x1A\x07\x01\x00").unwrap();
    assert!(matches!(
        detect_format(&rar),
        Err(ArchiveError::RarDeferred)
    ));

    // Magic-byte sniffing overrides bogus extension
    let renamed = tmp.path().join("mystery.bin");
    fs::copy(&left_zip, &renamed).unwrap();
    assert_eq!(detect_format(&renamed).unwrap(), ArchiveFormat::Zip);

    // POSIX mode sanitization strips setuid/setgid/sticky
    assert_eq!(sanitize_posix_mode(0o4755), 0o0755);
    assert_eq!(sanitize_posix_mode(0o6750), 0o0750);
    assert_eq!(sanitize_posix_mode(0o1777), 0o0777);
}
