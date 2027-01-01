# Vault design (Phase 1)

This note records the security and storage decisions to carry into implementation. It does not
claim that RustyArke has vault protection yet.

## User-facing promise

A locked vault must contain ciphertext only. File contents, names, and directory structure must
not be readable by Explorer, another file manager, search indexing, or command-line tools. A
password prompt over ordinary files or a hidden folder does not satisfy this promise. Uninstalling
RustyArke must leave the encrypted data intact and recoverable with the documented vault format.

While unlocked, RustyArke can browse the decrypted namespace. Opening a file in an external app
may create plaintext outside the vault; the UI must explain this and prefer an in-app preview.
No design can reliably erase copies made by another program, cloud sync client, backup, or SSD.

## Recommended storage model

Use a directory-based, portable vault rather than a mounted drive or one giant archive:

- A versioned public header holds only format identifiers, KDF parameters, random salt, and a
  wrapped random vault key. It contains no user-chosen vault name or content names.
- Derive a key-encryption key from the password using Argon2id with a fresh random salt and
  calibrated, bounded parameters. Use it only to wrap the random vault key. Never store the
  password or a fast password hash.
- Encrypt the manifest (names, tree, sizes, timestamps, and per-entry identifiers) with
  authenticated encryption. The on-disk object names are opaque random identifiers.
- Encrypt each file as an independently authenticated, chunked stream with a vetted streaming
  construction. Bind format version, entry ID, chunk index, and final-chunk marker as associated
  data so chunks cannot be reordered, truncated, or transplanted undetected.
- Use a vetted crypto crate/API for both streaming encryption and key wrapping. Do not implement
  a stream protocol by composing a block cipher or AEAD manually. Phase 2 must select and pin
  the exact audited Rust crates, versions, formats, and test vectors before writing vault bytes.
- Zeroize password and derived-key buffers where supported; keep the unlocked key only for the
  unlock session and clear it on lock, app shutdown, or lock timeout as far as the platform allows.

This layout supports large files without loading them wholly into memory, avoids a single archive
rewrite for each change, and permits verified, resumable per-file move/copy operations. The vault
directory itself must be treated as opaque; renaming its storage directory must not break the
format.

## Safe operation rules

1. Create a vault in a new, empty directory and write a temporary header/manifest before an atomic
   commit. Never overwrite an existing directory or vault header.
2. For “Move to Vault”, encrypt into a new object, flush it, authenticate it by reading it back,
   atomically update the encrypted manifest, and only then remove the source. If any step fails,
   keep the source and report any recoverable orphan ciphertext for cleanup.
3. For “Move out”, decrypt to a new temporary destination, authenticate the entire stream, flush,
   then atomically publish it. Never overwrite silently.
4. Reject symlinks, junctions, reparse points, special files, path traversal, and duplicate-name
   collisions unless a later reviewed design explicitly adds safe support.
5. Locking stops new vault operations, waits for active writes to reach a safe boundary, drops
   keys, and clears RustyArke-owned plaintext temporaries. It cannot promise to erase external-app
   copies, OS caches, crash dumps, or SSD remnants.
6. Keep vaults out of recent-file lists, thumbnails, and content indexing while locked. Do not
   put passwords, keys, or decrypted names in logs, telemetry, or backups.
7. Password loss means data loss unless the user separately saves a recovery key. Recovery must
   be explicit and tested; no secret escrow or network recovery by default.

## Phase 2 decisions to verify before implementation

- Select an actively maintained Rust implementation for Argon2id, authenticated key wrapping,
  streaming AEAD, random bytes, and zeroization. Current Cargo.lock entries alone do not count as
  a reviewed direct dependency or approved API.
- Choose a portable format version and publish a small independent format/recovery document.
- Define crash recovery for temporary objects and manifest commits, and compatibility policy for
  future format migrations.
- Decide whether initial release supports only local filesystems. Network/cloud locations add
  consistency and partial-write failure modes and should not be silently assumed safe.

## References

- OWASP recommends Argon2id for password-derived protection and documents parameter considerations:
  <https://cheatsheetseries.owasp.org/cheatsheets/Password_Storage_Cheat_Sheet.html>
- RFC 9106 defines Argon2 and its recommended profiles: <https://www.rfc-editor.org/rfc/rfc9106>
- Libsodium documents authenticated streaming encryption and final-stream handling:
  <https://doc.libsodium.org/secret-key_cryptography/secretstream>
- Cryptomator documents why vault designs encrypt both contents and names/tree metadata:
  <https://docs.cryptomator.org/security/vault/>
