//! The authentication store that survives a restart (issue #35): people (password verifier, sealed TOTP secret, last
//! accepted TOTP counter), their enrolled devices (`devices`, T127), pending invitations (`invites`, T103) and sign-in
//! sessions (`crewcraft_accounts::sessions`, by token hash only), kept in their own strict journal file
//! (`account_journal`) of `account_op` records, separate from the room journal (`durable`).
//!
//! Owns: the single-writer rule (`&mut self` for every change), the order validate -> append -> apply (nothing reaches
//! memory, and no success is returned, unless its record is on disk), one record per activation (the invitation is
//! consumed, the person created or extended, the device registered with its exact leaf and SPKI, and the counter
//! saved, together or not at all), a strictly increasing TOTP counter, canonical account identity (an email must
//! already be in `crewcraft_accounts::identity::normalize_email` form, so one mailbox is one person with one counter),
//! and exact replay: a store written under another service key, a sealed secret that fails authentication, or a record
//! that does not apply refuses the whole open (fail closed; no partially initialised store is ever returned).
//! Writer health: an append whose outcome on disk is unknown poisons the store until it is reopened; a poisoned store
//! refuses every write, every device admission and every session check.
//! Task T611b adds, for sign-in through an external OpenID Connect provider (SECURITY-DESIGN.md section 9), each
//! person's binding to one provider `(issuer, subject)` (unique across people) and their authorization record from an
//! external authorizer (`crewcraft_authz::Record`), which the store keeps for the authorizer rules as their `Ledger`.
//! Task T620a adds service accounts (`ServiceAccount`, `service`): the identity of another program. A service has a
//! name that is never used twice, no password and no TOTP secret, and devices whose user is its address. An invitation
//! is for a person or for a service, and only the stored invitation decides which of the two it enrolls.
//! Does not own: verifying a TOTP code or a password (the caller does that and passes the accepted counter), or how the
//! certificate reaches the client.
//! Called by: the server's enrollment, sign-in and connection paths.

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;

use crewcraft_accounts::identity::normalize_email;
use crewcraft_accounts::sessions::{ABSOLUTE_MS, Session, Sessions, token_for, token_hash};
use crewcraft_proto::devices::OwnDevice;
use crewcraft_proto::message::CodecError;
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::account_journal::{AccountJournal, AppendError, OpenError};
use crate::account_op::{AccountOp, FORMAT, MAX_CERT, MAX_STR, NewPerson, decode_account_op, encode_account_op};
use crate::devices::{Device, DeviceError, Devices};
use crate::invites::{Invite, InviteBook, InviteError};
use crate::joining::JoiningLink;
use crate::seal::{SealError, Sealed, ServiceKey};
use crate::service;

/// How long after a device's certificate was issued a renewal of it is refused (task T242): a day. A device asks
/// weeks before its certificate runs out, so this only stops a device that asks over and over from filling the
/// account journal.
pub const RENEWAL_REST_MS: u64 = 24 * 60 * 60 * 1000;

/// Where records go. `AccountJournal` in production; tests wrap it to force write failures.
pub trait AppendLog {
    /// Append one record durably. `NotWritten` promises the file is exactly as before the call.
    fn append(&mut self, record: &[u8]) -> Result<(), AppendError>;
}

impl AppendLog for AccountJournal {
    fn append(&mut self, record: &[u8]) -> Result<(), AppendError> {
        AccountJournal::append(self, record)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreError {
    Open(OpenError),
    Append(AppendError),
    Codec(CodecError),
    /// `open` found no store, or an empty file: a store is made only by `create`.
    NotInitialized,
    /// The store was written under a different service key, or a sealed secret names another key.
    WrongKey,
    /// Record `record` (0-based) does not decode or does not apply to the state before it.
    Corrupt {
        record: usize,
        cause: Box<StoreError>,
    },
    /// An earlier write's outcome is unknown; nothing is written or admitted until the store is reopened.
    Poisoned,
    /// No live invitation has this bootstrap key (unknown, expired, consumed or revoked).
    NoInvite,
    Invite(InviteError),
    /// A first-device activation for an email that already has a person.
    PersonExists,
    NoSuchPerson,
    /// The person has no stored password (the `mailbox` source stores none).
    NoOwnPassword,
    Device(DeviceError),
    /// The counter is not newer than the last accepted one.
    StaleCounter {
        last: u64,
    },
    Seal(SealError),
    /// An empty or overlong email, password or certificate.
    BadField,
    /// The email is not in canonical form (`normalize_email(email) == email`).
    NotCanonical,
    /// The device key (its SubjectPublicKeyInfo) is already registered, live or revoked: a revoked key never returns.
    KeyInUse,
    /// The device id the caller expected (from `preview_activation`, already written into the certificate) is no
    /// longer the one the commit would assign.
    DeviceIdMoved {
        expected: u64,
        next: u64,
    },
    /// The presented leaf is not the device's exact active certificate.
    NotActiveLeaf,
    /// A renewed certificate is for another key than the device's own (task T242).
    NotThisKey,
    /// The device's certificate was issued less than `RENEWAL_REST_MS` ago (task T242).
    RenewedTooSoon,
    /// No service has this name, or it was removed (task T620a).
    NoSuchService,
    /// A service with this name was made before. A name is never used twice, a removed service's included.
    ServiceExists,
    /// A session with this token hash already exists, or none does (for a revocation).
    Session,
    /// This provider identity is already bound to another person (T611b).
    ExternalInUse,
    /// An activation through a provider for a person bound to another provider identity, or to none (T611i).
    ExternalMismatch,
    /// A person enrolled through a provider would have a CrewCraft password (T611i): an external person has none.
    ExternalPassword,
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StoreError::Corrupt { record, cause } => write!(f, "account store record {record}: {cause}"),
            StoreError::StaleCounter { last } => write!(f, "TOTP counter not newer than {last}"),
            other => write!(f, "{other:?}"),
        }
    }
}

impl std::error::Error for StoreError {}

impl From<OpenError> for StoreError {
    fn from(e: OpenError) -> Self {
        StoreError::Open(e)
    }
}

/// A first device's person: what the activation creates.
pub struct FirstDevice<'a> {
    /// Argon2id PHC with the `own` password source; `None` with `mailbox`.
    pub password_phc: Option<&'a str>,
    /// The TOTP secret the person just confirmed. It is sealed before it is written.
    pub totp_secret: &'a [u8],
}

/// A service account (task T620a): the identity of another program that posts into chat. It has no password and no
/// TOTP secret and none can be set, so it can never sign in. What it is admitted with is a device certificate, and its
/// devices' user is its address, `service::address(name)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServiceAccount {
    pub created_ms: u64,
    /// Removed for good: its devices are revoked, its invitations withdrawn, and its name stays taken.
    pub removed: bool,
    /// People may write to it directly (task T552).
    pub direct: bool,
    /// It may read rooms it is not in (task T554).
    pub looks: bool,
}

/// One device of a service: the invitation (by its bootstrap key) and the device.
pub struct ServiceEnrollment<'a> {
    pub bootstrap_pub: [u8; 32],
    pub device_name: &'a str,
    /// The exact leaf certificate (DER) the server will hand out once `enroll_service` returns `Ok`.
    pub certificate: &'a [u8],
    /// SHA-256 of the leaf's SubjectPublicKeyInfo.
    pub spki_sha256: [u8; 32],
    /// The device id already written into `certificate` (from `preview_service`), when the caller has one.
    pub expected_device_id: Option<u64>,
}

/// One activation: the invitation (by its bootstrap key), the device, and the counter of the confirmation code.
pub struct Activation<'a> {
    pub bootstrap_pub: [u8; 32],
    pub device_name: &'a str,
    /// The exact leaf certificate (DER) the server will hand out once this returns `Ok`. Its SHA-256 becomes the
    /// device's certificate fingerprint.
    pub certificate: &'a [u8],
    /// SHA-256 of the leaf's SubjectPublicKeyInfo: the device's stable identity across certificate renewals.
    pub spki_sha256: [u8; 32],
    /// What `crewcraft_totp::Totp::verify` returned for the confirmation code.
    pub counter: u64,
    /// `Some` for the person's first device; `None` adds a device to the existing person the invitation names, whose
    /// counter must then be newer than the last one accepted.
    pub first_device: Option<FirstDevice<'a>>,
    /// The device id written into the certificate (from `preview_activation`). Checked again inside the commit, so
    /// the certificate's claims and the durable id cannot disagree. `None` skips the check.
    pub expected_device_id: Option<u64>,
}

