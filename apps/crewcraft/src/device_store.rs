//! Enrolled devices saved between runs: one file per server profile in a per-user directory the caller chooses
//! (the window passes the platform's data directory). Tasks T304 (the record) and T313 (sealing it).
//!
//! Owns: the record file formats, sealing a record under its profile's key from a `KeyVault` and opening it again,
//! the one-time move of an unsealed record to a sealed one, atomic replacement (a new file, synced, then renamed over
//! the old one), owner-only permissions on Unix (0700 directory, 0600 file, and a refusal to read anything looser),
//! and a bound on every read. Called by the window. Calls `device` to check a record before handing it out, and
//! `key_vault` for the sealing keys.
//!
//! A store is sealed (`open_sealed`, what the app uses) or plain (`open`, for a person who has opted out of the key
//! store; see docs/SECURITY-DESIGN.md section 2). A sealed store never writes the private key to disk in the clear,
//! not even in its temporary files.
//!
//! Record format, version 1 (the plain file, and what a sealed file holds inside): the magic line below, then seven
//! fields, each a `u32` big-endian byte length and the bytes (address, server name, root fingerprint as 64 lowercase
//! hex digits, root certificate DER, device certificate DER, issuer certificate DER, PKCS#8 device key), then the
//! SHA-256 of everything before it.
//!
//! Sealed format, version 2: the magic line `crewcraft device v2`, a 24-byte random nonce, then a version 1 record
//! encrypted with XChaCha20-Poly1305 under the profile's 32-byte key, followed by its 16-byte tag. The associated
//! data is the version 2 magic line, the profile name's length (`u32` big-endian) and the profile name, so a sealed
//! record cannot be renamed to another profile or read as another version.
//!
//! Hardware format, version 3 (task T403, for a device key kept in a hardware key store such as the Android
//! Keystore): the magic line `crewcraft device v3`, then the same seven fields as version 1, except that the last one
//! is the key store's alias for the device key (1 to 64 of `a-z`, `0-9`, `-` and `_`) instead of the key, then the
//! SHA-256 of everything before it. The record holds no secret; the key store holds the key and signs with it. A
//! hardware store (`open_hardware`) reads and writes only this version, and the other stores refuse it (`KeyKind`).

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use chacha20poly1305::aead::{AeadInPlace, KeyInit};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use crewcraft_enroll::server_trust::RootFingerprint;
use crewcraft_proto::bootstrap::MAX_CERT;
use rand_core::{OsRng, RngCore};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::device::{DeviceKey, MAX_KEY_DER, StoredDevice};
use crate::hardware_key::{HardwareKeyError, HardwareKeys, MAX_ALIAS, valid_alias};
use crate::key_vault::{KEY_BYTES, KeyVault, VaultError, VaultKey};
use crate::server_endpoint::{MAX_ADDRESS, MAX_ROOT_DER, ServerEndpoint};

const MAGIC: &[u8] = b"crewcraft device v1\n";
const SEALED_MAGIC: &[u8] = b"crewcraft device v2\n";
const HARDWARE_MAGIC: &[u8] = b"crewcraft device v3\n";
/// The alias `check_key_store` asks a hardware key store about; it is never created.
const PROBE_ALIAS: &str = "crewcraft-probe";
const NONCE: usize = 24;
const TAG: usize = 16;
/// What sealing adds to a record: the version 2 magic line, the nonce and the tag.
const SEAL_OVERHEAD: usize = SEALED_MAGIC.len() + NONCE + TAG;
const EXTENSION: &str = ".device";
const MAX_PROFILE: usize = 64;
const MAX_SERVER_NAME: usize = 253;
const FINGERPRINT_HEX: usize = 64;
const DIGEST: usize = 32;
/// No record file is longer than this; a longer file is refused before it is read.
pub const MAX_RECORD: usize = 32 * 1024;
/// `profiles` lists at most this many.
const MAX_PROFILES: usize = 256;

