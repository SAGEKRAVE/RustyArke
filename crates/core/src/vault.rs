//! Password-protected vault header creation, encrypted manifest, and chunked authenticated file storage.

#![expect(
    clippy::map_err_ignore,
    reason = "cryptographic errors are intentionally opaque to avoid leaking oracle details"
)]

use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use aes_gcm::aead::{Aead, Payload};
use aes_gcm::{Aes256Gcm, KeyInit, Nonce};
use argon2::{Algorithm, Argon2, Params, Version};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use zeroize::Zeroize;
pub use zeroize::Zeroizing;

const MAGIC: &[u8; 8] = b"RUSTYVLT";
const VERSION: u32 = 1;
const KDF_MEMORY_KIB: u32 = 64 * 1024;
const KDF_ITERATIONS: u32 = 3;
const KDF_LANES: u32 = 1;
const SALT_LEN: usize = 16;
const NONCE_LEN: usize = 12;
const KEY_LEN: usize = 32;
const HEADER_LEN: usize = 8 + 4 + 12 + SALT_LEN + NONCE_LEN + KEY_LEN + 16;
const HEADER_NAME: &str = "vault.rkv";
const MANIFEST_NAME: &str = "manifest.rkm";
const OBJECTS_DIR: &str = "objects";
const OBJECT_EXT: &str = "rko";
const AAD_PREFIX: &[u8] = b"RustyArke vault key v1";
const MANIFEST_AAD: &[u8] = b"RustyArke vault manifest v1";
const STREAM_MAGIC: &[u8; 8] = b"RKVSTRM1";
const CHUNK_SIZE: usize = 64 * 1024;
#[cfg(windows)]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;

/// Errors returned by vault header creation and unlock.
#[derive(Debug, Error)]
pub enum VaultError {
    /// The requested location already exists.
    #[error("vault already exists or the destination is not a new directory")]
    Exists,
    /// The header is malformed or its format is unsupported.
    #[error("vault header is invalid or uses an unsupported format")]
    InvalidFormat,
    /// Password authentication failed, or authenticated data was changed.
    #[error("password is incorrect or the vault header was damaged")]
    Authentication,
    /// Creation requires a password with at least twelve bytes.
    #[error("password must contain at least 12 characters")]
    WeakPassword,
    /// The operating system random source failed.
    #[error("random number generator failed")]
    Random,
    /// The filesystem operation failed.
    #[error("vault I/O failed: {0}")]
    Io(#[from] std::io::Error),
    /// Argon2id setup or execution failed.
    #[error("key derivation failed")]
    Kdf,
    /// An entry name is empty, reserved, or contains path separators.
    #[error("invalid entry name")]
    InvalidName,
    /// An item with the same name already exists in the target folder.
    #[error("an item with that name already exists")]
    NameConflict,
    /// The entry or parent folder was not found in the manifest.
    #[error("vault entry not found")]
    NotFound,
    /// Symlinks, junctions, reparse points, or special files are not allowed.
    #[error("symlinks, junctions, and special files are not supported")]
    UnsupportedFileType,
    /// The operation was cancelled.
    #[error("operation cancelled")]
    Cancelled,
}

/// Kind of entry stored in an encrypted vault manifest.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VaultEntryKind {
    /// Regular encrypted file backed by an object in `objects/`.
    File,
    /// Virtual folder inside the encrypted manifest.
    Folder,
}

/// Metadata for a single file or folder inside the encrypted manifest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultEntry {
    /// Opaque 32-hex-char identifier.
    pub id: String,
    /// Parent folder ID, or `None` for vault root.
    pub parent_id: Option<String>,
    /// Plaintext display name (stored only inside the encrypted manifest).
    pub name: String,
    /// File or folder.
    pub kind: VaultEntryKind,
    /// Plaintext byte size (0 for folders).
    pub size: u64,
    /// Last modified time as seconds since Unix epoch.
    pub modified_unix_secs: i64,
    /// Creation time as seconds since Unix epoch.
    pub created_unix_secs: i64,
}

/// Encrypted directory tree and file index for a vault.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultManifest {
    /// Manifest schema version.
    pub version: u32,
    /// All entries in the vault.
    pub entries: Vec<VaultEntry>,
}

impl Default for VaultManifest {
    fn default() -> Self {
        Self {
            version: VERSION,
            entries: Vec::new(),
        }
    }
}

fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
    }
    false
}

/// An unlocked vault's random data key. Dropping it clears its memory on a best-effort basis.
pub struct UnlockedVault {
    root: PathBuf,
    key: Zeroizing<[u8; KEY_LEN]>,
}

/// Whether `path` contains a regular RustyArke vault header. The header is not followed through
/// symlinks, and this does not attempt password authentication.
pub fn is_vault(path: &Path) -> bool {
    if !fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir() && !is_symlink_or_reparse(&meta))
    {
        return false;
    }
    let header = path.join(HEADER_NAME);
    fs::symlink_metadata(&header).is_ok_and(|meta| {
        !is_symlink_or_reparse(&meta) && meta.is_file() && meta.len() as usize == HEADER_LEN
    }) && fs::read(header).is_ok_and(|bytes| bytes.get(..8) == Some(MAGIC.as_slice()))
}