struct Person {
    password_phc: Option<String>,
    totp: Sealed,
    last_counter: u64,
}

/// What a caller may read about a person. Its `Debug` never prints the password verifier.
#[derive(Clone, PartialEq, Eq)]
pub struct PersonInfo {
    pub email: String,
    /// The PHC string with the `own` password source (for `crewcraft_accounts::password::verify`).
    pub password_phc: Option<String>,
    pub last_totp_counter: u64,
}

impl fmt::Debug for PersonInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PersonInfo")
            .field("email", &self.email)
            .field("own_password", &self.password_phc.is_some())
            .field("last_totp_counter", &self.last_totp_counter)
            .finish()
    }
}

pub struct AccountStore<L: AppendLog = AccountJournal> {
    log: L,
    key: ServiceKey,
    people: BTreeMap<String, Person>,
    invites: InviteBook,
    /// The link an organization's people join with (`joining`, task T637), also when it is over.
    pub(crate) joining: Option<JoiningLink>,
    devices: Devices,
    /// Device id by SPKI SHA-256, every device ever registered (revoked ones too).
    keys: BTreeMap<[u8; 32], u64>,
    /// The issued leaf certificate by device id: the newest one.
    certificates: BTreeMap<u64, Vec<u8>>,
    /// The certificate a device's last renewal came in on, good beside the newest until the device connects with the
    /// newest (task T242).
    previous: BTreeMap<u64, Vec<u8>>,
    /// Every service account ever made, by name; a removed one stays, so its name is never used again (task T620a).
    services: BTreeMap<String, ServiceAccount>,
    /// The people `expect_person` named who have no account yet.
    expected: std::collections::BTreeSet<String>,
    /// The people `set_moderator` made moderators.
    moderators: std::collections::BTreeSet<String>,
    /// Those who look after its people (task T572).
    administrators: std::collections::BTreeSet<String>,
    sessions: Sessions,
    /// The person each external `(issuer, subject)` signs in as, and the reverse (T611b).
    external: BTreeMap<(String, String), String>,
    bound: BTreeMap<String, (String, String)>,
    /// Each person's authorization record from an external authorizer (T611b).
    authorization: BTreeMap<String, crewcraft_authz::Record>,
    poisoned: bool,
    /// The last record given to the log was refused, whether or not the store may go on (T241).
    write_failed: bool,
}

impl<L: AppendLog> fmt::Debug for AccountStore<L> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AccountStore")
            .field("people", &self.people.len())
            .field("invites", &self.invites.len())
            .field("sessions", &self.sessions.len())
            .field("poisoned", &self.poisoned)
            .field("key", &self.key)
            .finish()
    }
}

impl AccountStore<AccountJournal> {
    /// Make a NEW store at `path` (setup only): the file must not exist; its first record pins the service key.
    pub fn create(path: &Path, key: ServiceKey) -> Result<Self, StoreError> {
        let journal = AccountJournal::create(path)?;
        let mut store = Self::empty(journal, key);
        let created = AccountOp::Created { format: FORMAT, key_id: store.key.id() };
        store.log.append(&encode_account_op(&created).map_err(StoreError::Codec)?).map_err(StoreError::Append)?;
        Ok(store)
    }

    /// Open an existing store. A missing or empty file is `NotInitialized` (ordinary start never creates one). Nothing on
    /// disk changes unless the key matches and every record replays; then an incomplete final frame is cut off.
    pub fn open(path: &Path, key: ServiceKey) -> Result<Self, StoreError> {
        let (journal, records) = match AccountJournal::open(path) {
            Err(OpenError::Missing) => return Err(StoreError::NotInitialized),
            other => other?,
        };
        let mut store = Self::from_records(journal, key, records)?;
        store.log.recover_tail()?;
        Ok(store)
    }

    /// The size in bytes the store's file has on disk while it is this store's (the health check compares, T241).
    pub fn journal_size(&self) -> u64 {
        self.log.size()
    }

    /// The store's open file (the health check compares it with the one at its path, T241).
    pub fn journal_metadata(&self) -> std::io::Result<std::fs::Metadata> {
        self.log.metadata()
    }
}

impl<L: AppendLog> AccountStore<L> {
    fn empty(log: L, key: ServiceKey) -> Self {
        AccountStore {
            log,
            key,
            people: BTreeMap::new(),
            invites: InviteBook::new(),
            joining: None,
            devices: Devices::new(),
            keys: BTreeMap::new(),
            certificates: BTreeMap::new(),
            previous: BTreeMap::new(),
            services: BTreeMap::new(),
            expected: std::collections::BTreeSet::new(),
            moderators: std::collections::BTreeSet::new(),
            administrators: std::collections::BTreeSet::new(),
            sessions: Sessions::new(),
            external: BTreeMap::new(),
            bound: BTreeMap::new(),
            authorization: BTreeMap::new(),
            poisoned: false,
            write_failed: false,
        }
    }

    /// Replay `records` (as the journal returned them). The first must be the `Created` record for this key.
    pub fn from_records(log: L, key: ServiceKey, records: Vec<Vec<u8>>) -> Result<Self, StoreError> {
        if records.is_empty() {
            return Err(StoreError::NotInitialized);
        }
        let mut store = Self::empty(log, key);
        for (index, bytes) in records.iter().enumerate() {
            let op = decode_account_op(bytes).map_err(|e| StoreError::Corrupt { record: index, cause: Box::new(StoreError::Codec(e)) })?;
            if index == 0 {
                match op {
                    AccountOp::Created { format, key_id } if format == FORMAT => {
                        if key_id != store.key.id() {
                            return Err(StoreError::WrongKey);
                        }
                        continue;
                    }
                    _ => return Err(StoreError::Corrupt { record: 0, cause: Box::new(StoreError::Codec(CodecError::BadKind(0))) }),
                }
            }
            match store.check(&op).and_then(|()| store.apply(&op)) {
                Ok(()) => {}
                Err(StoreError::WrongKey | StoreError::Seal(SealError::WrongKey)) => return Err(StoreError::WrongKey),
                Err(cause) => return Err(StoreError::Corrupt { record: index, cause: Box::new(cause) }),
            }
        }
        Ok(store)
    }

    /// False once a write's outcome on disk became unknown. Device admission and every established frame check this.
    pub fn healthy(&self) -> bool {
        !self.poisoned
    }

    /// Whether the store takes changes, as far as its last write shows: false when poisoned, and from a write the disk
    /// refused (which may be retried) until the next one succeeds. For the health check (T241); admission uses `healthy`.
    pub fn writable(&self) -> bool {
        !self.poisoned && !self.write_failed
    }

    /// Validate, append, apply. The caller gets `Ok` only once the record is durable and applied.
    pub(crate) fn commit(&mut self, op: AccountOp) -> Result<(), StoreError> {
        if self.poisoned {
            return Err(StoreError::Poisoned);
        }
        self.check(&op)?;
        let bytes = encode_account_op(&op).map_err(StoreError::Codec)?;
        let appended = self.log.append(&bytes);
        self.write_failed = appended.is_err();
        if let Err(e) = appended {
            if matches!(e, AppendError::Ambiguous(_)) {
                self.poisoned = true;
            }
            return Err(StoreError::Append(e));
        }
        if self.apply(&op).is_err() {
            self.poisoned = true;
            return Err(StoreError::Poisoned);
        }
        Ok(())
    }

