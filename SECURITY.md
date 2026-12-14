# Security Policy

Please do not report security vulnerabilities in public GitHub issues.

## Reporting a Vulnerability
Report vulnerabilities privately via GitHub Security Advisories on the RustyArke repository (or to the maintainers directly). Include:
- RustyArke version and commit hash (**Settings > About**)
- Windows version and architecture (`x64` / `arm64`)
- Reproduction steps or proof of concept

## Security & Privacy Commitments
- **No telemetry, no analytics, no remote crash reporting.** Crash logs are local files only (`%LOCALAPPDATA%\RustyArke\rustyarke.log`).
- **Network access**: Only outbound default check is a single HTTPS release check at most once per 24 hours (`CHECK_EVERY_SECS = 86400`), sending no identifiers. **Updates are never installed silently**—the user must confirm, and downloads are verified with `minisign-verify` + SHA-256. A **Never connect to the internet** master switch in Settings blocks all outbound connections. See [docs/NETWORK.md](docs/NETWORK.md).
- **Minimal elevation**: Only the optional index service (`RustyArkeIndex`) runs elevated; it reads only NTFS MFT / USN metadata (never file contents) over a user-ACL-restricted named pipe (`\\.\pipe\rustyarke-indexd`).
- **Registry isolation**: Only documented HKCU keys (backed up before change and restored on toggle-off / `--restore-explorer` / `--uninstall`), using RustyArke's own unique COM CLSID (`{C4E91A72-8B3D-4F16-9A2E-7D5F0B3C8149}`).
- **Archive safety**: Path traversal (`..`, absolute paths, drive prefixes, `:` ADS), zip-bomb expansion ratios (`100x` / `16 GiB`), and symlink escapes are blocked; `Zone.Identifier` (Mark-of-the-Web) is preserved on extracted files.
- **Credentials**: SFTP/WebDAV credentials are stored only in Windows Credential Manager when "Remember" is explicitly checked.