static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreError {
    /// A profile name other than 1 to 64 of `a-z`, `0-9`, `-` and `_`, starting with a letter or digit.
    InvalidName,
    /// No record for this profile.
    NotFound,
    /// The file or directory is readable or writable by someone other than its owner, or the path is not a plain
    /// file (for example a symbolic link).
    Permissions,
    /// The file is longer than `MAX_RECORD`.
    TooLarge,
    /// The file is not a whole, intact record, or its parts do not fit together. For a sealed record this includes a
    /// changed byte, a record renamed from another profile, and a key other than the one it was sealed with.
    Corrupt,
    /// The key store could not be reached, is locked, or refused access, so a sealed record cannot be read or written.
    KeyStoreUnavailable,
    /// The record is sealed but the key store holds no key for its profile (the key was deleted, or the files came
    /// from another computer or another user).
    KeyMissing,
    /// A plain store found a sealed record. Only a sealed store, with the key store, can read it.
    Sealed,
    /// The record's key is of the other kind: a hardware-key record in a desktop store, or a record holding a key in
    /// a hardware store (or a device of the wrong kind given to `save`).
    KeyKind,
    Io(io::ErrorKind),
}

impl From<HardwareKeyError> for StoreError {
    fn from(error: HardwareKeyError) -> Self {
        match error {
            HardwareKeyError::Unavailable => Self::KeyStoreUnavailable,
            HardwareKeyError::NotFound => Self::KeyMissing,
            HardwareKeyError::SignFailed | HardwareKeyError::Invalid => Self::Corrupt,
        }
    }
}

impl From<io::Error> for StoreError {
    fn from(error: io::Error) -> Self {
        Self::Io(error.kind())
    }
}

impl From<VaultError> for StoreError {
    fn from(error: VaultError) -> Self {
        match error {
            VaultError::Unavailable => Self::KeyStoreUnavailable,
            VaultError::Damaged => Self::Corrupt,
        }
    }
}

/// The directory that holds the device records.
#[derive(Debug, Clone)]
pub struct DeviceStore {
    dir: PathBuf,
    /// The key store that seals the records; `None` for a plain store.
    vault: Option<Arc<dyn KeyVault>>,
    /// The hardware key store that holds the device keys, for a hardware store.
    hardware: Option<Arc<dyn HardwareKeys>>,
}

impl DeviceStore {
    /// A plain store in `dir`: records are unsealed (version 1) and protected by file permissions only. It is for a
    /// person who has chosen that over the key store; the app otherwise uses `open_sealed`. A plain store refuses a
    /// sealed record (`Sealed`). `dir` is created (with missing parents) if needed, and on Unix made owner-only (0700)
    /// if it is not already.
    pub fn open(dir: &Path) -> Result<Self, StoreError> {
        create_private_dir(dir)?;
        Ok(Self { dir: dir.to_owned(), vault: None, hardware: None })
    }

    /// A sealed store in `dir`: each record is sealed under its profile's key in `vault` (version 2), and an unsealed
    /// record found there is sealed the first time it is loaded. The directory is handled as in `open`.
    pub fn open_sealed(dir: &Path, vault: Arc<dyn KeyVault>) -> Result<Self, StoreError> {
        create_private_dir(dir)?;
        Ok(Self { dir: dir.to_owned(), vault: Some(vault), hardware: None })
    }

    /// A hardware store in `dir`, for devices whose key `keys` holds (version 3): each record names its key's alias
    /// and holds no secret, and loading one asks `keys` for that key. The directory is handled as in `open`.
    pub fn open_hardware(dir: &Path, keys: Arc<dyn HardwareKeys>) -> Result<Self, StoreError> {
        create_private_dir(dir)?;
        Ok(Self { dir: dir.to_owned(), vault: None, hardware: Some(keys) })
    }

    /// Whether this store seals its records.
    pub fn is_sealed(&self) -> bool {
        self.vault.is_some()
    }

    /// Whether this store keeps hardware-key records.
    pub fn is_hardware(&self) -> bool {
        self.hardware.is_some()
    }

