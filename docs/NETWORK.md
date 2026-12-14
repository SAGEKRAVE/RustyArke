# Network Connections

RustyArke sends **no telemetry, no analytics, and no crash reports** over the network.

## Master Switch
- **Settings > About > Updates > "Never connect to the internet"** (`never_connect_internet` in `settings.json`, default `false`): when enabled, RustyArke blocks all outbound network requests, including update checks, update downloads, and remote connections.

## Documented Outbound Connections

| Purpose | Endpoint / Protocol | When It Runs | Data Sent | How to Disable |
|---|---|---|---|---|
| **Update check** | Single HTTPS endpoint on GitHub Releases (`api.github.com` / `github.com`, or user-configured `update_route`) | At most once per 24 hours (`CHECK_EVERY_SECS = 86400`) when automatic check is enabled, or when the user clicks **Check for updates** | Standard HTTPS GET for release metadata; **no machine, user, or usage identifiers** | Turn off **Update automatically** in Settings > About, or enable **Never connect to the internet** |
| **Update download** | GitHub Releases asset URL (`github.com`) | **Only** after the user confirms downloading/installing an update (or explicitly opts in to automatic updates), verified via `minisign-verify` signature & SHA-256 | Standard HTTPS GET | Do not confirm/install, or enable **Never connect to the internet** |
| **SFTP / WebDAV** | User-specified `sftp://`, `dav://`, `davs://` servers | **Only** when the user explicitly opens or mounts a remote location | Protocol traffic to the user's server; credentials stored only in Windows Credential Manager if "Remember" is checked | Do not open remote locations, or enable **Never connect to the internet** |
| **Ferry (optional, future)** | Local-network mDNS + QUIC/TLS 1.3 (`ferry` feature flag) | Compiled out of default builds; off by default | Local-network device discovery & user-selected files | Keep Ferry disabled / compiled out |