    /// Whether `op` applies to the current state. Used both before journaling a change and while replaying one.
    fn check(&self, op: &AccountOp) -> Result<(), StoreError> {
        if let Some((activated, issuer, subject)) = op.split_external() {
            return self.check_external_activation(&activated, issuer, subject);
        }
        match op {
            // Handled above, through the `Activated` it contains.
            AccountOp::ActivatedExternal { .. } => Err(StoreError::BadField),
            AccountOp::ExternalBound { email, issuer, subject } => {
                canonical(email)?;
                field(issuer)?;
                field(subject)?;
                if !self.people.contains_key(email) {
                    return Err(StoreError::NoSuchPerson);
                }
                match self.external.get(&(issuer.clone(), subject.clone())) {
                    Some(owner) if owner != email => Err(StoreError::ExternalInUse),
                    _ => Ok(()),
                }
            }
            AccountOp::AuthorizationRecorded { email, .. } => {
                canonical(email)?;
                if self.people.contains_key(email) { Ok(()) } else { Err(StoreError::NoSuchPerson) }
            }
            AccountOp::Created { .. } => Err(StoreError::Codec(CodecError::BadKind(1))),
            AccountOp::InviteIssued { email, bootstrap_pub, expires_ms, now_ms } => {
                self.invitable(email)?;
                let invite = Invite { email: email.clone(), bootstrap_pub: *bootstrap_pub, expires_ms: *expires_ms };
                self.invites.check_issue(&invite, *now_ms).map_err(StoreError::Invite)
            }
            AccountOp::InviteRevoked { bootstrap_pub } => {
                // `pending` at time 0 finds every invitation held, live or not yet pruned.
                self.invites.pending(bootstrap_pub, 0).map(|_| ()).ok_or(StoreError::NoInvite)
            }
            AccountOp::Activated { bootstrap_pub, new_person, device_id, device_name, certificate, spki_sha256, counter, now_ms } => {
                if certificate.is_empty() || certificate.len() > MAX_CERT {
                    return Err(StoreError::BadField);
                }
                if self.keys.contains_key(spki_sha256) {
                    return Err(StoreError::KeyInUse);
                }
                let email = &self.invites.pending(bootstrap_pub, *now_ms).ok_or(StoreError::NoInvite)?.email;
                canonical(email)?;
                match (new_person, self.people.get(email)) {
                    (Some(_), Some(_)) => return Err(StoreError::PersonExists),
                    (None, None) => return Err(StoreError::NoSuchPerson),
                    (None, Some(person)) if *counter <= person.last_counter => return Err(StoreError::StaleCounter { last: person.last_counter }),
                    (Some(person), None) => {
                        if let Some(phc) = &person.password_phc {
                            field(phc)?;
                        }
                        // Authenticate the sealed secret now, so a record that would not open later is never accepted.
                        self.key.open(&person.totp, email.as_bytes()).map_err(StoreError::Seal)?;
                    }
                    _ => {}
                }
                let next = self.devices.check_enroll(email, device_name, &fingerprint(certificate), *now_ms).map_err(StoreError::Device)?;
                if next != *device_id {
                    return Err(StoreError::Device(DeviceError::NoSuchDevice));
                }
                Ok(())
            }
            AccountOp::TotpAccepted { email, counter } => {
                let person = self.people.get(email).ok_or(StoreError::NoSuchPerson)?;
                if *counter <= person.last_counter {
                    return Err(StoreError::StaleCounter { last: person.last_counter });
                }
                Ok(())
            }
            AccountOp::PasswordChanged { email, phc } => {
                field(phc)?;
                match self.people.get(email) {
                    None => Err(StoreError::NoSuchPerson),
                    Some(person) if person.password_phc.is_none() => Err(StoreError::NoOwnPassword),
                    Some(_) => Ok(()),
                }
            }
            AccountOp::DeviceRevoked { email, device_id } => self.live_device(email, *device_id).map(|_| ()),
            AccountOp::ServiceCreated { name, .. } => {
                if !service::valid_name(name) {
                    return Err(StoreError::BadField);
                }
                if self.services.contains_key(name) { Err(StoreError::ServiceExists) } else { Ok(()) }
            }
            AccountOp::ServiceRemoved { name } | AccountOp::ServiceDirect { name, .. } | AccountOp::ServiceLooks { name, .. } => {
                self.live_service(name)
            }
            AccountOp::Moderator { email, .. } | AccountOp::Administrator { email, .. } => {
                canonical(email)?;
                if self.people.contains_key(email) { Ok(()) } else { Err(StoreError::NoSuchPerson) }
            }
            AccountOp::PersonReset { email } => {
                canonical(email)?;
                if self.knows(email) || self.invites.holds_for(email) { Ok(()) } else { Err(StoreError::NoSuchPerson) }
            }
            AccountOp::Joining { link } => {
                if link.as_ref().is_none_or(JoiningLink::valid) {
                    Ok(())
                } else {
                    Err(StoreError::BadField)
                }
            }
            AccountOp::PersonExpected { email } => {
                canonical(email)?;
                if self.knows(email) { Err(StoreError::PersonExists) } else { Ok(()) }
            }
            AccountOp::ServiceEnrolled { bootstrap_pub, device_id, device_name, certificate, spki_sha256, now_ms } => {
                if certificate.is_empty() || certificate.len() > MAX_CERT {
                    return Err(StoreError::BadField);
                }
                if self.keys.contains_key(spki_sha256) {
                    return Err(StoreError::KeyInUse);
                }
                let address = service::address(&self.service_invited(bootstrap_pub, *now_ms)?);
                let next = self.devices.check_enroll(&address, device_name, &fingerprint(certificate), *now_ms).map_err(StoreError::Device)?;
                if next != *device_id {
                    return Err(StoreError::Device(DeviceError::NoSuchDevice));
                }
                Ok(())
            }
            AccountOp::RenewalSettled { email, device_id } => {
                self.live_device(email, *device_id)?;
                if self.previous.contains_key(device_id) { Ok(()) } else { Err(StoreError::NotActiveLeaf) }
            }
            AccountOp::DeviceRenewed { email, device_id, certificate, spki_sha256, kept, .. } => {
                if certificate.is_empty() || certificate.len() > MAX_CERT {
                    return Err(StoreError::BadField);
                }
                self.live_device(email, *device_id)?;
                if self.keys.get(spki_sha256) != Some(device_id) {
                    return Err(StoreError::NotThisKey);
                }
                if self.held(*device_id, kept).is_none() {
                    return Err(StoreError::NotActiveLeaf);
                }
                self.devices.check_renew(email, *device_id, &fingerprint(certificate), kept).map_err(StoreError::Device)
            }
            AccountOp::SessionCreated { token_sha256, email, device_id, .. } => {
                if !self.people.contains_key(email) {
                    return Err(StoreError::NoSuchPerson);
                }
                self.live_device(email, *device_id)?;
                if self.sessions.contains_hash(token_sha256) {
                    return Err(StoreError::Session);
                }
                Ok(())
            }
            AccountOp::SignedIn { email, device_id, counter, token_sha256, .. } => {
                let person = self.people.get(email).ok_or(StoreError::NoSuchPerson)?;
                if *counter <= person.last_counter {
                    return Err(StoreError::StaleCounter { last: person.last_counter });
                }
                self.live_device(email, *device_id)?;
                if self.sessions.contains_hash(token_sha256) {
                    return Err(StoreError::Session);
                }
                Ok(())
            }
            AccountOp::SessionRevoked { token_sha256 } => {
                if self.sessions.contains_hash(token_sha256) {
                    Ok(())
                } else {
                    Err(StoreError::Session)
                }
            }
        }
    }