    /// For a sealed store, ask the key store for `profile`'s key and report only whether it answered
    /// (`KeyStoreUnavailable` if not), so the app can say there is no usable key store before anyone enrolls. A plain
    /// store always answers `Ok`.
    pub fn check_key_store(&self, profile: &str) -> Result<(), StoreError> {
        if !valid_profile(profile) {
            return Err(StoreError::InvalidName);
        }
        if let Some(keys) = &self.hardware {
            return match keys.open(PROBE_ALIAS) {
                Err(HardwareKeyError::Unavailable) => Err(StoreError::KeyStoreUnavailable),
                _ => Ok(()),
            };
        }
        match &self.vault {
            Some(vault) => match vault.load(profile) {
                Ok(_) | Err(VaultError::Damaged) => Ok(()),
                Err(VaultError::Unavailable) => Err(StoreError::KeyStoreUnavailable),
            },
            None => Ok(()),
        }
    }

    /// The key that seals `profile`'s record, for what is kept next to it (task T435); `None` when this store does not
    /// seal, `KeyMissing` when the key store holds none.
    pub(crate) fn sealing_key(&self, profile: &str) -> Result<Option<VaultKey>, StoreError> {
        match &self.vault {
            Some(vault) => vault.load(profile)?.ok_or(StoreError::KeyMissing).map(Some),
            None => Ok(None),
        }
    }

    /// Where `profile`'s record lives.
    pub fn path(&self, profile: &str) -> Result<PathBuf, StoreError> {
        if !valid_profile(profile) {
            return Err(StoreError::InvalidName);
        }
        Ok(self.dir.join(format!("{profile}{EXTENSION}")))
    }

    /// Write `device` as `profile`, replacing any earlier record in one step: a reader sees the old record or the
    /// new one, never a mix.
    ///
    /// A hardware store writes a version 3 record and then deletes the key the replaced record named, if any.
    ///
    /// A sealed store seals the record under the profile's key. It keeps the key the key store already holds, so the
    /// old record stays readable until the rename, and creates and saves a new random key first when there is none
    /// (or what is there is not a key).
    pub fn save(&self, profile: &str, device: &StoredDevice) -> Result<(), StoreError> {
        let target = self.path(profile)?;
        if let Some(keys) = &self.hardware {
            let record = encode_hardware(device, MAX_RECORD)?;
            // A record replaced by a new enrollment names a key nobody will use again: delete it once the new
            // record is in place.
            let replaced = read_bounded(&target).ok().and_then(|bytes| hardware_alias(&bytes));
            self.replace(profile, &target, &record)?;
            if let Some(old) = replaced
                && Some(old.as_str()) != device.hardware_alias()
            {
                keys.delete(&old)?;
            }
            return Ok(());
        }
        let record = match &self.vault {
            None => encode(device, MAX_RECORD)?,
            Some(vault) => {
                let plain = encode(device, MAX_RECORD - SEAL_OVERHEAD)?;
                let key = match vault.load(profile) {
                    Ok(Some(key)) => key,
                    Ok(None) | Err(VaultError::Damaged) => {
                        let mut key: VaultKey = Zeroizing::new([0; KEY_BYTES]);
                        OsRng.try_fill_bytes(&mut key[..]).map_err(|_| StoreError::Io(io::ErrorKind::Other))?;
                        vault.store(profile, &key)?;
                        key
                    }
                    Err(error) => return Err(error.into()),
                };
                // Ciphertext only; held like the plain record so both arms have one type.
                Zeroizing::new(seal(&key, profile, &plain)?)
            }
        };
        self.replace(profile, &target, &record)
    }