impl UnlockedVault {
    /// The storage directory associated with this unlock capability.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Re-wraps the vault's existing data key with a new password after verifying the current one.
    /// Both password buffers are zeroized before returning.
    pub fn change_password(
        &self,
        current_password: &mut Zeroizing<Vec<u8>>,
        new_password: &mut Zeroizing<Vec<u8>>,
    ) -> Result<(), VaultError> {
        let res = self.change_password_inner(current_password, new_password);
        current_password.zeroize();
        new_password.zeroize();
        res
    }

    fn change_password_inner(
        &self,
        current_password: &[u8],
        new_password: &[u8],
    ) -> Result<(), VaultError> {
        if new_password.len() < 12 {
            return Err(VaultError::WeakPassword);
        }
        let verified = unlock_inner(&self.root, current_password)?;
        let mut diff = 0u8;
        for (a, b) in verified.key.iter().zip(self.key.iter()) {
            diff |= a ^ b;
        }
        if diff != 0 {
            return Err(VaultError::Authentication);
        }
        write_header_atomic(&self.root, &self.key, new_password)
    }

    /// Loads and authenticates the encrypted manifest.
    pub fn load_manifest(&self) -> Result<VaultManifest, VaultError> {
        let manifest_path = self.root.join(MANIFEST_NAME);
        let meta = match fs::symlink_metadata(&manifest_path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(VaultManifest::default());
            }
            Err(e) => return Err(VaultError::Io(e)),
        };
        if is_symlink_or_reparse(&meta) || !meta.is_file() {
            return Err(VaultError::InvalidFormat);
        }
        let bytes = fs::read(&manifest_path)?;
        if bytes.len() < NONCE_LEN + 16 {
            return Err(VaultError::InvalidFormat);
        }
        let nonce_bytes: [u8; NONCE_LEN] = bytes[..NONCE_LEN]
            .try_into()
            .map_err(|_| VaultError::InvalidFormat)?;
        let cipher = Aes256Gcm::new_from_slice(&self.key[..]).map_err(|_| VaultError::Kdf)?;
        let plaintext = Zeroizing::new(
            cipher
                .decrypt(
                    &Nonce::from(nonce_bytes),
                    Payload {
                        msg: &bytes[NONCE_LEN..],
                        aad: MANIFEST_AAD,
                    },
                )
                .map_err(|_| VaultError::Authentication)?,
        );
        let manifest: VaultManifest =
            serde_json::from_slice(&plaintext).map_err(|_| VaultError::InvalidFormat)?;
        if manifest.version != VERSION {
            return Err(VaultError::InvalidFormat);
        }
        Ok(manifest)
    }

    /// Atomically encrypts, flushes, and publishes the vault manifest.
    pub fn save_manifest(&self, manifest: &VaultManifest) -> Result<(), VaultError> {
        let json =
            Zeroizing::new(serde_json::to_vec(manifest).map_err(|_| VaultError::InvalidFormat)?);
        let mut nonce = [0u8; NONCE_LEN];
        getrandom::fill(&mut nonce).map_err(|_| VaultError::Random)?;
        let cipher = Aes256Gcm::new_from_slice(&self.key[..]).map_err(|_| VaultError::Kdf)?;
        let ciphertext = cipher
            .encrypt(
                &Nonce::from(nonce),
                Payload {
                    msg: &json[..],
                    aad: MANIFEST_AAD,
                },
            )
            .map_err(|_| VaultError::Authentication)?;

        let tmp = self.root.join("manifest.rkm.tmp");
        let final_path = self.root.join(MANIFEST_NAME);
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&tmp)?;
        file.write_all(&nonce)?;
        file.write_all(&ciphertext)?;
        file.sync_all()?;
        drop(file);
        fs::rename(tmp, final_path)?;
        Ok(())
    }

    /// Lists direct children of `parent_id` (`None` = vault root), folders first, sorted by name.
    pub fn list_dir(&self, parent_id: Option<&str>) -> Result<Vec<VaultEntry>, VaultError> {
        let manifest = self.load_manifest()?;
        let mut children: Vec<VaultEntry> = manifest
            .entries
            .into_iter()
            .filter(|e| e.parent_id.as_deref() == parent_id)
            .collect();
        children.sort_by(|a, b| match (a.kind, b.kind) {
            (VaultEntryKind::Folder, VaultEntryKind::File) => std::cmp::Ordering::Less,
            (VaultEntryKind::File, VaultEntryKind::Folder) => std::cmp::Ordering::Greater,
            _ => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
        });
        Ok(children)
    }

    /// Creates a new virtual folder inside the encrypted manifest.
    pub fn create_folder(
        &self,
        parent_id: Option<&str>,
        name: &str,
    ) -> Result<VaultEntry, VaultError> {
        let clean = validate_entry_name(name)?;
        let mut manifest = self.load_manifest()?;
        ensure_parent_exists(&manifest, parent_id)?;
        ensure_unique_name(&manifest, parent_id, &clean, None)?;

        let now = now_unix_secs();
        let entry = VaultEntry {
            id: random_hex_id()?,
            parent_id: parent_id.map(str::to_owned),
            name: clean,
            kind: VaultEntryKind::Folder,
            size: 0,
            modified_unix_secs: now,
            created_unix_secs: now,
        };
        manifest.entries.push(entry.clone());
        self.save_manifest(&manifest)?;
        Ok(entry)
    }

    /// Renames a file or folder in the encrypted manifest.
    pub fn rename_entry(&self, entry_id: &str, new_name: &str) -> Result<(), VaultError> {
        let clean = validate_entry_name(new_name)?;
        let mut manifest = self.load_manifest()?;
        let parent_id = manifest
            .entries
            .iter()
            .find(|e| e.id == entry_id)
            .ok_or(VaultError::NotFound)?
            .parent_id
            .clone();
        ensure_unique_name(&manifest, parent_id.as_deref(), &clean, Some(entry_id))?;
        let entry = manifest
            .entries
            .iter_mut()
            .find(|e| e.id == entry_id)
            .ok_or(VaultError::NotFound)?;
        entry.name = clean;
        entry.modified_unix_secs = now_unix_secs();
        self.save_manifest(&manifest)?;
        Ok(())
    }

    /// Deletes an entry (and all descendants if it is a folder) from the manifest and removes its
    /// encrypted object files from disk.
    pub fn delete_entry(&self, entry_id: &str) -> Result<(), VaultError> {
        let mut manifest = self.load_manifest()?;
        if !manifest.entries.iter().any(|e| e.id == entry_id) {
            return Err(VaultError::NotFound);
        }
        let mut to_remove = vec![entry_id.to_owned()];
        let mut idx = 0;
        while idx < to_remove.len() {
            let cur = to_remove[idx].clone();
            for e in &manifest.entries {
                if e.parent_id.as_deref() == Some(cur.as_str())
                    && !to_remove.iter().any(|id| id == &e.id)
                {
                    to_remove.push(e.id.clone());
                }
            }
            idx += 1;
        }
        let removed_files: Vec<String> = manifest
            .entries
            .iter()
            .filter(|e| e.kind == VaultEntryKind::File && to_remove.iter().any(|id| id == &e.id))
            .map(|e| e.id.clone())
            .collect();
        manifest
            .entries
            .retain(|e| !to_remove.iter().any(|id| id == &e.id));
        self.save_manifest(&manifest)?;

        let objects_dir = self.root.join(OBJECTS_DIR);
        for id in removed_files {
            let obj_path = objects_dir.join(format!("{id}.{OBJECT_EXT}"));
            let _ = fs::remove_file(obj_path);
        }
        Ok(())
    }

    /// Encrypts a plaintext file on disk into an authenticated chunked object, verifies it by
    /// reading back and authenticating every chunk, and atomically records it in the manifest.
    /// Does NOT delete `src_path`; callers performing "Move to Vault" remove `src_path` only after
    /// this returns `Ok`.
    pub fn encrypt_file_from_path(
        &self,
        parent_id: Option<&str>,
        src_path: &Path,
        name: &str,
        cancel: &AtomicBool,
    ) -> Result<VaultEntry, VaultError> {
        let clean = validate_entry_name(name)?;
        let meta = fs::symlink_metadata(src_path)?;
        if is_symlink_or_reparse(&meta) || !meta.is_file() {
            return Err(VaultError::UnsupportedFileType);
        }

        let mut manifest = self.load_manifest()?;
        ensure_parent_exists(&manifest, parent_id)?;
        ensure_unique_name(&manifest, parent_id, &clean, None)?;

        let objects_dir = self.root.join(OBJECTS_DIR);
        fs::create_dir_all(&objects_dir)?;
        let id = random_hex_id()?;
        let tmp_obj = objects_dir.join(format!("{id}.{OBJECT_EXT}.tmp"));
        let final_obj = objects_dir.join(format!("{id}.{OBJECT_EXT}"));

        let write_res = self.write_encrypted_object(src_path, &tmp_obj, &id, cancel);
        if let Err(err) = write_res {
            let _ = fs::remove_file(&tmp_obj);
            return Err(err);
        }

        if let Err(err) = self.verify_encrypted_object(&tmp_obj, &id, cancel) {
            let _ = fs::remove_file(&tmp_obj);
            return Err(err);
        }

        fs::rename(&tmp_obj, &final_obj)?;
        let modified = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or_else(now_unix_secs, |d| d.as_secs().cast_signed());
        let created = meta
            .created()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(modified, |d| d.as_secs().cast_signed());
        let entry = VaultEntry {
            id,
            parent_id: parent_id.map(str::to_owned),
            name: clean,
            kind: VaultEntryKind::File,
            size: meta.len(),
            modified_unix_secs: modified,
            created_unix_secs: created,
        };
        manifest.entries.push(entry.clone());
        if let Err(err) = self.save_manifest(&manifest) {
            let _ = fs::remove_file(&final_obj);
            return Err(err);
        }
        Ok(entry)
    }

    /// Decrypts an encrypted vault file to `dest_path` via a temporary file, authenticating every
    /// chunk and flushing before atomically publishing. Never silently overwrites an existing file.
    /// Decrypts and authenticates a single file entry directly into memory (`Zeroizing<Vec<u8>>`).
    /// Rejects entries larger than `max_bytes`, symlinks, and non-file entries so previewing
    /// never writes plaintext to disk.
    pub fn decrypt_entry_bytes(
        &self,
        entry_id: &str,
        max_bytes: u64,
    ) -> Result<(VaultEntry, Zeroizing<Vec<u8>>), VaultError> {
        let manifest = self.load_manifest()?;
        let entry = manifest
            .entries
            .into_iter()
            .find(|e| e.id == entry_id && e.kind == VaultEntryKind::File)
            .ok_or(VaultError::NotFound)?;
        if entry.size > max_bytes {
            return Err(VaultError::InvalidFormat);
        }
        let obj_path = self
            .root
            .join(OBJECTS_DIR)
            .join(format!("{}.{OBJECT_EXT}", entry.id));
        let obj_meta = fs::symlink_metadata(&obj_path)?;
        if is_symlink_or_reparse(&obj_meta) || !obj_meta.is_file() {
            return Err(VaultError::InvalidFormat);
        }
        let mut file = fs::File::open(&obj_path)?;
        let cap = usize::try_from(entry.size).unwrap_or(0).min(usize::try_from(max_bytes).unwrap_or(usize::MAX));
        let mut out = Zeroizing::new(Vec::with_capacity(cap));
        let cancel = AtomicBool::new(false);
        self.stream_read_and_auth(&mut file, Some(&mut *out), &entry.id, &cancel)?;
        if out.len() as u64 > max_bytes {
            return Err(VaultError::InvalidFormat);
        }
        Ok((entry, out))
    }

    /// Decrypts and authenticates a single file entry to `dest_path`, refusing to overwrite existing files.
    pub fn decrypt_file_to_path(
        &self,
        entry_id: &str,
        dest_path: &Path,
        cancel: &AtomicBool,
    ) -> Result<(), VaultError> {
        if fs::symlink_metadata(dest_path).is_ok() {
            return Err(VaultError::Exists);
        }
        let manifest = self.load_manifest()?;
        let entry = manifest
            .entries
            .iter()
            .find(|e| e.id == entry_id && e.kind == VaultEntryKind::File)
            .ok_or(VaultError::NotFound)?;

        let obj_path = self
            .root
            .join(OBJECTS_DIR)
            .join(format!("{}.{OBJECT_EXT}", entry.id));
        let obj_meta = fs::symlink_metadata(&obj_path)?;
        if is_symlink_or_reparse(&obj_meta) || !obj_meta.is_file() {
            return Err(VaultError::InvalidFormat);
        }

        let tmp_name = format!(
            ".rustyarke-decrypt-{}.tmp",
            random_hex_id().unwrap_or_else(|_| "tmp".to_owned())
        );
        let tmp_dest = dest_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(tmp_name);

        let res = self.stream_decrypt_object(&obj_path, &tmp_dest, &entry.id, cancel);
        if let Err(err) = res {
            let _ = fs::remove_file(&tmp_dest);
            return Err(err);
        }
        if fs::symlink_metadata(dest_path).is_ok() {
            let _ = fs::remove_file(&tmp_dest);
            return Err(VaultError::Exists);
        }
        fs::rename(&tmp_dest, dest_path)?;
        Ok(())
    }

    fn write_encrypted_object(
        &self,
        src_path: &Path,
        tmp_obj: &Path,
        id: &str,
        cancel: &AtomicBool,
    ) -> Result<(), VaultError> {
        let mut src = fs::File::open(src_path)?;
        let mut out = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(tmp_obj)?;
        out.write_all(STREAM_MAGIC)?;

        let cipher = Aes256Gcm::new_from_slice(&self.key[..]).map_err(|_| VaultError::Kdf)?;
        let mut buf = Zeroizing::new(vec![0u8; CHUNK_SIZE]);
        let mut chunk_idx: u64 = 0;

        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(VaultError::Cancelled);
            }
            let n = read_full_or_eof(&mut src, &mut buf)?;
            let is_final = n < CHUNK_SIZE;
            let mut nonce = [0u8; NONCE_LEN];
            getrandom::fill(&mut nonce).map_err(|_| VaultError::Random)?;
            let aad = chunk_aad(id, chunk_idx, is_final);
            let ct = cipher
                .encrypt(
                    &Nonce::from(nonce),
                    Payload {
                        msg: &buf[..n],
                        aad: &aad,
                    },
                )
                .map_err(|_| VaultError::Authentication)?;

            let ct_len: u32 = ct.len().try_into().map_err(|_| VaultError::InvalidFormat)?;
            out.write_all(&[u8::from(is_final)])?;
            out.write_all(&nonce)?;
            out.write_all(&ct_len.to_le_bytes())?;
            out.write_all(&ct)?;

            chunk_idx += 1;
            if is_final {
                break;
            }
        }
        out.sync_all()?;
        Ok(())
    }

    fn verify_encrypted_object(
        &self,
        obj_path: &Path,
        id: &str,
        cancel: &AtomicBool,
    ) -> Result<(), VaultError> {
        let mut file = fs::File::open(obj_path)?;
        self.stream_read_and_auth(&mut file, None, id, cancel)
    }

    fn stream_decrypt_object(
        &self,
        obj_path: &Path,
        dest_tmp: &Path,
        id: &str,
        cancel: &AtomicBool,
    ) -> Result<(), VaultError> {
        let mut file = fs::File::open(obj_path)?;
        let mut out = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(dest_tmp)?;
        self.stream_read_and_auth(&mut file, Some(&mut out), id, cancel)?;
        out.sync_all()?;
        Ok(())
    }

    fn stream_read_and_auth(
        &self,
        file: &mut fs::File,
        mut out: Option<&mut dyn Write>,
        id: &str,
        cancel: &AtomicBool,
    ) -> Result<(), VaultError> {
        let mut magic = [0u8; 8];
        file.read_exact(&mut magic)
            .map_err(|_| VaultError::InvalidFormat)?;
        if &magic != STREAM_MAGIC {
            return Err(VaultError::InvalidFormat);
        }
        let cipher = Aes256Gcm::new_from_slice(&self.key[..]).map_err(|_| VaultError::Kdf)?;
        let mut chunk_idx: u64 = 0;

        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(VaultError::Cancelled);
            }
            let mut flag = [0u8; 1];
            file.read_exact(&mut flag)
                .map_err(|_| VaultError::InvalidFormat)?;
            let is_final = match flag[0] {
                0 => false,
                1 => true,
                _ => return Err(VaultError::InvalidFormat),
            };
            let mut nonce = [0u8; NONCE_LEN];
            file.read_exact(&mut nonce)
                .map_err(|_| VaultError::InvalidFormat)?;
            let mut len_bytes = [0u8; 4];
            file.read_exact(&mut len_bytes)
                .map_err(|_| VaultError::InvalidFormat)?;
            let ct_len = u32::from_le_bytes(len_bytes) as usize;
            if !(16..=CHUNK_SIZE + 16).contains(&ct_len) {
                return Err(VaultError::InvalidFormat);
            }
            let mut ct = vec![0u8; ct_len];
            file.read_exact(&mut ct)
                .map_err(|_| VaultError::InvalidFormat)?;
            let aad = chunk_aad(id, chunk_idx, is_final);
            let pt = Zeroizing::new(
                cipher
                    .decrypt(
                        &Nonce::from(nonce),
                        Payload {
                            msg: &ct,
                            aad: &aad,
                        },
                    )
                    .map_err(|_| VaultError::Authentication)?,
            );
            if let Some(writer) = out.as_deref_mut() {
                writer.write_all(&pt)?;
            }
            chunk_idx += 1;
            if is_final {
                // Ensure no trailing unauthenticated bytes remain.
                let mut extra = [0u8; 1];
                if file.read(&mut extra)? != 0 {
                    return Err(VaultError::InvalidFormat);
                }
                break;
            }
        }
        Ok(())
    }
}