    /// `ActivatedExternal` (T611i): everything `Activated` checks, and the binding. A new person is bound to a provider
    /// identity no one else holds and has no password; a person who already exists (another device) must already be
    /// bound to exactly that identity.
    fn check_external_activation(&self, activated: &AccountOp, issuer: &str, subject: &str) -> Result<(), StoreError> {
        field(issuer)?;
        field(subject)?;
        let AccountOp::Activated { bootstrap_pub, new_person, now_ms, .. } = activated else {
            return Err(StoreError::BadField);
        };
        if new_person.as_ref().is_some_and(|person| person.password_phc.is_some()) {
            return Err(StoreError::ExternalPassword);
        }
        self.check(activated)?;
        let email = &self.invites.pending(bootstrap_pub, *now_ms).ok_or(StoreError::NoInvite)?.email;
        let owner = self.external.get(&(issuer.to_string(), subject.to_string()));
        match new_person {
            Some(_) if owner.is_some() => Err(StoreError::ExternalInUse),
            Some(_) => Ok(()),
            None if self.external_of(email) == Some((issuer, subject)) => Ok(()),
            None => Err(StoreError::ExternalMismatch),
        }
    }

    /// Apply a checked op. An error here after `check` passed is a bug (the caller poisons the store).
    fn apply(&mut self, op: &AccountOp) -> Result<(), StoreError> {
        if let Some((activated, issuer, subject)) = op.split_external() {
            let AccountOp::Activated { bootstrap_pub, now_ms, .. } = &activated else {
                return Err(StoreError::BadField);
            };
            let email = self.invites.pending(bootstrap_pub, *now_ms).ok_or(StoreError::NoInvite)?.email.clone();
            self.apply(&activated)?;
            let bound = AccountOp::ExternalBound { email, issuer: issuer.to_string(), subject: subject.to_string() };
            return self.apply(&bound);
        }
        match op {
            AccountOp::ActivatedExternal { .. } => Err(StoreError::BadField),
            AccountOp::ExternalBound { email, issuer, subject } => {
                if let Some(old) = self.bound.remove(email) {
                    self.external.remove(&old);
                }
                self.external.insert((issuer.clone(), subject.clone()), email.clone());
                self.bound.insert(email.clone(), (issuer.clone(), subject.clone()));
                Ok(())
            }
            AccountOp::AuthorizationRecorded { email, record } => {
                self.authorization.insert(email.clone(), record.clone());
                Ok(())
            }
            AccountOp::Created { .. } => Err(StoreError::Codec(CodecError::BadKind(1))),
            AccountOp::InviteIssued { email, bootstrap_pub, expires_ms, now_ms } => self
                .invites
                .issue(Invite { email: email.clone(), bootstrap_pub: *bootstrap_pub, expires_ms: *expires_ms }, *now_ms)
                .map_err(StoreError::Invite),
            AccountOp::InviteRevoked { bootstrap_pub } => {
                self.invites.revoke(bootstrap_pub);
                Ok(())
            }
            AccountOp::Activated { bootstrap_pub, new_person, device_id, device_name, certificate, spki_sha256, counter, now_ms } => {
                let email = self.invites.redeem(bootstrap_pub, *now_ms).map_err(StoreError::Invite)?.email;
                let id = self.devices.enroll(&email, device_name, fingerprint(certificate), *now_ms).map_err(StoreError::Device)?;
                if id != *device_id {
                    return Err(StoreError::Device(DeviceError::NoSuchDevice));
                }
                self.keys.insert(*spki_sha256, id);
                self.certificates.insert(id, certificate.clone());
                match new_person {
                    Some(NewPerson { password_phc, totp }) => {
                        self.expected.remove(&email);
                        self.people.insert(email, Person { password_phc: password_phc.clone(), totp: totp.clone(), last_counter: *counter });
                    }
                    None => self.people.get_mut(&email).ok_or(StoreError::NoSuchPerson)?.last_counter = *counter,
                }
                Ok(())
            }
            AccountOp::TotpAccepted { email, counter } => {
                self.people.get_mut(email).ok_or(StoreError::NoSuchPerson)?.last_counter = *counter;
                Ok(())
            }
            AccountOp::PasswordChanged { email, phc } => {
                self.people.get_mut(email).ok_or(StoreError::NoSuchPerson)?.password_phc = Some(phc.clone());
                Ok(())
            }
            AccountOp::ServiceCreated { name, now_ms } => {
                self.services.insert(name.clone(), ServiceAccount { created_ms: *now_ms, removed: false, direct: false, looks: false });
                Ok(())
            }
            AccountOp::ServiceRemoved { name } => {
                self.services.get_mut(name).ok_or(StoreError::NoSuchService)?.removed = true;
                let address = service::address(name);
                self.devices.revoke_all(&address);
                self.invites.revoke_for(&address);
                Ok(())
            }
            AccountOp::ServiceLooks { name, on } => {
                self.services.get_mut(name).ok_or(StoreError::NoSuchService)?.looks = *on;
                Ok(())
            }
            AccountOp::ServiceDirect { name, on } => {
                self.services.get_mut(name).ok_or(StoreError::NoSuchService)?.direct = *on;
                Ok(())
            }
            AccountOp::Moderator { email, on } | AccountOp::Administrator { email, on } => {
                let role = if matches!(op, AccountOp::Moderator { .. }) { &mut self.moderators } else { &mut self.administrators };
                if *on {
                    role.insert(email.clone())
                } else {
                    role.remove(email)
                };
                Ok(())
            }
            AccountOp::Joining { link } => {
                self.joining = link.clone();
                Ok(())
            }
            AccountOp::PersonExpected { email } => {
                self.expected.insert(email.clone());
                Ok(())
            }
            AccountOp::PersonReset { email } => {
                self.people.remove(email);
                self.expected.remove(email);
                self.moderators.remove(email);
                self.administrators.remove(email);
                if let Some(identity) = self.bound.remove(email) {
                    self.external.remove(&identity);
                }
                self.devices.revoke_all(email);
                self.sessions.revoke_user(email);
                self.invites.revoke_for(email);
                Ok(())
            }
            AccountOp::ServiceEnrolled { bootstrap_pub, device_id, device_name, certificate, spki_sha256, now_ms } => {
                let address = self.invites.redeem(bootstrap_pub, *now_ms).map_err(StoreError::Invite)?.email;
                let id = self.devices.enroll(&address, device_name, fingerprint(certificate), *now_ms).map_err(StoreError::Device)?;
                if id != *device_id {
                    return Err(StoreError::Device(DeviceError::NoSuchDevice));
                }
                self.keys.insert(*spki_sha256, id);
                self.certificates.insert(id, certificate.clone());
                Ok(())
            }
            AccountOp::RenewalSettled { device_id, .. } => {
                self.devices.forget_previous(*device_id).map_err(StoreError::Device)?;
                self.previous.remove(device_id);
                Ok(())
            }
            AccountOp::DeviceRenewed { email, device_id, certificate, kept, now_ms, .. } => {
                let stays = self.held(*device_id, kept).ok_or(StoreError::NotActiveLeaf)?.to_vec();
                self.devices.renew(email, *device_id, fingerprint(certificate), *kept, *now_ms).map_err(StoreError::Device)?;
                self.previous.insert(*device_id, stays);
                self.certificates.insert(*device_id, certificate.clone());
                Ok(())
            }
            AccountOp::DeviceRevoked { email, device_id } => {
                self.devices.revoke(email, *device_id).map_err(StoreError::Device)?;
                // The device's sessions end with it, in the same record.
                self.sessions.revoke_device(email, &device_id.to_string());
                Ok(())
            }
            AccountOp::SessionCreated { token_sha256, email, device_id, created_ms } => {
                let session = Session { user: email.clone(), device: device_id.to_string(), created_ms: *created_ms, last_seen_ms: *created_ms };
                self.sessions.restore(*token_sha256, session);
                Ok(())
            }
            AccountOp::SessionRevoked { token_sha256 } => {
                self.sessions.revoke_hash(token_sha256);
                Ok(())
            }
            AccountOp::SignedIn { email, device_id, counter, token_sha256, created_ms } => {
                self.people.get_mut(email).ok_or(StoreError::NoSuchPerson)?.last_counter = *counter;
                let session = Session { user: email.clone(), device: device_id.to_string(), created_ms: *created_ms, last_seen_ms: *created_ms };
                self.sessions.restore(*token_sha256, session);
                Ok(())
            }
        }
    }

