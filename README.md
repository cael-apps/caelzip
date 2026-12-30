# CaelZip

Security-first, strictly offline compressed archive manager for Windows and Linux with **Smart Compression** on 100% standard formats (zero proprietary format lock-in).

## Supported Formats (`v0.1.0`)

- **Read & Write:** `.zip`, `.7z`, `.tar`, `.tar.gz` / `.tgz`, `.tar.zst` / `.tzst`, `.tar.bz2` / `.tbz2`, `.tar.xz` / `.txz`
- **Deferred (Post-MVP):** Read-only `.rar` is deferred pending an open-source license audit; CaelZip does **not** bundle proprietary `unrar`.

## Key Features

- **Smart Compression (100% standard formats):**
  - Bounded **64 KiB** entropy + magic-byte pre-scan automatically selects `Store` for high-entropy or already-compressed files (and never trusts file extensions alone).
  - Deterministic **similarity / extension sorting** groups comparable entries together for solid `.tar.zst` and `.7z` archives.
  - **RAM-capped `zstd --long`** distance matching (safe **128 MiB** default, configurable up to **2 GiB**, automatically clamped to at most 25% of free host RAM) produces standard RFC 8878 frames.
- **Hardened Extraction:**
  - Canonical path validation blocking zip-slip (`..` and backslash traversal), absolute paths, drive prefixes, UNC/device namespaces, NTFS ADS colons, Windows reserved device names (`CON`, `NUL`, `AUX`, `COM1`–`9`, `LPT1`–`9`), trailing dots/spaces, control chars, and invalid UTF-8 entry names.
  - Multi-hop symlink, junction/reparse-point, and hardlink escape blocking (pre-flight virtual link-chain check + disk ancestor verification; links are skipped by default).
  - Default **safe-skip** handling for exact duplicates, Windows case-folded collisions, and file/directory prefix conflicts with pre-flight safety warnings (optional rename override in the pre-flight dialog).
  - Streamed byte, ratio, and entry-count **zip-bomb circuit breakers** (including catching lying ZIP central-directory sizes mid-stream and deleting partial output files).
  - Windows **Mark-of-the-Web (`Zone.Identifier`)** propagation when extracting from a tagged archive; Linux **setuid/setgid/sticky** bit stripping.
- **Browser, Safe Preview & Diff:**
  - Virtualized archive grid with sorting and instant search/type filtering.
  - Strictly in-memory preview (**4 MiB** text / **16 MiB** raster image cap); HTML, XML, and SVG are always rendered as escaped plain text.
  - `Test Archive` integrity verification and archive-to-archive tree/SHA-256 diff.

## Keyboard Shortcuts

| Shortcut | Action |
| --- | --- |
| `Ctrl+O` | Open Archive… |
| `Ctrl+N` | Create Archive… |
| `Ctrl+F` | Search / Filter Entries |
| `Ctrl+R` | Reload Active Archive |
| `Ctrl+K` | Command Palette |
| `Ctrl+,` | Preferences |
| `Ctrl+Shift+T` | Cycle Theme Mode (System / Light / Dark) |
| `Ctrl+Shift+P` | Toggle Always on Top |
| `Ctrl+=` / `Ctrl+-` / `Ctrl+0` | Zoom In / Out / Reset |
| `F11` | Toggle Fullscreen |

## Building & Testing

```powershell
Set-Location C:\workspace\cael-apps\caelzip
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release
```

On Windows, run Cargo commands from a Visual Studio 2022 Developer shell (`vcvars64.bat`) so `rc.exe` embeds the application icon and version metadata.

## Localization

CaelZip ships offline with a 66-locale built-in catalog (`locales/*.json`). Non-English built-in catalogs were initially AI-translated and passed automated structural validation; native-speaker corrections are welcome via issues, pull requests, or local drop-in overrides. See [`locales/README.md`](locales/README.md) for details.

## Privacy Policy

This application operates strictly offline with zero telemetry, zero analytics, and zero background network calls. External update checks and repository links only run when explicitly triggered by the user.

## Code Signing Policy

Release binaries are built transparently in GitHub Actions with SLSA build-provenance attestations and SHA-256 checksums.

## License

MIT — see [`LICENSE`](LICENSE) and [`THIRD_PARTY_LICENSES.md`](THIRD_PARTY_LICENSES.md).