/// Summary of a "Move to Vault" batch, including recoverable partial results.
#[derive(Clone, Debug, Default)]
pub struct MoveIntoReport {
    /// Number of files successfully encrypted, verified, and removed from source.
    pub moved_files: usize,
    /// Number of folders created and moved.
    pub moved_folders: usize,
    /// Sources that failed or were skipped (their originals remain intact on disk).
    pub failures: Vec<(PathBuf, String)>,
    /// Whether the operation was cancelled before completion.
    pub cancelled: bool,
}

impl UnlockedVault {
    /// Moves ordinary local files and folders into the vault under `parent_id`.
    /// Each source file is preserved until its ciphertext is written, flushed, authenticated,
    /// and committed to the manifest. Symlinks, junctions, reparse points, and special files are
    /// rejected without modifying the source.
    pub fn move_paths_into_vault(
        &self,
        parent_id: Option<&str>,
        sources: &[PathBuf],
        cancel: &AtomicBool,
        mut on_progress: impl FnMut(usize, usize, &str),
    ) -> MoveIntoReport {
        let mut report = MoveIntoReport::default();
        let total = sources.len();
        for (idx, src) in sources.iter().enumerate() {
            if cancel.load(Ordering::Relaxed) {
                report.cancelled = true;
                break;
            }
            let label = src.file_name().map_or_else(
                || src.display().to_string(),
                |n| n.to_string_lossy().into_owned(),
            );
            on_progress(idx + 1, total, &label);
            match self.move_single_into(parent_id, src, cancel, &mut report) {
                Ok(()) => {}
                Err(VaultError::Cancelled) => {
                    report.cancelled = true;
                    break;
                }
                Err(err) => {
                    report.failures.push((src.clone(), err.to_string()));
                }
            }
        }
        report
    }