    /// Who an invitation may be for: a person, by canonical email, or a service that exists, by its address.
    fn invitable(&self, email: &str) -> Result<(), StoreError> {
        match service::name_of(email) {
            Some(name) => self.live_service(name),
            None => canonical(email),
        }
    }

    fn live_service(&self, name: &str) -> Result<(), StoreError> {
        match self.services.get(name) {
            Some(account) if !account.removed => Ok(()),
            _ => Err(StoreError::NoSuchService),
        }
    }

    /// The person the live invitation `bootstrap_pub` is for. A service's invitation is `NoInvite` here, as a person's
    /// is in `service_invited`: which of the two an invitation enrolls is decided by the stored invitation alone,
    /// never by what the device that redeems it asks for.
    fn person_invited(&self, bootstrap_pub: &[u8; 32], now_ms: u64) -> Result<String, StoreError> {
        let email = &self.invites.pending(bootstrap_pub, now_ms).ok_or(StoreError::NoInvite)?.email;
        if service::name_of(email).is_some() { Err(StoreError::NoInvite) } else { Ok(email.clone()) }
    }

    /// The name of the service the live invitation `bootstrap_pub` is for.
    fn service_invited(&self, bootstrap_pub: &[u8; 32], now_ms: u64) -> Result<String, StoreError> {
        let address = &self.invites.pending(bootstrap_pub, now_ms).ok_or(StoreError::NoInvite)?.email;
        let name = service::name_of(address).ok_or(StoreError::NoInvite)?;
        self.live_service(name)?;
        Ok(name.to_string())
    }

    fn live_device(&self, email: &str, device_id: u64) -> Result<Device, StoreError> {
        match self.devices.list(email).into_iter().find(|d| d.id == device_id) {
            Some(device) if !device.revoked => Ok(device),
            Some(_) => Err(StoreError::Device(DeviceError::Revoked)),
            None => Err(StoreError::Device(DeviceError::NoSuchDevice)),
        }
    }

    /// The certificate device `device_id` is admitted with whose SHA-256 is `leaf`: its newest, or the one its last
    /// renewal came in on.
    fn held(&self, device_id: u64, leaf: &[u8; 32]) -> Option<&[u8]> {
        [self.certificates.get(&device_id), self.previous.get(&device_id)]
            .into_iter()
            .flatten()
            .map(Vec::as_slice)
            .find(|held| fingerprint(held) == *leaf)
    }

    /// Record an invitation (only its bootstrap public key; `crewcraft_enroll` derives it from the code). The email must
    /// already be canonical. For a service (task T620a) it is the service's address, `service::address(name)`, and the
    /// invitation then enrolls a device of that service (`enroll_service`), never a person's.
    pub fn issue_invite(&mut self, invite: Invite, now_ms: u64) -> Result<(), StoreError> {
        self.commit(AccountOp::InviteIssued { email: invite.email, bootstrap_pub: invite.bootstrap_pub, expires_ms: invite.expires_ms, now_ms })
    }

    /// Withdraw an invitation; `Ok(false)` (and nothing written) when there is none.
    pub fn revoke_invite(&mut self, bootstrap_pub: &[u8; 32]) -> Result<bool, StoreError> {
        if self.poisoned {
            return Err(StoreError::Poisoned);
        }
        if self.invites.pending(bootstrap_pub, 0).is_none() {
            return Ok(false);
        }
        self.commit(AccountOp::InviteRevoked { bootstrap_pub: *bootstrap_pub }).map(|()| true)
    }

    /// Whether a live invitation has this bootstrap key (the bootstrap TLS verifier asks this). False when poisoned.
    pub fn is_invite_pending(&self, bootstrap_pub: &[u8; 32], now_ms: u64) -> bool {
        !self.poisoned && self.invites.is_pending(bootstrap_pub, now_ms)
    }

    /// Commit an activation as ONE record and return the new device id. The person is the invitation's email: the
    /// client cannot choose it. Only after `Ok` may the server answer the client with success (or its certificate).
    pub fn activate(&mut self, activation: Activation<'_>, now_ms: u64) -> Result<u64, StoreError> {
        self.activate_with(activation, None, now_ms)
    }

    /// `activate` through an external provider (T611i): the activation and the person's binding to `(issuer, subject)`
    /// in ONE record. A first device makes a person with no password (`first_device.password_phc` must be `None`;
    /// `ExternalPassword` otherwise) bound to an identity no one holds (`ExternalInUse`); another device needs the
    /// person to be bound to exactly this identity already (`ExternalMismatch`). Check the ID token before calling.
    /// No authenticator code comes with another device, so a counter that is not newer than the person's last one is
    /// recorded as the one after it.
    pub fn activate_external(&mut self, activation: Activation<'_>, issuer: &str, subject: &str, now_ms: u64) -> Result<u64, StoreError> {
        self.activate_with(activation, Some((issuer, subject)), now_ms)
    }

    fn activate_with(&mut self, activation: Activation<'_>, external: Option<(&str, &str)>, now_ms: u64) -> Result<u64, StoreError> {
        if self.poisoned {
            return Err(StoreError::Poisoned);
        }
        let email = self.person_invited(&activation.bootstrap_pub, now_ms)?;
        let new_person = match activation.first_device {
            None => None,
            Some(first) => Some(NewPerson {
                password_phc: first.password_phc.map(str::to_string),
                totp: self.key.seal(first.totp_secret, email.as_bytes()).map_err(StoreError::Seal)?,
            }),
        };
        let device_id =
            self.devices.check_enroll(&email, activation.device_name, &fingerprint(activation.certificate), now_ms).map_err(StoreError::Device)?;
        if let Some(expected) = activation.expected_device_id
            && expected != device_id
        {
            return Err(StoreError::DeviceIdMoved { expected, next: device_id });
        }
        let (bootstrap_pub, device_name, certificate) =
            (activation.bootstrap_pub, activation.device_name.trim().to_string(), activation.certificate.to_vec());
        let (spki_sha256, mut counter) = (activation.spki_sha256, activation.counter);
        let another_device = new_person.is_none();
        if external.is_some()
            && let (None, Some(person)) = (&new_person, self.people.get(&email))
        {
            counter = counter.max(person.last_counter.saturating_add(1));
        }
        let op = match external {
            None => AccountOp::Activated { bootstrap_pub, new_person, device_id, device_name, certificate, spki_sha256, counter, now_ms },
            Some((issuer, subject)) => AccountOp::ActivatedExternal {
                bootstrap_pub,
                new_person,
                device_id,
                device_name,
                certificate,
                spki_sha256,
                counter,
                now_ms,
                issuer: issuer.to_string(),
                subject: subject.to_string(),
            },
        };
        if another_device {
            // Their other devices are asked again (docs/SPEC.md section 2, task T630). That comes first: no device is ever
            // added without it. Should adding it fail after all, they only signed out for nothing.
            self.check(&op)?;
            for device in self.own_devices(&email, now_ms) {
                self.sign_out_device(&email, device.number, now_ms)?;
            }
        }
        self.commit(op)?;
        Ok(device_id)
    }

    /// Save a sign-in's accepted TOTP counter. Call it after the code verified and BEFORE issuing a session: the same
    /// or an older counter is refused, also after a restart.
    pub fn accept_totp(&mut self, email: &str, counter: u64) -> Result<(), StoreError> {
        self.commit(AccountOp::TotpAccepted { email: email.to_string(), counter })
    }

    /// Replace the stored password verifier (for example after `password::needs_rehash`).
    pub fn set_password(&mut self, email: &str, phc: &str) -> Result<(), StoreError> {
        self.commit(AccountOp::PasswordChanged { email: email.to_string(), phc: phc.to_string() })
    }

    /// Revoke one of `email`'s devices and every session on it, in one record; `Ok(false)` (and nothing written) when
    /// it was already revoked. A revoked device stays revoked, and its key and certificate banned, after a restart.
    pub fn revoke_device(&mut self, email: &str, device_id: u64) -> Result<bool, StoreError> {
        if self.poisoned {
            return Err(StoreError::Poisoned);
        }
        match self.devices.list(email).iter().find(|d| d.id == device_id) {
            Some(device) if device.revoked => Ok(false),
            _ => self.commit(AccountOp::DeviceRevoked { email: email.to_string(), device_id }).map(|()| true),
        }
    }