    /// Write `record` to a new temporary file next to `target`, sync it, and rename it over `target`.
    fn replace(&self, profile: &str, target: &Path, record: &[u8]) -> Result<(), StoreError> {
        let sequence = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.subsec_nanos());
        let temporary = self.dir.join(format!(".{profile}.{}.{sequence}.{nanos}.tmp", std::process::id()));
        let written = write_new(&temporary, record).and_then(|()| fs::rename(&temporary, target));
        if let Err(error) = written {
            let _ = fs::remove_file(&temporary);
            return Err(error.into());
        }
        sync_dir(&self.dir)?;
        Ok(())
    }

    /// Read `profile`'s record and check it whole before returning it.
    ///
    /// A sealed store opens a sealed record with the profile's key. An unsealed (version 1) record is read once and
    /// saved again sealed, replacing the old file. That happens only while the key store holds no key for the
    /// profile: a key there means a sealed record was written before, so an unsealed file in its place was put there
    /// by something else and is refused as `Corrupt`.
    pub fn load(&self, profile: &str) -> Result<StoredDevice, StoreError> {
        let path = self.path(profile)?;
        let link = match fs::symlink_metadata(&path) {
            Ok(link) => link,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Err(StoreError::NotFound),
            Err(error) => return Err(error.into()),
        };
        if !link.file_type().is_file() {
            return Err(StoreError::Permissions);
        }
        check_private(&fs::metadata(&self.dir)?)?;
        let mut file = File::open(&path)?;
        let metadata = file.metadata()?;
        if !metadata.is_file() {
            return Err(StoreError::Permissions);
        }
        check_private(&metadata)?;
        if metadata.len() > MAX_RECORD as u64 {
            return Err(StoreError::TooLarge);
        }
        // Allocated once, so no copy of the key is left behind by a reallocation.
        let mut bytes = Zeroizing::new(Vec::with_capacity(MAX_RECORD + 1));
        Read::by_ref(&mut file).take(MAX_RECORD as u64 + 1).read_to_end(&mut bytes)?;
        if bytes.len() > MAX_RECORD {
            return Err(StoreError::TooLarge);
        }
        if let Some(keys) = &self.hardware {
            if !bytes.starts_with(HARDWARE_MAGIC) {
                return Err(StoreError::KeyKind);
            }
            return decode_hardware(&bytes, keys.as_ref());
        }
        if bytes.starts_with(HARDWARE_MAGIC) {
            return Err(StoreError::KeyKind);
        }
        let Some(vault) = &self.vault else {
            if bytes.starts_with(SEALED_MAGIC) {
                return Err(StoreError::Sealed);
            }
            return decode(&bytes).ok_or(StoreError::Corrupt);
        };
        if bytes.starts_with(SEALED_MAGIC) {
            let key = vault.load(profile)?.ok_or(StoreError::KeyMissing)?;
            let plain = open(&key, profile, &bytes).ok_or(StoreError::Corrupt)?;
            return decode(&plain).ok_or(StoreError::Corrupt);
        }
        // An unsealed record: seal it now, unless a key already exists for this profile (see above).
        let device = decode(&bytes).ok_or(StoreError::Corrupt)?;
        if vault.load(profile)?.is_some() {
            return Err(StoreError::Corrupt);
        }
        self.save(profile, &device)?;
        Ok(device)
    }

    /// Delete `profile`'s record and, for a sealed store, its key. False if there was no record.
    ///
    /// The file goes first, so a key store that cannot be reached never leaves a readable record behind; then the
    /// key is deleted, and a key store error is returned even though the record is already gone.
    ///
    /// A hardware store reads the record's alias first, deletes the file, then deletes that key from the key store.
    pub fn remove(&self, profile: &str) -> Result<bool, StoreError> {
        let path = self.path(profile)?;
        let alias = match &self.hardware {
            Some(_) => read_bounded(&path).ok().and_then(|bytes| hardware_alias(&bytes)),
            None => None,
        };
        let removed = match fs::remove_file(&path) {
            Ok(()) => true,
            Err(error) if error.kind() == io::ErrorKind::NotFound => false,
            Err(error) => return Err(error.into()),
        };
        if let Some(vault) = &self.vault {
            vault.remove(profile)?;
        }
        if let (Some(keys), Some(alias)) = (&self.hardware, alias) {
            keys.delete(&alias)?;
        }
        Ok(removed)
    }

    /// The saved profiles, sorted. Other files in the directory, such as an interrupted save's leftover, are ignored.
    pub fn profiles(&self) -> Result<Vec<String>, StoreError> {
        let mut names = Vec::new();
        for entry in fs::read_dir(&self.dir)? {
            let entry = entry?;
            if let Some(name) = entry.file_name().to_str().and_then(|name| name.strip_suffix(EXTENSION))
                && valid_profile(name)
            {
                names.push(name.to_owned());
                if names.len() >= MAX_PROFILES {
                    break;
                }
            }
        }
        names.sort();
        Ok(names)
    }
}