    fn move_single_into(
        &self,
        parent_id: Option<&str>,
        src: &Path,
        cancel: &AtomicBool,
        report: &mut MoveIntoReport,
    ) -> Result<(), VaultError> {
        if cancel.load(Ordering::Relaxed) {
            return Err(VaultError::Cancelled);
        }
        let meta = fs::symlink_metadata(src)?;
        if is_symlink_or_reparse(&meta) {
            return Err(VaultError::UnsupportedFileType);
        }
        let name = src
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or(VaultError::InvalidName)?;

        if meta.is_file() {
            self.encrypt_file_from_path(parent_id, src, name, cancel)?;
            fs::remove_file(src)?;
            report.moved_files += 1;
            return Ok(());
        }
        if meta.is_dir() {
            let folder = self.create_folder(parent_id, name)?;
            let mut all_children_ok = true;
            for entry_res in fs::read_dir(src)? {
                if cancel.load(Ordering::Relaxed) {
                    return Err(VaultError::Cancelled);
                }
                let child = entry_res?.path();
                match self.move_single_into(Some(&folder.id), &child, cancel, report) {
                    Ok(()) => {}
                    Err(VaultError::Cancelled) => return Err(VaultError::Cancelled),
                    Err(err) => {
                        all_children_ok = false;
                        report.failures.push((child, err.to_string()));
                    }
                }
            }
            if all_children_ok && fs::remove_dir(src).is_ok() {
                report.moved_folders += 1;
            }
            return Ok(());
        }
        Err(VaultError::UnsupportedFileType)
    }