    /// The devices of `email` that can still connect at `now_ms`, for the person themself (task T469). `this` is left to
    /// the caller, which knows who asks.
    pub fn own_devices(&self, email: &str, now_ms: u64) -> Vec<OwnDevice> {
        let usable = self.devices.list(email).into_iter().filter(|device| device.can_connect(now_ms));
        usable
            .map(|device| {
                let sessions = self.sessions.on_device(email, &device.id.to_string());
                // A connection may last for days: its session was used since the device connected.
                let used = sessions.iter().map(|(_, session)| session.last_seen_ms).max().unwrap_or(0);
                OwnDevice {
                    number: device.id,
                    this: false,
                    signed_in: sessions.iter().any(|(_, session)| now_ms.saturating_sub(session.created_ms) < ABSOLUTE_MS),
                    added_ms: device.enrolled_ms,
                    seen_ms: used.max(device.last_seen_ms).max(device.certificate_ms),
                    name: device.name,
                }
            })
            .collect()
    }

    /// End every session on a live device of `email` (task T469), one record for each. `Ok(false)` when it was signed out
    /// at `now_ms` already.
    pub fn sign_out_device(&mut self, email: &str, device_id: u64, now_ms: u64) -> Result<bool, StoreError> {
        if self.poisoned {
            return Err(StoreError::Poisoned);
        }
        self.live_device(email, device_id)?;
        let sessions = self.sessions.on_device(email, &device_id.to_string());
        let signed_in = sessions.iter().any(|(_, session)| now_ms.saturating_sub(session.created_ms) < ABSOLUTE_MS);
        let hashes: Vec<_> = sessions.into_iter().map(|(hash, _)| hash).collect();
        for token_sha256 in hashes {
            self.commit(AccountOp::SessionRevoked { token_sha256 })?;
        }
        Ok(signed_in)
    }

    /// Name somebody who is to come (task T497): from now on others can write to them and put them in rooms, and what they
    /// find when they enroll with their first invitation is all there. `Ok(false)` when they were named already,
    /// `PersonExists` when they have an account.
    pub fn expect_person(&mut self, email: &str) -> Result<bool, StoreError> {
        if self.expects(email) {
            return Ok(false);
        }
        self.commit(AccountOp::PersonExpected { email: email.to_string() }).map(|()| true)
    }

    /// Whether the person was named with `expect_person` and has no account yet.
    pub fn expects(&self, email: &str) -> bool {
        !self.poisoned && self.expected.contains(email)
    }

    /// Those people, by address.
    pub fn expected(&self) -> impl Iterator<Item = &str> {
        self.expected.iter().filter(|_| !self.poisoned).map(String::as_str)
    }

    /// Whether the person has an account, or was named as one to come.
    pub fn knows(&self, email: &str) -> bool {
        !self.poisoned && (self.people.contains_key(email) || self.expected.contains(email))
    }

    /// Make a person a moderator of the server, or no longer (task T486). `Ok(false)` when they were that already.
    pub fn set_moderator(&mut self, email: &str, on: bool) -> Result<bool, StoreError> {
        let changes = on != self.moderators.contains(email);
        if changes || !self.people.contains_key(email) {
            self.commit(AccountOp::Moderator { email: email.to_string(), on })?;
        }
        Ok(changes)
    }

    /// Whether the person is a moderator (task T486). For somebody whose access an `authorizer` decides, it decides this too,
    /// with the capability "moderate"; for everybody else `set_moderator` does.
    pub fn moderates(&self, email: &str, authorizer: bool) -> bool {
        self.has_role(email, authorizer, crewcraft_authz::Capability::Moderate, &self.moderators)
    }

    /// Make a person an administrator of the server, or no longer (task T572). `Ok(false)` when they were that already.
    pub fn set_administrator(&mut self, email: &str, on: bool) -> Result<bool, StoreError> {
        let changes = on != self.administrators.contains(email);
        if changes || !self.people.contains_key(email) {
            self.commit(AccountOp::Administrator { email: email.to_string(), on })?;
        }
        Ok(changes)
    }

    /// Whether the person is an administrator (task T572), decided as `moderates` is, with the capability "administer".
    pub fn administers(&self, email: &str, authorizer: bool) -> bool {
        self.has_role(email, authorizer, crewcraft_authz::Capability::Administer, &self.administrators)
    }

    fn has_role(&self, email: &str, authorizer: bool, needs: crewcraft_authz::Capability, named: &std::collections::BTreeSet<String>) -> bool {
        if !self.can_take_part(email, authorizer) {
            return false;
        }
        if authorizer && self.bound.contains_key(email) {
            let grant = self.authorization.get(email).and_then(|record| record.grant.as_ref());
            return grant.is_some_and(|grant| grant.capabilities.has(needs));
        }
        named.contains(email)
    }

    /// Whether an invitation for the person was not used yet.
    pub fn invited(&self, email: &str) -> bool {
        !self.poisoned && self.invites.holds_for(email)
    }

    /// The addresses such invitations are for, services among them.
    pub fn all_invited(&self) -> impl Iterator<Item = &str> {
        self.invites.addresses().filter(|_| !self.poisoned)
    }

    /// Let a person start over (task T468), in one record: their password, authenticator and binding to an external
    /// provider are forgotten, all their devices are revoked, their sessions end and their unused invitation is
    /// withdrawn. The next invitation for the address enrolls them like someone new. Somebody only named as one to come
    /// (`expect_person`) is named no more. What they wrote and the rooms they are in are not here and stay. An authorizer's last answer about them stays too: a new account does not undo a
    /// refusal. Returns how many devices stopped working. `NoSuchPerson` when there is neither an account nor an
    /// invitation, `NotCanonical` for a service's address.
    pub fn reset_person(&mut self, email: &str) -> Result<usize, StoreError> {
        let live = self.devices.list(email).iter().filter(|device| !device.revoked).count();
        self.commit(AccountOp::PersonReset { email: email.to_string() }).map(|()| live)
    }

    /// What an activation of this invitation would assign: the canonical email from the STORED invitation and the next
    /// device id. Issue the certificate with exactly these claims, then pass the id as `expected_device_id`.
    pub fn preview_activation(&self, bootstrap_pub: &[u8; 32], now_ms: u64) -> Result<(String, u64), StoreError> {
        if self.poisoned {
            return Err(StoreError::Poisoned);
        }
        let email = self.person_invited(bootstrap_pub, now_ms)?;
        Ok((email, self.devices.next_id()))
    }

    /// Make the service account `name` (task T620a). `BadField` for a name `service::valid_name` refuses,
    /// `ServiceExists` for one that was ever used.
    pub fn create_service(&mut self, name: &str, now_ms: u64) -> Result<(), StoreError> {
        self.commit(AccountOp::ServiceCreated { name: name.to_string(), now_ms })
    }

    /// Remove a service for good: every device of it is revoked and every invitation for it withdrawn, in the same
    /// record. `NoSuchService` when there is none or it is already removed.
    pub fn remove_service(&mut self, name: &str) -> Result<(), StoreError> {
        self.commit(AccountOp::ServiceRemoved { name: name.to_string() })
    }

    /// Let people write to the service `name` directly, or no longer (task T552). `Ok(false)` when it was so already.
    pub fn set_service_direct(&mut self, name: &str, on: bool) -> Result<bool, StoreError> {
        self.live_service(name)?;
        let changes = self.services.get(name).is_some_and(|account| account.direct != on);
        if changes {
            self.commit(AccountOp::ServiceDirect { name: name.to_string(), on })?;
        }
        Ok(changes)
    }