fn valid_profile(profile: &str) -> bool {
    !profile.is_empty()
        && profile.len() <= MAX_PROFILE
        && profile.bytes().next().is_some_and(|first| first.is_ascii_lowercase() || first.is_ascii_digit())
        && profile.bytes().all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-' || byte == b'_')
}

/// The version 1 record of `device` (which must hold a software key), refused as `TooLarge` past `max` bytes.
fn encode(device: &StoredDevice, max: usize) -> Result<Zeroizing<Vec<u8>>, StoreError> {
    let key = device.key_pkcs8().ok_or(StoreError::KeyKind)?;
    encode_fields(MAGIC, device, key, max)
}

/// The version 3 record of `device` (which must hold a hardware key), refused as `TooLarge` past `max` bytes.
fn encode_hardware(device: &StoredDevice, max: usize) -> Result<Zeroizing<Vec<u8>>, StoreError> {
    let alias = device.hardware_alias().ok_or(StoreError::KeyKind)?;
    if !valid_alias(alias) {
        return Err(StoreError::KeyKind);
    }
    encode_fields(HARDWARE_MAGIC, device, alias.as_bytes(), max)
}

/// `magic`, the six endpoint and certificate fields, `last` (the key, or its alias) and the digest.
fn encode_fields(magic: &[u8], device: &StoredDevice, last: &[u8], max: usize) -> Result<Zeroizing<Vec<u8>>, StoreError> {
    let endpoint = device.endpoint();
    let fingerprint = endpoint.fingerprint().to_string();
    let fields: [&[u8]; 7] = [
        endpoint.address().as_bytes(),
        endpoint.server_name().as_bytes(),
        fingerprint.as_bytes(),
        endpoint.root_der(),
        device.certificate(),
        device.issuer_certificate(),
        last,
    ];
    let length = magic.len() + fields.iter().map(|field| 4 + field.len()).sum::<usize>() + DIGEST;
    if length > max {
        return Err(StoreError::TooLarge);
    }
    let mut record = Zeroizing::new(Vec::with_capacity(length));
    record.extend_from_slice(magic);
    for field in fields {
        let size = u32::try_from(field.len()).map_err(|_| StoreError::TooLarge)?;
        record.extend_from_slice(&size.to_be_bytes());
        record.extend_from_slice(field);
    }
    let digest = Sha256::digest(record.as_slice());
    record.extend_from_slice(&digest);
    Ok(record)
}

/// The parts of an intact record that starts with `magic`, its last field at most `max_last` bytes.
struct Parts<'a> {
    endpoint: ServerEndpoint,
    leaf: Vec<u8>,
    issuer: Vec<u8>,
    last: &'a [u8],
}

fn decode_parts<'a>(bytes: &'a [u8], magic: &[u8], max_last: usize) -> Option<Parts<'a>> {
    let (body, digest) = bytes.split_at_checked(bytes.len().checked_sub(DIGEST)?)?;
    if Sha256::digest(body).as_slice() != digest {
        return None;
    }
    let mut fields = Fields(body.strip_prefix(magic)?);
    let address = std::str::from_utf8(fields.field(MAX_ADDRESS)?).ok()?.to_owned();
    let server_name = std::str::from_utf8(fields.field(MAX_SERVER_NAME)?).ok()?.to_owned();
    let fingerprint = RootFingerprint::parse(std::str::from_utf8(fields.field(FINGERPRINT_HEX)?).ok()?)?;
    let root = fields.field(MAX_ROOT_DER)?.to_vec();
    let leaf = fields.field(MAX_CERT)?.to_vec();
    let issuer = fields.field(MAX_CERT)?.to_vec();
    let last = fields.field(max_last)?;
    if !fields.0.is_empty() || leaf.is_empty() || issuer.is_empty() {
        return None;
    }
    let endpoint = ServerEndpoint::new(&address, &server_name, fingerprint, &root).ok()?;
    Some(Parts { endpoint, leaf, issuer, last })
}

/// A version 1 record.
fn decode(bytes: &[u8]) -> Option<StoredDevice> {
    let parts = decode_parts(bytes, MAGIC, MAX_KEY_DER)?;
    let key = DeviceKey::Software(Zeroizing::new(parts.last.to_vec()));
    StoredDevice::from_parts(parts.endpoint, parts.leaf, parts.issuer, key).ok()
}