    /// Moves a vault file or folder out to `dest_dir/<name>`.
    /// Decrypts to a temporary target, authenticates the full content, flushes, and atomically
    /// publishes without silent overwrite before removing the vault entry.
    pub fn move_entry_out_of_vault(
        &self,
        entry_id: &str,
        dest_dir: &Path,
        cancel: &AtomicBool,
    ) -> Result<PathBuf, VaultError> {
        if let Ok(meta) = fs::symlink_metadata(dest_dir) {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err(VaultError::UnsupportedFileType);
            }
        } else {
            fs::create_dir_all(dest_dir)?;
        }

        let manifest = self.load_manifest()?;
        let entry = manifest
            .entries
            .iter()
            .find(|e| e.id == entry_id)
            .ok_or(VaultError::NotFound)?
            .clone();
        let clean_name = validate_entry_name(&entry.name)?;
        let final_dest = dest_dir.join(&clean_name);
        if fs::symlink_metadata(&final_dest).is_ok() {
            return Err(VaultError::Exists);
        }

        match entry.kind {
            VaultEntryKind::File => {
                self.decrypt_file_to_path(&entry.id, &final_dest, cancel)?;
                self.delete_entry(&entry.id)?;
                Ok(final_dest)
            }
            VaultEntryKind::Folder => {
                let staging = dest_dir.join(format!(
                    ".rustyarke-export-{}",
                    random_hex_id().unwrap_or_else(|_| "tmp".to_owned())
                ));
                fs::create_dir(&staging)?;
                if let Err(err) =
                    self.export_folder_contents(&manifest, &entry.id, &staging, cancel)
                {
                    let _ = fs::remove_dir_all(&staging);
                    return Err(err);
                }
                if fs::symlink_metadata(&final_dest).is_ok() {
                    let _ = fs::remove_dir_all(&staging);
                    return Err(VaultError::Exists);
                }
                if let Err(err) = fs::rename(&staging, &final_dest) {
                    let _ = fs::remove_dir_all(&staging);
                    return Err(VaultError::Io(err));
                }
                self.delete_entry(&entry.id)?;
                Ok(final_dest)
            }
        }
    }

    fn export_folder_contents(
        &self,
        manifest: &VaultManifest,
        folder_id: &str,
        dest_dir: &Path,
        cancel: &AtomicBool,
    ) -> Result<(), VaultError> {
        for child in manifest
            .entries
            .iter()
            .filter(|e| e.parent_id.as_deref() == Some(folder_id))
        {
            if cancel.load(Ordering::Relaxed) {
                return Err(VaultError::Cancelled);
            }
            let clean = validate_entry_name(&child.name)?;
            let target = dest_dir.join(&clean);
            match child.kind {
                VaultEntryKind::File => {
                    self.decrypt_file_to_path(&child.id, &target, cancel)?;
                }
                VaultEntryKind::Folder => {
                    fs::create_dir(&target)?;
                    self.export_folder_contents(manifest, &child.id, &target, cancel)?;
                }
            }
        }
        Ok(())
    }
}

