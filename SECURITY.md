# Security Policy

## Supported Versions

| Version | Supported |
| --- | --- |
| Latest release | Yes |

## Reporting a Vulnerability

Please **do not** open a public GitHub issue for security vulnerabilities.

Instead, report vulnerabilities privately through GitHub Security Advisories:
https://github.com/cael-apps/caelzip/security/advisories/new

Include a clear description of the issue, reproduction steps (or a minimal sample input), and the affected version.

## Security Architecture Summary

CaelZip inherits the shared `cael-kit` security, privacy, and desktop runtime baseline:
- **Offline-first & zero telemetry:** No analytics, crash reporters, or background/startup network requests; update checks are strictly opt-in and user-triggered via `cael_core::updater`.
- **Pre-open path validation:** UNC network shares, raw device paths, NTFS Alternate Data Stream colons, Windows reserved device names, and disallowed symlinks/reparse points are rejected before filesystem canonicalization or open calls.
- **Strict per-render CSP & escaping:** Fresh 128-bit cryptographic nonces (`default-src 'none'`; no `'unsafe-inline'` or `'unsafe-eval'` in `script-src`), BiDi control stripping, and safe script-tag JSON escaping.
- **Owner-only single-instance IPC:** Windows named pipes enforce `PIPE_REJECT_REMOTE_CLIENTS` and owner SID; Linux Unix domain sockets live in `$XDG_RUNTIME_DIR` with `0600` permissions.
- **Verified releases:** Official release binaries are built in GitHub Actions with host-path stripping (`--remap-path-prefix`), SHA-256 checksums, and SLSA build-provenance attestations.