/// A version 3 record, with its key from `keys`: `KeyMissing` if the key store no longer holds it,
/// `KeyStoreUnavailable` if the key store cannot be reached, `Corrupt` for anything else that does not fit.
fn decode_hardware(bytes: &[u8], keys: &dyn HardwareKeys) -> Result<StoredDevice, StoreError> {
    let parts = decode_parts(bytes, HARDWARE_MAGIC, MAX_ALIAS).ok_or(StoreError::Corrupt)?;
    let alias = std::str::from_utf8(parts.last).ok().filter(|alias| valid_alias(alias)).ok_or(StoreError::Corrupt)?;
    let key = keys.open(alias)?;
    if key.alias() != alias {
        return Err(StoreError::Corrupt);
    }
    StoredDevice::from_parts(parts.endpoint, parts.leaf, parts.issuer, DeviceKey::Hardware(key)).map_err(|_| StoreError::Corrupt)
}

/// The alias a version 3 record names, if it is one.
fn hardware_alias(bytes: &[u8]) -> Option<String> {
    let parts = decode_parts(bytes, HARDWARE_MAGIC, MAX_ALIAS)?;
    std::str::from_utf8(parts.last).ok().filter(|alias| valid_alias(alias)).map(str::to_owned)
}

/// Up to `MAX_RECORD + 1` bytes of `path`.
fn read_bounded(path: &Path) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path)?.take(MAX_RECORD as u64 + 1).read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// The associated data of a sealed file: its magic line and the length-prefixed profile name.
fn sealed_aad(magic: &[u8], profile: &str) -> Option<Vec<u8>> {
    let size = u32::try_from(profile.len()).ok()?;
    let mut aad = Vec::with_capacity(magic.len() + 4 + profile.len());
    aad.extend_from_slice(magic);
    aad.extend_from_slice(&size.to_be_bytes());
    aad.extend_from_slice(profile.as_bytes());
    Some(aad)
}

/// Seal a version 1 `record` for `profile`: the magic line, a fresh random nonce, the ciphertext and its tag.
fn seal(key: &[u8; KEY_BYTES], profile: &str, record: &[u8]) -> Result<Vec<u8>, StoreError> {
    seal_as(SEALED_MAGIC, key, profile, record)
}

/// Seal `record` as a file that starts with `magic`. The magic line is authenticated, so one kind of file cannot be
/// passed off as another under the same key.
pub(crate) fn seal_as(magic: &[u8], key: &[u8; KEY_BYTES], profile: &str, record: &[u8]) -> Result<Vec<u8>, StoreError> {
    let mut nonce = [0; NONCE];
    OsRng.try_fill_bytes(&mut nonce).map_err(|_| StoreError::Io(io::ErrorKind::Other))?;
    let aad = sealed_aad(magic, profile).ok_or(StoreError::InvalidName)?;
    // The record is copied only into this buffer, which has room for the tag (so it is never reallocated), is
    // encrypted where it stands, and is wiped when dropped.
    let mut body = Zeroizing::new(Vec::with_capacity(record.len() + TAG));
    body.extend_from_slice(record);
    XChaCha20Poly1305::new(key.into()).encrypt_in_place(XNonce::from_slice(&nonce), &aad, &mut *body).map_err(|_| StoreError::TooLarge)?;
    let mut sealed = Vec::with_capacity(magic.len() + NONCE + body.len());
    sealed.extend_from_slice(magic);
    sealed.extend_from_slice(&nonce);
    sealed.extend_from_slice(&body);
    Ok(sealed)
}

/// Open a sealed record for `profile`; `None` if it is not one, or if its tag does not verify under `key`.
fn open(key: &[u8; KEY_BYTES], profile: &str, bytes: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
    open_as(SEALED_MAGIC, key, profile, bytes)
}