/// Copies or moves an encrypted vault directory (`vault.rkv`, `manifest.rkm`, `objects/`) to a new
/// non-existent destination directory with staging, verification, cancellation, and rollback.
pub fn relocate_vault_storage(
    src: &Path,
    dest: &Path,
    move_vault: bool,
    cancel: &AtomicBool,
) -> Result<(), VaultError> {
    if !is_vault(src) {
        return Err(VaultError::InvalidFormat);
    }
    if fs::symlink_metadata(dest).is_ok() {
        return Err(VaultError::Exists);
    }
    let parent = dest.parent().ok_or(VaultError::InvalidFormat)?;
    fs::create_dir_all(parent)?;
    let staging = parent.join(format!(
        ".rustyarke-vault-relocate-{}",
        random_hex_id().unwrap_or_else(|_| "tmp".to_owned())
    ));
    fs::create_dir(&staging)?;

    let copy_res = copy_vault_tree(src, &staging, cancel);
    if let Err(err) = copy_res {
        let _ = fs::remove_dir_all(&staging);
        return Err(err);
    }
    if !is_vault(&staging) {
        let _ = fs::remove_dir_all(&staging);
        return Err(VaultError::InvalidFormat);
    }
    if let Err(err) = fs::rename(&staging, dest) {
        let _ = fs::remove_dir_all(&staging);
        return Err(VaultError::Io(err));
    }
    if move_vault {
        fs::remove_dir_all(src)?;
    }
    Ok(())
}

fn copy_vault_tree(src: &Path, staging: &Path, cancel: &AtomicBool) -> Result<(), VaultError> {
    copy_verified_file(&src.join(HEADER_NAME), &staging.join(HEADER_NAME), cancel)?;
    let manifest_src = src.join(MANIFEST_NAME);
    if fs::symlink_metadata(&manifest_src).is_ok() {
        copy_verified_file(&manifest_src, &staging.join(MANIFEST_NAME), cancel)?;
    }
    let src_objects = src.join(OBJECTS_DIR);
    if let Ok(meta) = fs::symlink_metadata(&src_objects) {
        if is_symlink_or_reparse(&meta) || !meta.is_dir() {
            return Err(VaultError::UnsupportedFileType);
        }
        let dst_objects = staging.join(OBJECTS_DIR);
        fs::create_dir_all(&dst_objects)?;
        for entry in fs::read_dir(&src_objects)? {
            if cancel.load(Ordering::Relaxed) {
                return Err(VaultError::Cancelled);
            }
            let entry = entry?;
            let path = entry.path();
            let meta = fs::symlink_metadata(&path)?;
            if is_symlink_or_reparse(&meta) || !meta.is_file() {
                return Err(VaultError::UnsupportedFileType);
            }
            let name = entry.file_name();
            copy_verified_file(&path, &dst_objects.join(name), cancel)?;
        }
    }
    Ok(())
}