    /// Let the service `name` read rooms it is not in, or no longer (task T554). `Ok(false)` when it was so already.
    pub fn set_service_looks(&mut self, name: &str, on: bool) -> Result<bool, StoreError> {
        self.live_service(name)?;
        let changes = self.services.get(name).is_some_and(|account| account.looks != on);
        if changes {
            self.commit(AccountOp::ServiceLooks { name: name.to_string(), on })?;
        }
        Ok(changes)
    }

    /// Whether `address` is a service that may read rooms it is not in (task T554).
    pub fn service_looks(&self, address: &str) -> bool {
        let account = service::name_of(address).and_then(|name| self.services.get(name));
        !self.poisoned && account.is_some_and(|account| account.looks && !account.removed)
    }

    /// Whether any service may (task T554).
    pub fn any_service_looks(&self) -> bool {
        self.services.values().any(|account| account.looks && !account.removed)
    }

    /// Whether `address` is a service people may write to directly (task T552).
    pub fn takes_messages(&self, address: &str) -> bool {
        let account = service::name_of(address).and_then(|name| self.services.get(name));
        !self.poisoned && account.is_some_and(|account| account.direct && !account.removed)
    }

    /// The service account `name`, removed or not.
    pub fn service(&self, name: &str) -> Option<ServiceAccount> {
        self.services.get(name).copied()
    }

    /// Every service account ever made, by name.
    pub fn services(&self) -> Vec<(String, ServiceAccount)> {
        self.services.iter().map(|(name, account)| (name.clone(), *account)).collect()
    }

    /// For the enrollment of a service's device: the service the live invitation is for and the device id the next
    /// enrollment gets. `NoInvite` for a person's invitation.
    pub fn preview_service(&self, bootstrap_pub: &[u8; 32], now_ms: u64) -> Result<(String, u64), StoreError> {
        if self.poisoned {
            return Err(StoreError::Poisoned);
        }
        Ok((self.service_invited(bootstrap_pub, now_ms)?, self.devices.next_id()))
    }

    /// Enroll a device of the service the invitation is for, in ONE record: the invitation is used up and the device,
    /// its certificate and its key are registered. Returns the device id. Refused, with nothing written, as an
    /// activation is, and with `NoInvite` for a person's invitation.
    pub fn enroll_service(&mut self, enrollment: ServiceEnrollment<'_>, now_ms: u64) -> Result<u64, StoreError> {
        if self.poisoned {
            return Err(StoreError::Poisoned);
        }
        let address = service::address(&self.service_invited(&enrollment.bootstrap_pub, now_ms)?);
        let device_id =
            self.devices.check_enroll(&address, enrollment.device_name, &fingerprint(enrollment.certificate), now_ms).map_err(StoreError::Device)?;
        if let Some(expected) = enrollment.expected_device_id
            && expected != device_id
        {
            return Err(StoreError::DeviceIdMoved { expected, next: device_id });
        }
        self.commit(AccountOp::ServiceEnrolled {
            bootstrap_pub: enrollment.bootstrap_pub,
            device_id,
            device_name: enrollment.device_name.trim().to_string(),
            certificate: enrollment.certificate.to_vec(),
            spki_sha256: enrollment.spki_sha256,
            now_ms,
        })?;
        Ok(device_id)
    }

    /// A normal sign-in, after the password and code verified: saves the code's counter AND starts the session in ONE
    /// record, and returns the token. The counter must be newer than the last accepted one, which after activation is
    /// the setup code's, so the first sign-in needs a fresh time step. Only the token's SHA-256 is journaled.
    pub fn sign_in(&mut self, random: [u8; 32], email: &str, device_id: u64, counter: u64, now_ms: u64) -> Result<String, StoreError> {
        let token = token_for(random);
        self.commit(AccountOp::SignedIn { email: email.to_string(), device_id, counter, token_sha256: token_hash(&token), created_ms: now_ms })?;
        Ok(token)
    }

    /// Start a session for `email` on its live device `device_id` from 32 bytes the caller drew from the OS RNG; returns
    /// the token for the client. Only the token's SHA-256 is journaled and kept. Call after `accept_totp`.
    pub fn create_session(&mut self, random: [u8; 32], email: &str, device_id: u64, now_ms: u64) -> Result<String, StoreError> {
        let token = token_for(random);
        self.commit(AccountOp::SessionCreated { token_sha256: token_hash(&token), email: email.to_string(), device_id, created_ms: now_ms })?;
        Ok(token)
    }

    /// Continue a session by its bearer token on a connection whose verified client certificate has `fingerprint`: the
    /// device must be live and the session must belong to that same device and canonical account (T148). `None` when
    /// poisoned, when the device is revoked or unknown, or when the session is unknown, expired or someone else's.
    /// Restored sessions count their idle time from creation, so a restart ends sessions idle since then.
    pub fn continue_session(&mut self, token: &str, fingerprint: &[u8; 32], now_ms: u64) -> Option<Session> {
        let device = self.authenticate(fingerprint, now_ms).ok()?;
        self.sessions.validate_hash_for(&token_hash(token), &device.user, &device.id.to_string(), now_ms)
    }

    /// Continue a session by the SHA-256 of its token, for a stream that dropped the bearer secret after sign-in and
    /// kept only the digest and the captured leaf. `None` when poisoned, when the leaf is not a live device's exact
    /// active certificate (revoked, unknown or replaced), or when the session is unknown, expired, or belongs to another
    /// person or device (T148). Each success refreshes the session's idle clock (in memory only; restored sessions count
    /// idle time from creation). The leaf's own validity dates are NOT checked here: the TLS verifier checks them at
    /// the handshake, and a long-lived stream must re-check expiry itself.
    pub fn continue_session_by_hash(&mut self, token_sha256: &[u8; 32], leaf_der: &[u8], now_ms: u64) -> Option<Session> {
        let device = self.admit(leaf_der, now_ms).ok()?;
        self.sessions.validate_hash_for(token_sha256, &device.user, &device.id.to_string(), now_ms)
    }

    /// Resume a session by the SHA-256 of its token on a new connection (task T240): the leaf must be the live device's
    /// exact active certificate and the session that device's, as in `continue_session_by_hash`, and the session lives
    /// for `ABSOLUTE_MS` from its creation however long it was idle. `None` otherwise, or when poisoned.
    pub fn resume_session_by_hash(&mut self, token_sha256: &[u8; 32], leaf_der: &[u8], now_ms: u64) -> Option<Session> {
        let device = self.admit(leaf_der, now_ms).ok()?;
        self.sessions.resume_hash_for(token_sha256, &device.user, &device.id.to_string(), now_ms)
    }

    /// End a session by the SHA-256 of its token, asked over the connection of the device it belongs to (task T240).
    /// `Ok(false)` (and nothing written) when the leaf is not a live device, or the session is unknown or another
    /// device's.
    pub fn end_session_by_hash(&mut self, token_sha256: &[u8; 32], leaf_der: &[u8], now_ms: u64) -> Result<bool, StoreError> {
        if self.poisoned {
            return Err(StoreError::Poisoned);
        }
        let Ok(device) = self.admit(leaf_der, now_ms) else {
            return Ok(false);
        };
        if !self.sessions.owned_by(token_sha256, &device.user, &device.id.to_string()) {
            return Ok(false);
        }
        self.commit(AccountOp::SessionRevoked { token_sha256: *token_sha256 }).map(|()| true)
    }

    /// End one session; `Ok(false)` (and nothing written) when the token is unknown.
    pub fn revoke_session(&mut self, token: &str) -> Result<bool, StoreError> {
        let hash = token_hash(token);
        if self.poisoned {
            return Err(StoreError::Poisoned);
        }
        if !self.sessions.contains_hash(&hash) {
            return Ok(false);
        }
        self.commit(AccountOp::SessionRevoked { token_sha256: hash }).map(|()| true)
    }

    /// The hex SHA-256 of every session token held (lets a test prove no raw token is kept).
    pub fn session_hashes(&self) -> Vec<String> {
        self.sessions.stored_keys()
    }

