# Manual Test Checklist (`docs/MANUAL_TESTS.md`)

Run these tests in a **Windows Sandbox**, **VM**, or **throwaway Windows user account** (never on your primary profile when testing registry/service/uninstall behavior).

## 1. First Run & Side-by-Side Isolation
- [ ] Launch `rustyarke.exe` with an existing `Arke` install on the same machine.
- [ ] Verify RustyArke creates `%APPDATA%\RustyArke` and `%LOCALAPPDATA%\RustyArke` without modifying `%APPDATA%\Arke` or `%LOCALAPPDATA%\Arke`.
- [ ] Verify opt-in import of Arke settings only runs when explicitly triggered and never overwrites existing RustyArke settings.

## 2. Default Folder Handler & Win+E
- [ ] Enable **Settings > General > Open folders in RustyArke** and **Win+E**.
- [ ] Press `Win+E` and double-click a folder on Desktop; verify RustyArke opens.
- [ ] Verify Control Panel / `::{CLSID}` shell namespaces still hand back to `explorer.exe`.
- [ ] Turn the setting **OFF** (or run `rustyarke --restore-explorer`) and verify Explorer is restored cleanly.

## 3. Uninstall & Reinstall
- [ ] Run `rustyarke --uninstall --dry-run` and inspect the listed cleanup steps.
- [ ] Run `rustyarke --uninstall --keep-settings` and verify `%APPDATA%\RustyArke` is preserved while registry keys, shortcuts, and `RustyArkeIndex` service are removed.
- [ ] Reinstall and run `rustyarke --uninstall` (without `--keep-settings`) and verify complete removal.

## 4. Security & Privacy Checks
- [ ] Enable **Settings > About > Updates > Never connect to the internet**; click **Check for updates** and verify no outbound connection is made and the UI reports offline mode.
- [ ] Verify update checks do not install silently without user confirmation.
- [ ] Extract a `.zip` / `.rar` / `.iso` carrying `Zone.Identifier` (downloaded from Internet) and verify extracted files retain `Zone.Identifier`.
- [ ] Test SmartScreen behavior on an unsigned build.

## 5. Storage, Cloud & Devices
- [ ] Open an offline/unreachable SMB network share; verify the UI does not freeze and shows a clear error.
- [ ] List and preview OneDrive online-only placeholder files; verify listing/previewing does **not** trigger a cloud download.
- [ ] Use **Safe eject** on a USB flash drive while a tab is open to it; verify the tab navigates away and eject succeeds.

## 6. Platform Coverage
- [ ] Windows 11 x64 (tested in this environment)
- [ ] Windows 10 x64 (to be tested in VM/Sandbox)
- [ ] Windows 11 ARM64 (`aarch64-pc-windows-msvc` — cross-compile / hardware test)