fn copy_verified_file(src: &Path, dst: &Path, cancel: &AtomicBool) -> Result<(), VaultError> {
    if cancel.load(Ordering::Relaxed) {
        return Err(VaultError::Cancelled);
    }
    let meta = fs::symlink_metadata(src)?;
    if is_symlink_or_reparse(&meta) || !meta.is_file() {
        return Err(VaultError::UnsupportedFileType);
    }
    let mut reader = fs::File::open(src)?;
    let mut writer = OpenOptions::new().write(true).create_new(true).open(dst)?;
    let mut buf = vec![0u8; 64 * 1024];
    let mut copied: u64 = 0;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(VaultError::Cancelled);
        }
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        writer.write_all(&buf[..n])?;
        copied += n as u64;
    }
    writer.sync_all()?;
    if copied != meta.len() {
        return Err(VaultError::InvalidFormat);
    }
    Ok(())
}

fn validate_entry_name(name: &str) -> Result<String, VaultError> {
    let trimmed = name.trim();
    if trimmed.is_empty()
        || trimmed == "."
        || trimmed == ".."
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains('\0')
    {
        return Err(VaultError::InvalidName);
    }
    Ok(trimmed.to_owned())
}

fn ensure_parent_exists(
    manifest: &VaultManifest,
    parent_id: Option<&str>,
) -> Result<(), VaultError> {
    if let Some(pid) = parent_id
        && !manifest
            .entries
            .iter()
            .any(|e| e.id == pid && e.kind == VaultEntryKind::Folder)
    {
        return Err(VaultError::NotFound);
    }
    Ok(())
}

fn ensure_unique_name(
    manifest: &VaultManifest,
    parent_id: Option<&str>,
    name: &str,
    ignore_id: Option<&str>,
) -> Result<(), VaultError> {
    let lower = name.to_lowercase();
    let conflict = manifest.entries.iter().any(|e| {
        Some(e.id.as_str()) != ignore_id
            && e.parent_id.as_deref() == parent_id
            && e.name.to_lowercase() == lower
    });
    if conflict {
        Err(VaultError::NameConflict)
    } else {
        Ok(())
    }
}

fn random_hex_id() -> Result<String, VaultError> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| VaultError::Random)?;
    let mut out = String::with_capacity(32);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    Ok(out)
}

fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs().cast_signed())
}

fn chunk_aad(id: &str, chunk_idx: u64, is_final: bool) -> Vec<u8> {
    let mut aad = Vec::with_capacity(64);
    aad.extend_from_slice(b"RustyArke vault file v1|");
    aad.extend_from_slice(id.as_bytes());
    aad.push(b'|');
    aad.extend_from_slice(&chunk_idx.to_le_bytes());
    aad.push(u8::from(is_final));
    aad
}

fn read_full_or_eof(file: &mut fs::File, buf: &mut [u8]) -> Result<usize, std::io::Error> {
    let mut total = 0;
    while total < buf.len() {
        let n = file.read(&mut buf[total..])?;
        if n == 0 {
            break;
        }
        total += n;
    }
    Ok(total)
}

/// Creates a new, empty vault directory and atomically publishes an authenticated key header.
/// Existing paths are never overwritten. The password is not retained.
pub fn create(path: &Path, password: &mut Zeroizing<Vec<u8>>) -> Result<UnlockedVault, VaultError> {
    if password.len() < 12 {
        password.zeroize();
        return Err(VaultError::WeakPassword);
    }
    fs::create_dir(path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::AlreadyExists {
            VaultError::Exists
        } else {
            VaultError::Io(e)
        }
    })?;

    let result = create_header(path, password);
    password.zeroize();
    if result.is_err() {
        let _ = fs::remove_dir(path);
    }
    result
}

fn write_header_atomic(
    path: &Path,
    vault_key: &[u8; KEY_LEN],
    password: &[u8],
) -> Result<(), VaultError> {
    let mut salt = [0u8; SALT_LEN];
    let mut nonce = [0u8; NONCE_LEN];
    getrandom::fill(&mut salt).map_err(|_| VaultError::Random)?;
    getrandom::fill(&mut nonce).map_err(|_| VaultError::Random)?;
    let wrapping_key = derive(password, &salt)?;
    let cipher = Aes256Gcm::new_from_slice(&wrapping_key[..]).map_err(|_| VaultError::Kdf)?;
    let mut aad = Vec::from(AAD_PREFIX);
    aad.extend_from_slice(&VERSION.to_le_bytes());
    let wrapped = cipher
        .encrypt(
            &Nonce::from(nonce),
            Payload {
                msg: &vault_key[..],
                aad: &aad,
            },
        )
        .map_err(|_| VaultError::Authentication)?;

    let mut header = Vec::with_capacity(HEADER_LEN);
    header.extend_from_slice(MAGIC);
    header.extend_from_slice(&VERSION.to_le_bytes());
    header.extend_from_slice(&KDF_MEMORY_KIB.to_le_bytes());
    header.extend_from_slice(&KDF_ITERATIONS.to_le_bytes());
    header.extend_from_slice(&KDF_LANES.to_le_bytes());
    header.extend_from_slice(&salt);
    header.extend_from_slice(&nonce);
    header.extend_from_slice(&wrapped);

    let tmp_name = format!("vault.rkv.{}.tmp", random_hex_id()?);
    let tmp = path.join(tmp_name);
    let final_path = path.join(HEADER_NAME);
    let write_res = (|| -> Result<(), std::io::Error> {
        let mut file = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        file.write_all(&header)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, &final_path)?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(VaultError::Io(err));
    }
    Ok(())
}

