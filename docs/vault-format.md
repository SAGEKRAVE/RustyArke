# RustyArke Vault Format & Recovery Guide (v1)

This document describes the on-disk format, cryptographic primitives, recovery behavior, and security boundaries of RustyArke Vault v1 (`crates/core/src/vault.rs`).

## Directory Layout

A RustyArke Vault is a portable, self-contained directory. Renaming or moving the vault directory does not break the format.

```text
<VaultRoot>/
├── vault.rkv       # Public versioned header + Argon2id salt + wrapped 256-bit vault key
├── manifest.rkm    # Authenticated encrypted JSON manifest (names, tree, sizes, timestamps)
└── objects/
    └── <id>.rko    # Chunked authenticated encrypted file payloads (opaque 32-hex-char IDs)
```

While locked, `<VaultRoot>` reveals **no** plaintext file names, folder names, directory hierarchy, or file contents.

## Cryptographic Construction

1. **Key Derivation (Header)**:
   - Algorithm: `Argon2id` (`v=0x13` / 19)
   - Fixed v1 parameters: `64 MiB` memory (`65536 KiB`), `3` iterations, `1` lane, `32`-byte output
   - Random `16`-byte salt per vault
2. **Key Wrapping (`vault.rkv`)**:
   - A fresh random `32`-byte vault key is generated via OS CSPRNG (`getrandom`).
   - Wrapped with `AES-256-GCM` using the Argon2id-derived key and a random `12`-byte nonce.
   - Associated Data (AAD): `b"RustyArke vault key v1"` concatenated with `version` (`u32` little-endian `1`).
   - Total `vault.rkv` size: `84` bytes (`RUSTYVLT` + `version: u32` + `mem_kib: u32` + `iters: u32` + `lanes: u32` + `salt[16]` + `nonce[12]` + `wrapped_key[32]` + `tag[16]`).
3. **Encrypted Manifest (`manifest.rkm`)**:
   - UTF-8 JSON `VaultManifest` (`version: 1`, `entries: Vec<VaultEntry>`).
   - Encrypted with `AES-256-GCM` under the vault key with a random `12`-byte nonce and AAD `b"RustyArke vault manifest v1"`.
   - Stored as `[nonce (12B)][ciphertext + tag]`.
   - Written atomically via `manifest.rkm.tmp` + `sync_all()` + rename.
4. **Chunked File Objects (`objects/<id>.rko`)**:
   - `8`-byte stream magic: `b"RKVSTRM1"`
   - Followed by sequential chunks of up to `65536` plaintext bytes:
     - `is_final: u8` (`0` for non-final chunks, `1` for final chunk)
     - `nonce: [u8; 12]` (fresh random nonce per chunk)
     - `ct_len: u32` (little-endian, `16 <= ct_len <= 65552`)
     - `ciphertext_and_tag: [u8; ct_len]`
   - Per-chunk `AES-256-GCM` AAD: `b"RustyArke vault file v1|" || id_bytes || b"|" || chunk_idx (u64 LE) || is_final (u8)`.
   - Binding `id`, `chunk_idx`, and `is_final` in AAD prevents chunk reordering, truncation, and cross-file chunk transplantation.

## Safe Operation & Crash Recovery

- **Vault creation**: Rejects existing paths and symlinks/reparse points. Writes `vault.rkv.tmp` + `sync_all()`, renames to `vault.rkv`, creates `objects/`, and writes the initial encrypted `manifest.rkm`.
- **Move to Vault**: Encrypts to `objects/<id>.rko.tmp`, calls `sync_all()`, reads back and authenticates every chunk, renames to `<id>.rko`, and atomically commits `manifest.rkm` **before** deleting the source file. If interrupted or cancelled, the original source file remains intact. Symlinks, junctions/reparse points, and special files are rejected.
- **Move out of Vault**: Decrypts to a temporary file, authenticates every chunk and verifies no trailing bytes, calls `sync_all()`, checks the destination does not already exist (never silent overwrite), atomically renames into place, and only then removes the entry from `manifest.rkm` and `objects/`.
- **Relocate (Move/Copy Vault)**: Copies `vault.rkv`, `manifest.rkm`, and `objects/*.rko` into a staging directory, verifies header and byte sizes, atomically renames to the destination, and removes the old directory only after verification succeeds.

## Limitations & Backup Guidance

- **Password loss = permanent data loss**: RustyArke does not escrow passwords or keys and has no cloud/network recovery backdoor. Keep a secure offline record of your vault password.
- **Uninstalling or hiding Vault UI**: Uninstalling RustyArke or enabling **Hide Vault controls** in Settings never deletes or decrypts vault directories on disk. Any compliant RustyArke v1 reader with the password can unlock and decrypt `<VaultRoot>`.
- **Plaintext outside the vault**: Opening or exporting files to external applications may leave plaintext copies in application temp folders, OS caches, backups, crash dumps, or SSD wear-leveling blocks. RustyArke cannot reliably erase external copies.
- **Backups**: Back up the entire `<VaultRoot>` directory (`vault.rkv`, `manifest.rkm`, and `objects/`) together while the vault is **locked** so backups capture a consistent, encrypted snapshot.
