# Changelog

All notable changes to **CaelZip** will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.1.0] - 2026-12-29

### Added
- Initial **CaelZip** `v0.1.0` MVP scaffolded from `cael-apps/cael-app-template` (`cael-kit v0.10.0`).
- Read/write support for standard archive formats: `.zip`, `.7z`, `.tar`, `.tar.gz`/`.tgz`, `.tar.zst`/`.tzst`, `.tar.bz2`/`.tbz2`, and `.tar.xz`/`.txz`. Read-only `.rar` is explicitly deferred pending an open-source license audit (no proprietary `unrar` bundled).
- **Smart Compression (100% standard formats):** bounded 64 KiB entropy and magic-byte pre-scan auto-`Store`, deterministic similarity/extension sorting for solid archives, and RAM-capped `zstd --long` (128 MiB default, configurable 16 MiB–2 GiB and clamped to host RAM).
- **Hardened Extraction:** canonical path/zip-slip/UNC/device/NTFS-ADS/reserved-name validation, multi-hop symlink/reparse/hardlink escape blocking, safe-skip default for duplicate & case-folded collisions with pre-flight warning, streamed byte/ratio/entry-count zip-bomb circuit breakers (including lying central-directory sizes), Windows `Zone.Identifier` MOTW propagation, and Linux setuid/setgid stripping.
- Virtualized archive tree browser, instant search/filter, safe capped in-memory preview (4 MiB text / 16 MiB raster image, escaped HTML/XML/SVG), archive creation wizard with Smart Compression controls, pre-flight safety modal, `Test Archive`, and archive-to-archive tree/SHA-256 diff.
- Custom rounded-squircle amber-gold zipper icon (`icon.ico`, `icon_64.rgba`, Linux PNGs).
- Hostile-input integration test suite covering zip-slip, ADS/reserved names, multi-hop symlink escapes, lying central-directory sizes, high-ratio zip bombs, invalid UTF-8 names, duplicate collisions, spoofed-extension entropy auto-`Store`, tight-RAM `zstd --long` caps, POSIX mode sanitization, and all 7 format round-trips.