fn create_header(path: &Path, password: &[u8]) -> Result<UnlockedVault, VaultError> {
    let mut vault_key = Zeroizing::new([0u8; KEY_LEN]);
    getrandom::fill(&mut *vault_key).map_err(|_| VaultError::Random)?;
    write_header_atomic(path, &vault_key, password)?;
    fs::create_dir_all(path.join(OBJECTS_DIR))?;
    let vault = UnlockedVault {
        root: path.to_path_buf(),
        key: vault_key,
    };
    vault.save_manifest(&VaultManifest::default())?;
    Ok(vault)
}

/// Authenticates the header and returns an in-memory key capability. No content is exposed yet.
pub fn unlock(path: &Path, password: &mut Zeroizing<Vec<u8>>) -> Result<UnlockedVault, VaultError> {
    let result = unlock_inner(path, password);
    password.zeroize();
    result
}

fn unlock_inner(path: &Path, password: &[u8]) -> Result<UnlockedVault, VaultError> {
    let root_metadata = fs::symlink_metadata(path)?;
    if !root_metadata.is_dir() || is_symlink_or_reparse(&root_metadata) {
        return Err(VaultError::InvalidFormat);
    }
    let header_path = path.join(HEADER_NAME);
    let metadata = fs::symlink_metadata(&header_path)?;
    if is_symlink_or_reparse(&metadata)
        || !metadata.is_file()
        || metadata.len() as usize != HEADER_LEN
    {
        return Err(VaultError::InvalidFormat);
    }
    let mut bytes = Vec::with_capacity(HEADER_LEN);
    fs::File::open(header_path)?.read_to_end(&mut bytes)?;
    if bytes.len() != HEADER_LEN || &bytes[..8] != MAGIC {
        return Err(VaultError::InvalidFormat);
    }
    let version = u32::from_le_bytes(
        bytes[8..12]
            .try_into()
            .map_err(|_| VaultError::InvalidFormat)?,
    );
    if version != VERSION {
        return Err(VaultError::InvalidFormat);
    }
    let memory = u32::from_le_bytes(
        bytes[12..16]
            .try_into()
            .map_err(|_| VaultError::InvalidFormat)?,
    );
    let iterations = u32::from_le_bytes(
        bytes[16..20]
            .try_into()
            .map_err(|_| VaultError::InvalidFormat)?,
    );
    let lanes = u32::from_le_bytes(
        bytes[20..24]
            .try_into()
            .map_err(|_| VaultError::InvalidFormat)?,
    );
    if (memory, iterations, lanes) != (KDF_MEMORY_KIB, KDF_ITERATIONS, KDF_LANES) {
        return Err(VaultError::InvalidFormat);
    }
    let salt_at = 24;
    let salt = &bytes[salt_at..salt_at + SALT_LEN];
    let nonce_at = salt_at + SALT_LEN;
    let wrapped_at = nonce_at + NONCE_LEN;
    let wrapping_key = derive(password, salt)?;
    let cipher = Aes256Gcm::new_from_slice(&wrapping_key[..]).map_err(|_| VaultError::Kdf)?;
    let mut aad = Vec::from(AAD_PREFIX);
    aad.extend_from_slice(&VERSION.to_le_bytes());
    let nonce_bytes: [u8; NONCE_LEN] = bytes[nonce_at..wrapped_at]
        .try_into()
        .map_err(|_| VaultError::InvalidFormat)?;
    let plaintext = Zeroizing::new(
        cipher
            .decrypt(
                &Nonce::from(nonce_bytes),
                Payload {
                    msg: &bytes[wrapped_at..],
                    aad: &aad,
                },
            )
            .map_err(|_| VaultError::Authentication)?,
    );
    let key: [u8; KEY_LEN] = plaintext[..]
        .try_into()
        .map_err(|_| VaultError::InvalidFormat)?;
    Ok(UnlockedVault {
        root: path.to_path_buf(),
        key: Zeroizing::new(key),
    })
}

fn derive(password: &[u8], salt: &[u8]) -> Result<Zeroizing<[u8; KEY_LEN]>, VaultError> {
    // Argon2id v=19; 64 MiB, three passes, one lane. Versioned into the format policy.
    let params = Params::new(KDF_MEMORY_KIB, KDF_ITERATIONS, KDF_LANES, Some(KEY_LEN))
        .map_err(|_| VaultError::Kdf)?;
    let argon = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let mut key = Zeroizing::new([0u8; KEY_LEN]);
    argon
        .hash_password_into(password, salt, &mut *key)
        .map_err(|_| VaultError::Kdf)?;
    Ok(key)
}