    /// Bind `email`'s person to an external provider's `(issuer, subject)` (T611b): from then on, an ID token for that
    /// subject signs in as this person. Re-binding replaces the earlier binding; a subject bound to another person is
    /// `ExternalInUse`.
    pub fn bind_external(&mut self, email: &str, issuer: &str, subject: &str) -> Result<(), StoreError> {
        self.commit(AccountOp::ExternalBound { email: email.to_string(), issuer: issuer.to_string(), subject: subject.to_string() })
    }

    /// The person an external `(issuer, subject)` is bound to.
    pub fn person_for_external(&self, issuer: &str, subject: &str) -> Option<&str> {
        self.external.get(&(issuer.to_string(), subject.to_string())).map(String::as_str)
    }

    /// The external `(issuer, subject)` a person is bound to.
    pub fn external_of(&self, email: &str) -> Option<(&str, &str)> {
        self.bound.get(email).map(|(issuer, subject)| (issuer.as_str(), subject.as_str()))
    }

    /// The person's last stored authorization record (T611b).
    pub fn authorization(&self, email: &str) -> Option<&crewcraft_authz::Record> {
        self.authorization.get(email)
    }

    /// Every address with an account, in order; none while the store is poisoned (T317).
    pub fn emails(&self) -> impl Iterator<Item = &str> {
        self.people.keys().filter(|_| !self.poisoned).map(String::as_str)
    }

    /// Whether the person with this address has an account they can still use (T317): a device that is not revoked and,
    /// on a server with an `authorizer`, no refusal from it. One it has not been asked about lately still counts.
    pub fn can_take_part(&self, email: &str, authorizer: bool) -> bool {
        let refused = authorizer
            && self.authorization.get(email).is_some_and(|record| {
                record.denied_revision.is_some()
                    || record.grant.as_ref().is_some_and(|grant| !grant.capabilities.has(crewcraft_authz::Capability::Use))
            });
        !self.poisoned && !refused && self.people.contains_key(email) && self.devices.list(email).iter().any(|device| !device.revoked)
    }

    pub fn person(&self, email: &str) -> Option<PersonInfo> {
        if self.poisoned {
            return None;
        }
        self.people.get(email).map(|p| PersonInfo {
            email: email.to_string(),
            password_phc: p.password_phc.clone(),
            last_totp_counter: p.last_counter,
        })
    }

    /// The person's TOTP secret, opened with the service key, for verifying a code.
    pub fn totp_secret(&self, email: &str) -> Result<Zeroizing<Vec<u8>>, StoreError> {
        if self.poisoned {
            return Err(StoreError::Poisoned);
        }
        let person = self.people.get(email).ok_or(StoreError::NoSuchPerson)?;
        self.key.open(&person.totp, email.as_bytes()).map_err(StoreError::Seal)
    }

    /// Device admission by the presented leaf: the device must be live and `leaf_der` byte-equal to a stored active
    /// certificate of it: its newest, or until `settle_renewal` the one its last renewal came in on (task T242). Use this on every admission;
    /// `device.user` is the canonical person (for throttling and session frames).
    pub fn admit(&mut self, leaf_der: &[u8], now_ms: u64) -> Result<Device, StoreError> {
        let device = self.authenticate(&fingerprint(leaf_der), now_ms)?;
        match self.held(device.id, &fingerprint(leaf_der)) {
            Some(active) if active == leaf_der => Ok(device),
            _ => Err(StoreError::NotActiveLeaf),
        }
    }

    /// The device a new certificate for the one that presented `leaf_der` must name (task T242). Refuses as `admit`
    /// does, and with `RenewedTooSoon` while the device's newest certificate is younger than `RENEWAL_REST_MS`.
    pub fn renewal_claims(&mut self, leaf_der: &[u8], now_ms: u64) -> Result<Device, StoreError> {
        let device = self.admit(leaf_der, now_ms)?;
        if now_ms.saturating_sub(device.certificate_ms) < RENEWAL_REST_MS {
            return Err(StoreError::RenewedTooSoon);
        }
        Ok(device)
    }

    /// Record `certificate` (for the key `spki_sha256`, which must be the device's own) as the newest of the device that presented
    /// `leaf_der`, in one record (task T242). Both are admitted from then on, and no other certificate of the device,
    /// until the device connects with the new one (`settle_renewal`). Give the device the certificate only after this
    /// returned `Ok`.
    pub fn renew_device(&mut self, leaf_der: &[u8], certificate: &[u8], spki_sha256: [u8; 32], now_ms: u64) -> Result<(), StoreError> {
        let device = self.renewal_claims(leaf_der, now_ms)?;
        self.commit(AccountOp::DeviceRenewed {
            email: device.user,
            device_id: device.id,
            certificate: certificate.to_vec(),
            spki_sha256,
            kept: fingerprint(leaf_der),
            now_ms,
        })
    }

    /// The device connected with `leaf_der`. If that is its newest certificate and the one its last renewal came in on
    /// is still admitted, stop admitting that one, in one record (task T242): a device has one certificate again once
    /// it has shown that the new one reached it. Otherwise nothing is written.
    pub fn settle_renewal(&mut self, leaf_der: &[u8], now_ms: u64) -> Result<(), StoreError> {
        let device = self.admit(leaf_der, now_ms)?;
        let newest = self.certificates.get(&device.id).is_some_and(|newest| newest.as_slice() == leaf_der);
        if !newest || !self.previous.contains_key(&device.id) {
            return Ok(());
        }
        self.commit(AccountOp::RenewalSettled { email: device.user, device_id: device.id })
    }

    /// Device admission: the live device for a certificate fingerprint (its last-seen time is kept in memory only).
    pub fn authenticate(&mut self, fingerprint: &[u8; 32], now_ms: u64) -> Result<Device, StoreError> {
        if self.poisoned {
            return Err(StoreError::Poisoned);
        }
        self.devices.authenticate(fingerprint, now_ms).map_err(StoreError::Device)
    }

    /// The exact leaf certificate issued to a device (to hand out after `activate`, or to compare on reconnect).
    pub fn device_certificate(&self, device_id: u64) -> Option<&[u8]> {
        self.certificates.get(&device_id).map(Vec::as_slice)
    }

    /// The device registered with this key, live or revoked (renewal and revocation look it up by key).
    pub fn device_by_key(&self, spki_sha256: &[u8; 32]) -> Option<u64> {
        self.keys.get(spki_sha256).copied()
    }

    /// The person's devices, live and revoked.
    pub fn devices_of(&self, email: &str) -> Vec<Device> {
        self.devices.list(email)
    }
}

/// The device's certificate fingerprint: SHA-256 of the leaf DER (what `devices` and the TLS layer compare).
pub fn fingerprint(certificate: &[u8]) -> [u8; 32] {
    Sha256::digest(certificate).into()
}

fn field(s: &str) -> Result<(), StoreError> {
    if s.is_empty() || s.len() > MAX_STR { Err(StoreError::BadField) } else { Ok(()) }
}

/// The store's account identity: exactly the `normalize_email` form, never a variant of it.
fn canonical(email: &str) -> Result<(), StoreError> {
    field(email)?;
    match normalize_email(email) {
        Ok(normal) if normal == email => Ok(()),
        _ => Err(StoreError::NotCanonical),
    }
}

/// The account store keeps authorization records for the authorizer rules (`crewcraft_authz`, T611b). `commit` returns
/// only once the record is on disk and applied (the store's validate, append, apply order); `read_back` reads the
/// applied state, and refuses while the store is poisoned, so `commit_decision` grants nothing after an unknown write.
impl<L: AppendLog> crewcraft_authz::Ledger for AccountStore<L> {
    type Error = StoreError;

    fn commit(&mut self, identity: &str, record: &crewcraft_authz::Record) -> Result<(), StoreError> {
        AccountStore::commit(self, AccountOp::AuthorizationRecorded { email: identity.to_string(), record: record.clone() })
    }

    fn read_back(&self, identity: &str) -> Result<Option<crewcraft_authz::Record>, StoreError> {
        if self.poisoned {
            return Err(StoreError::Poisoned);
        }
        Ok(self.authorization.get(identity).cloned())
    }
}
