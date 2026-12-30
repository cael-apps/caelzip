# Third-Party Licenses & Notices

CaelZip is licensed under the MIT License (`LICENSE`). It embeds open-source font assets via `cael-kit` (`cael-ui`) and builds on open-source Rust crates. CaelZip does **not** bundle proprietary `unrar`.

## Bundled Font Assets (via `cael-kit` / `cael-ui`)

| Font Family | Format | License | Source |
| --- | --- | --- | --- |
| **Atkinson Hyperlegible Next** (upright + italic variable, weights `200 800`) | WOFF2 | SIL OFL 1.1 (`cael-kit`: `crates/cael-ui/assets/fonts/OFL.txt`, https://openfontlicense.org/) | https://github.com/googlefonts/atkinson-hyperlegible-next (`7925f50f`) |
| **Atkinson Hyperlegible Mono** (upright + italic variable, weights `200 800`) | WOFF2 | SIL OFL 1.1 (`cael-kit`: `crates/cael-ui/assets/fonts/OFL.txt`, https://openfontlicense.org/) | https://github.com/googlefonts/atkinson-hyperlegible-next-mono (`154d5036`) |

## Rust Crates (`Cargo.toml`)

| Crate | License | Purpose |
| --- | --- | --- |
| `cael-core` / `cael-shell` / `cael-ui` | MIT | Shared CaelApps runtime, localization, fonts, themes, CSP, and UI chrome |
| `tao` | Apache-2.0 | Native windowing and event loop |
| `wry` | Apache-2.0 OR MIT | WebView2 / WebKitGTK embedding and custom protocols |
| `serde` / `serde_json` | MIT OR Apache-2.0 | Configuration, metadata, and IPC JSON serialization |
| `rfd` | MIT | Native OS file and folder dialogs |
| `zip` | MIT | Pure-Rust-friendly ZIP archive reading and writing |
| `tar` | MIT OR Apache-2.0 | Standard TAR archive reading and writing |
| `flate2` | MIT OR Apache-2.0 | Pure-Rust (`rust_backend`) DEFLATE/gzip compression and build-time locale gzip |
| `bzip2` (`libbz2-rs-sys`) | MIT OR Apache-2.0 (Zlib) | Pure-Rust bzip2 compression and decompression |
| `zstd` (`zstd-sys` / `libzstd`) | MIT / BSD-3-Clause | RFC 8878 Zstd compression with RAM-capped `--long` window sizing |
| `lzma-rust2` | Apache-2.0 | Pure-Rust LZMA/LZMA2/XZ compression and decompression |
| `sevenz-rust2` | Apache-2.0 | Pure-Rust 7z archive reading and solid-block writing |
| `globset` | Unlicense OR MIT | Linear-time archive exclusion glob matching |
| `sha2` | MIT OR Apache-2.0 | Pure-Rust SHA-256 hashing for archive-to-archive diff |
| `crc32fast` | MIT OR Apache-2.0 | Fast CRC-32 checksumming |
| `base64` | MIT OR Apache-2.0 | Data-URI encoding for strictly allowlisted raster image previews |
| `time` | MIT OR Apache-2.0 | RFC 3339 archive timestamp formatting |