/// Open what `seal_as` sealed with the same `magic`.
pub(crate) fn open_as(magic: &[u8], key: &[u8; KEY_BYTES], profile: &str, bytes: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
    let (nonce, ciphertext) = bytes.strip_prefix(magic)?.split_at_checked(NONCE)?;
    if ciphertext.len() < TAG {
        return None;
    }
    let aad = sealed_aad(magic, profile)?;
    // Decrypted in place in a buffer allocated once and wiped when dropped.
    let mut plain = Zeroizing::new(Vec::with_capacity(ciphertext.len()));
    plain.extend_from_slice(ciphertext);
    XChaCha20Poly1305::new(key.into()).decrypt_in_place(XNonce::from_slice(nonce), &aad, &mut *plain).ok()?;
    Some(plain)
}

/// The length-prefixed fields of a record body, read front to back.
struct Fields<'a>(&'a [u8]);

impl<'a> Fields<'a> {
    fn field(&mut self, max: usize) -> Option<&'a [u8]> {
        let (size, rest) = self.0.split_first_chunk::<4>()?;
        let size = usize::try_from(u32::from_be_bytes(*size)).ok().filter(|&size| size <= max)?;
        let (value, rest) = rest.split_at_checked(size)?;
        self.0 = rest;
        Some(value)
    }
}

fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

#[cfg(unix)]
pub(crate) fn create_private_dir(dir: &Path) -> Result<(), StoreError> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    let metadata = fs::metadata(dir)?;
    if !metadata.is_dir() {
        return Err(StoreError::Permissions);
    }
    if metadata.permissions().mode() & 0o077 != 0 {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

#[cfg(not(unix))]
pub(crate) fn create_private_dir(dir: &Path) -> Result<(), StoreError> {
    // Windows: the per-user data directory's inherited access list limits it to the user (see the module comment).
    fs::create_dir_all(dir)?;
    if !fs::metadata(dir)?.is_dir() {
        return Err(StoreError::Permissions);
    }
    Ok(())
}

#[cfg(unix)]
fn check_private(metadata: &fs::Metadata) -> Result<(), StoreError> {
    use std::os::unix::fs::PermissionsExt;
    if metadata.permissions().mode() & 0o077 == 0 { Ok(()) } else { Err(StoreError::Permissions) }
}

#[cfg(not(unix))]
fn check_private(_: &fs::Metadata) -> Result<(), StoreError> {
    Ok(())
}

#[cfg(unix)]
fn sync_dir(dir: &Path) -> Result<(), StoreError> {
    // Make the rename itself durable.
    File::open(dir)?.sync_all()?;
    Ok(())
}

#[cfg(not(unix))]
fn sync_dir(_: &Path) -> Result<(), StoreError> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{KEY_BYTES, NONCE, SEALED_MAGIC, TAG, open, seal, valid_profile};

    #[test]
    fn profile_names_are_plain_file_names() {
        for good in ["work", "a", "team-2", "x_y", "0"] {
            assert!(valid_profile(good), "{good}");
        }
        for bad in ["", "-work", "_work", "Work", "../work", "a/b", "a.b", "a b", &"a".repeat(65)] {
            assert!(!valid_profile(bad), "{bad}");
        }
    }

    #[test]
    fn sealing_round_trips_and_binds_key_and_profile() {
        let key = [9; KEY_BYTES];
        let text = b"synthetic record bytes";
        let record = [&b"crewcraft device v1\n"[..], text].concat();
        let sealed = seal(&key, "work", &record).unwrap_or_default();
        assert_eq!(sealed.len(), SEALED_MAGIC.len() + NONCE + record.len() + TAG);
        assert!(sealed.starts_with(SEALED_MAGIC));
        assert!(!sealed.windows(text.len()).any(|window| window == text), "the record is not in the clear");
        assert_eq!(open(&key, "work", &sealed).as_deref().map(Vec::as_slice), Some(record.as_slice()));
        assert!(open(&[8; KEY_BYTES], "work", &sealed).is_none(), "another key");
        assert!(open(&key, "home", &sealed).is_none(), "another profile");
        assert!(open(&key, "work", &sealed[..SEALED_MAGIC.len() + NONCE + TAG - 1]).is_none(), "shorter than a tag");
        let again = seal(&key, "work", &record).unwrap_or_default();
        assert_ne!(again[SEALED_MAGIC.len()..SEALED_MAGIC.len() + NONCE], sealed[SEALED_MAGIC.len()..SEALED_MAGIC.len() + NONCE], "a fresh nonce");
    }
}
