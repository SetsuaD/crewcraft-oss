//! The server side of the bootstrap connection (docs/SECURITY-DESIGN.md section 3): the two calls a device holding a live
//! invitation may make, `Redeem` and `ConfirmTotp`, and nothing else.
//!
//! Owns: the per-connection state machine that turns the two requests into a staged device, the first TOTP check and one
//! durable activation, and the order in which things happen. Holds no sockets, no TLS and no storage format: bytes come in
//! through `BootstrapConnection::receive`, every decision about who may enroll comes from `Services` (in production the
//! durable `AccountStore`, `StoreServices`), and certificates come from `crewcraft-pki`. Called by: the listener, for a peer
//! admitted as `crewcraft_admission::Class::Bootstrap`.
//!
//! The order is the point:
//! 1. `Redeem` re-checks that the invitation is live, takes the cheap checks, then `Staging::begin` (the per-source and
//!    server-wide limits) and only then the Argon2 password hash. The hash can run with no lock held: `receive_step` stops
//!    at `NeedsHash` and `finish_hash` resumes (`receive_shared` is that loop for a shared enroller). It answers `Setup` with the authenticator URI and
//!    NOTHING ELSE: no certificate exists yet.
//! 2. `ConfirmTotp` must arrive on the same connection and the same staged attempt. The invitation is re-checked against
//!    the store immediately before it is used. After the code is accepted, the leaf is built with the device id the store
//!    will allocate, and ONE `Services::activate` commits invitation, person, password, device, exact leaf, key identity
//!    and the first TOTP counter together. Only when it returns `Ok` is the leaf sent as `Activated`.
//! 3. Recovery policy. A refusal found before anything was written (invitation gone, key reused, person exists, ...) is an
//!    error reply and a closed connection with nothing durable changed. A device id that moved is retried once with the
//!    new id. Any ambiguous failure poisons the `Enroller`: the activation may be durable with a leaf nobody received, the
//!    invitation is then consumed and the key identity is registered for good, so the recovery is an administrator
//!    revoking that device and issuing a new invitation, and the person generating a NEW device key. A retry on a new
//!    connection cannot succeed (the bootstrap key is no longer live).
//!
//! The setup code that activated the device counts as spent: its counter is the account's last accepted counter, so the
//! first normal sign-in needs a code from a later time step.
//!
//! Someone who has an account gets another device with a new invitation (task T418b). `Redeem` then carries the password
//! they have. It is checked against the stored hash, also with no lock held, and answered `ExistingAccount` whether it
//! matched or not. `ConfirmTotp` carries a code of the authenticator they have. Only both together, under the same limit
//! on wrong tries as sign-in (`Services::may_try`, `confirm_person`), commit the device, and the same record uses up the
//! code. Anything else closes with `ERR_NOT_CONFIRMED` and nothing durable; the invitation stays live.
//!
//! Any other message, an out-of-order one, a malformed frame, or a peer whose invitation is no longer live is closed
//! without a reply. Sign-in and chat requests cannot even be decoded here (the tags are disjoint).
//!
//! Enrolling through the server's identity provider (task T611i, SECURITY-DESIGN.md section 9) replaces the password
//! and the authenticator on a server that has one (`Enroller::with_external`), and only there: such a server refuses
//! `Redeem` with `ERR_WRONG_PATH`, and any other server refuses `RedeemExternal` the same way.
//! 1. `RedeemExternal` takes the same checks and limits as `Redeem` and stages the device, then asks the provider to
//!    begin (`ExternalEnrollment::begin`: a nonce bound to this bootstrap key) and answers `ExternalStart`.
//! 2. `ConfirmExternal`, on the same connection and attempt, takes the limits, then has the provider exchange the code
//!    and verify the ID token (`ExternalEnrollment::verify`). The token's email must be the invitation's. Then ONE
//!    `Services::activate` commits the activation with the binding (`ActivationRecord::external`) and only then is the
//!    leaf sent. Someone who is enrolled gets another device the same way, with a new invitation (task T418a): the
//!    provider identity must be the one they are bound to. A refused check closes with `ERR_EXTERNAL_REFUSED` and
//!    nothing durable; the nonce was used, so the person starts again on a new connection.
//!
//! With the joining link (task T637) the same two requests make an account for whoever the provider signs in, at one of
//! the link's domains, who has none. Everybody has the same key then, so the attempt is staged, and its nonce bound,
//! under a key of its own; once the provider vouches for the person's address, `Services::join` makes the invitation
//! that key stands for, and everything goes on as with an invitation somebody was sent.
//!
//! A service account's device (task T620b) enrolls with ONE request, `EnrollService`: a service has no password and no
//! authenticator, so there is nothing to stage. Whether a connection enrolls a person's device or a service's is
//! decided by the invitation the store holds for its bootstrap key, never by which request arrives: `EnrollService`
//! on a person's invitation, or a person's request on a service's, enrolls nothing and closes the connection. The leaf
//! names the service's address (`service::address`), ONE `Services::enroll_service` commits invitation, device, exact
//! leaf and key identity together, and only then is the leaf sent. Failures are handled as for an activation, except
//! that there is no staged state to keep: after any error the connection is closed, and an invitation that was not
//! used can be redeemed on a new connection.
//!
//! Both provider calls may reach the network: the connection stops at them (`take_external_job`) so that
//! `receive_shared` makes them with no lock held, exactly as it does the password hash.

mod admission;
mod staging;
mod store;

pub use admission::DurableAdmission;
pub use store::{Environment, StoreServices, SystemEnvironment, classify};

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use zeroize::{Zeroize, Zeroizing};

use crewcraft_accounts::identity::normalize_email;
use crewcraft_accounts::password;
use crewcraft_pki::{Authority, Claims, csr_key_id};
use crewcraft_proto::bootstrap::{BootstrapRequest, BootstrapResponse, decode_bootstrap_request, encode_bootstrap_response};
use crewcraft_proto::frame::{Decoder, encode};
use crewcraft_server_core::devices::MAX_NAME_CHARS;
use crewcraft_server_core::joining::JoinRefusal;
use crewcraft_server_core::service;
use rand_core::{OsRng, RngCore};
use sha2::{Digest, Sha256};

use staging::{Candidate, Confirmed, StageError, Staging};

/// A malformed or unacceptable request (device name, signing request). The connection is closed after it.
pub const ERR_BAD_REQUEST: u16 = 1;
/// The password does not meet the policy. The connection stays open for another `Redeem`.
pub const ERR_PASSWORD: u16 = 2;
/// A source or server-wide limit. The connection is closed after it.
pub const ERR_RATE_LIMITED: u16 = 3;
/// The first TOTP code was wrong. The connection stays open for another code, up to `activation::MAX_WRONG_CODES`.
pub const ERR_BAD_CODE: u16 = 4;
/// Anything the server could not complete (including a refused or failed durable commit). The connection is closed after it.
pub const ERR_UNAVAILABLE: u16 = 5;
/// This server enrolls the other way: through its identity provider (`RedeemExternal`) or with a password (`Redeem`).
/// The connection is closed after it (task T611i).
pub const ERR_WRONG_PATH: u16 = 6;
/// The identity provider did not sign this person in, or as someone other than the invitation's person. Nothing is
/// durable; the connection is closed after it (task T611i).
pub const ERR_EXTERNAL_REFUSED: u16 = 7;
/// Another device: the password or the code is not the account's, or too many wrong ones were tried (task T418b). The
/// answer does not say which. The connection is closed; the invitation stays live for a new one.
pub const ERR_NOT_CONFIRMED: u16 = 8;
/// A joining link, and the provider signed in somebody who has an account (task T637). The connection is closed.
pub const ERR_HAS_ACCOUNT: u16 = 9;

/// Everything that becomes durable together before the device is given its certificate.
#[derive(Clone)]
pub struct ActivationRecord {
    /// The account: the invitation's canonical email.
    pub email: String,
    /// The account password, as an Argon2id PHC string. Never the password. `None` for enrollment through a provider.
    pub password_phc: Option<String>,
    /// The provider identity the person is bound to in the same record (task T611i); `None` for a password enrollment.
    pub external: Option<ExternalBinding>,
    /// The person exists already: this is another device of theirs, and nothing else about them changes (task T418a).
    pub another_device: bool,
    /// The device id the certificate carries (`OU=device-<id>`), which the store must allocate.
    pub device_id: u64,
    /// The device's identity: SHA-256 of its public key's SubjectPublicKeyInfo, stable across renewals.
    pub key_id: [u8; 32],
    pub device_name: String,
    /// The exact chain that will be sent: the leaf, then the issuing authority.
    pub chain: Vec<Vec<u8>>,
    /// The leaf's serial, the handle for revocation. Separate from the ordinal and from the key identity.
    pub serial: Vec<u8>,
    /// When the leaf expires, Unix seconds.
    pub not_after: i64,
    /// The TOTP secret, to be sealed by the store. Wiped when the record is dropped.
    pub totp_secret: Zeroizing<[u8; 20]>,
    /// The counter of the code that just proved the authenticator: the first accepted counter, now spent.
    pub accepted_counter: u64,
    /// The bootstrap key whose invitation this consumes.
    pub bootstrap_pub: [u8; 32],
}

impl std::fmt::Debug for ActivationRecord {
    // Neither the password hash nor the TOTP secret is ever printed.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ActivationRecord")
            .field("email", &self.email)
            .field("device_id", &self.device_id)
            .field("device_name", &self.device_name)
            .finish_non_exhaustive()
    }
}

/// A provider identity, `(issuer, subject)`, as the account store binds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalBinding {
    pub issuer: String,
    pub subject: String,
}

/// What the app needs to open the provider's sign-in page (task T611i).
#[derive(Clone, PartialEq, Eq)]
pub struct EnrollmentStart {
    pub issuer: String,
    pub client_id: String,
    pub authorization_endpoint: String,
    /// Bound to the bootstrap key, usable once.
    pub nonce: String,
}

impl std::fmt::Debug for EnrollmentStart {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EnrollmentStart").field("issuer", &self.issuer).field("client_id", &self.client_id).finish_non_exhaustive()
    }
}

/// A person the provider signed in, after every check of the ID token (and the authorizer, if any) passed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedIdentity {
    pub issuer: String,
    pub subject: String,
    /// The token's `email` claim; it must be the invitation's address.
    pub email: Option<String>,
    /// The token's `email_verified` claim. A joining link needs it: there the address says who the account is for.
    pub email_verified: bool,
}

/// The server's identity provider, for enrollment through it (task T611i). `crewcraft-server` implements it over its
/// external sign-in. Both calls may reach the network; the connection makes them with no lock held.
pub trait ExternalEnrollment: Send + Sync {
    /// Begin: the provider's issuer, client id, authorization endpoint and a fresh nonce bound to `bootstrap_pub`.
    /// `None` when the provider cannot be reached.
    fn begin(&self, bootstrap_pub: &[u8; 32], now_ms: u64) -> Option<EnrollmentStart>;
    /// Exchange `code` and verify the ID token against `bootstrap_pub`'s nonce (once), and ask the authorizer if there
    /// is one. `None` on any failure.
    fn verify(&self, bootstrap_pub: &[u8; 32], code: &str, verifier: &str, redirect_uri: &str, now_ms: u64) -> Option<VerifiedIdentity>;
}

/// A provider call the connection is waiting on (`BootstrapConnection::take_external_job`). Run it with no lock held,
/// then give the outcome to `finish_external`.
pub struct ExternalJob {
    key: [u8; 32],
    now_ms: u64,
    kind: JobKind,
}

enum JobKind {
    Begin,
    Verify { code: Zeroizing<String>, verifier: Zeroizing<String>, redirect_uri: String },
}

impl std::fmt::Debug for ExternalJob {
    // The code and the verifier are never printed.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self.kind {
            JobKind::Begin => "ExternalJob(begin)",
            JobKind::Verify { .. } => "ExternalJob(verify, ..)",
        })
    }
}

/// What a provider call gave back.
#[derive(Debug)]
pub enum ExternalOutcome {
    Begun(Option<EnrollmentStart>),
    Verified(Option<VerifiedIdentity>),
}

impl ExternalJob {
    /// Make the provider call. Takes as long as the provider does: hold no lock.
    pub fn run(&self, provider: &dyn ExternalEnrollment) -> ExternalOutcome {
        match &self.kind {
            JobKind::Begin => ExternalOutcome::Begun(provider.begin(&self.key, self.now_ms)),
            JobKind::Verify { code, verifier, redirect_uri } => {
                ExternalOutcome::Verified(provider.verify(&self.key, code, verifier, redirect_uri, self.now_ms))
            }
        }
    }
}

/// What a live invitation will create: the person it names and the device id the next activation takes. The leaf is issued
/// with exactly these claims.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Preview {
    pub email: String,
    pub next_device_id: u64,
}

/// What a live invitation for a service will create (task T620b): a device of that service, with this id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServicePreview {
    /// The service's name (`service::valid_name`), from the store's invitation.
    pub name: String,
    pub next_device_id: u64,
}

/// Everything that becomes durable together before a service's device is given its certificate (task T620b).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceRecord {
    /// The device id the certificate carries, which the store must allocate.
    pub device_id: u64,
    /// SHA-256 of the device key's SubjectPublicKeyInfo.
    pub key_id: [u8; 32],
    pub device_name: String,
    /// The exact leaf that will be sent.
    pub certificate: Vec<u8>,
    /// The bootstrap key whose invitation this consumes. The store reads the service from that invitation.
    pub bootstrap_pub: [u8; 32],
}

/// Why `Services::activate` did not succeed. See `store` for how a store error maps onto these.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommitFailure {
    /// The journal promises nothing was written and the file is as before: the same request may be sent again.
    NotWritten,
    /// Refused before anything was written; retrying the same request cannot help.
    Refused,
    /// Nothing was written because the device id moved since the certificate was built; rebuild and commit again.
    OrdinalMoved,
    /// It cannot be known whether the record is durable.
    Ambiguous,
}

/// What the handler needs from the server around it. `StoreServices` implements it over the durable store.
pub trait Services {
    fn now_ms(&self) -> u64;

    /// A fresh 20-byte TOTP secret from the system random source, or `None` if it failed (`random_totp_secret`).
    fn new_totp_secret(&mut self) -> Option<[u8; 20]>;

    /// Hash the account password (Argon2id PHC). Called only after the request passed the rate limits.
    fn hash_password(&mut self, password: &str) -> Option<String> {
        password::hash(password).ok()
    }

    /// The live invitation with this bootstrap key, as the store holds it (`None`: unknown, expired, consumed, revoked,
    /// or the store is poisoned).
    fn preview(&self, bootstrap_pub: &[u8; 32], now_ms: u64) -> Option<Preview>;

    /// Whether this is the key of a joining link that works now (task T637).
    fn joins(&self, _bootstrap_pub: &[u8; 32], _now_ms: u64) -> bool {
        false
    }

    /// Make the invitation `place` for `email`, whom the provider signed in as `identity`, on a connection that came with
    /// the joining link `link` (task T637).
    fn join(&mut self, _link: &[u8; 32], _place: [u8; 32], _email: &str, _identity: &ExternalBinding, _now_ms: u64) -> Result<(), JoinRefusal> {
        Err(JoinRefusal::NotAllowed)
    }

    /// Whether this person already has an account, so that this enrollment is another device of theirs.
    fn has_person(&self, email: &str) -> bool;

    /// The stored hash of an existing person's password (task T418b). `None` when they have none (they sign in through a
    /// provider, or there is no such person) or it cannot be read: another device is refused.
    fn stored_password(&self, _email: &str) -> Option<String> {
        None
    }

    /// Whether this person may try a password and a code now, by the limit on wrong ones that sign-in has too.
    fn may_try(&self, _email: &str, _now_ms: u64) -> bool {
        false
    }

    /// Whether `code` is a new one of the authenticator this person has, and `matched`, the stored hash their password was
    /// checked against (`None`: it did not match), is still theirs. Returns the code's counter; the caller commits it with
    /// the device. A refusal counts as a wrong try. Nothing durable changes here.
    fn confirm_person(&mut self, _email: &str, _matched: Option<&str>, _code: &str, _now_ms: u64) -> Option<u64> {
        None
    }

    /// Whether a device was ever registered under this key identity, live or revoked. Such a key never enrolls again.
    fn key_registered(&self, key_id: &[u8; 32]) -> bool;

    /// Commit the whole record as one durable unit and return the allocated device id. `Ok` only when it is durable; the
    /// id must equal `record.device_id` (checked before anything is written).
    fn activate(&mut self, record: &ActivationRecord, now_ms: u64) -> Result<u64, CommitFailure>;

    /// The live invitation with this bootstrap key when the store holds it for a service (task T620b); `None` for a
    /// person's invitation, as `preview` is `None` for a service's. Services that keep no service accounts keep the
    /// default.
    fn preview_service(&self, _bootstrap_pub: &[u8; 32], _now_ms: u64) -> Option<ServicePreview> {
        None
    }

    /// Commit a service's device as one durable unit and return the allocated device id, under the rules of `activate`.
    fn enroll_service(&mut self, _record: &ServiceRecord, _now_ms: u64) -> Result<u64, CommitFailure> {
        Err(CommitFailure::Refused)
    }
}

/// A fresh TOTP secret from the operating system's random source.
pub fn random_totp_secret() -> Option<[u8; 20]> {
    let mut secret = [0u8; 20];
    OsRng.try_fill_bytes(&mut secret).ok()?;
    Some(secret)
}

/// The shared server state the bootstrap connections act on.
pub struct Enroller<S: Services> {
    staging: Staging,
    authority: Authority,
    services: S,
    poisoned: Arc<AtomicBool>,
    /// The identity provider people enroll through; `None` on a server that enrolls with passwords (task T611i).
    external: Option<Arc<dyn ExternalEnrollment>>,
}

impl<S: Services> std::fmt::Debug for Enroller<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Enroller(.., poisoned: {})", self.is_poisoned())
    }
}

impl<S: Services> Enroller<S> {
    pub fn new(authority: Authority, services: S) -> Self {
        Self { staging: Staging::new(), authority, services, poisoned: Arc::new(AtomicBool::new(false)), external: None }
    }

    /// Enroll through `provider` instead of a password and an authenticator (task T611i).
    pub fn with_external(mut self, provider: Arc<dyn ExternalEnrollment>) -> Self {
        self.external = Some(provider);
        self
    }

    /// Whether people enroll through the server's identity provider.
    pub fn enrolls_externally(&self) -> bool {
        self.external.is_some()
    }

    pub fn authority(&self) -> &Authority {
        &self.authority
    }

    pub fn services(&self) -> &S {
        &self.services
    }

    pub fn services_mut(&mut self) -> &mut S {
        &mut self.services
    }

    /// Take the enroller apart, for a restart that reopens the durable state and keeps the authority.
    pub fn into_parts(self) -> (Authority, S) {
        (self.authority, self.services)
    }

    /// How many setups are staged (an unfinished enrollment is held only in memory).
    pub fn staged_count(&self) -> usize {
        self.staging.pending_count()
    }

    /// A commit failed ambiguously: whether an activation is durable is unknown, so every bootstrap connection is closed
    /// until the `Enroller` is rebuilt from the store.
    pub fn is_poisoned(&self) -> bool {
        self.poisoned.load(Ordering::SeqCst)
    }

    /// The poison flag, shared with `DurableAdmission` so that admission never has to take the Enroller lock.
    pub fn poison_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.poisoned)
    }

    fn poison(&self) {
        self.poisoned.store(true, Ordering::SeqCst);
    }
}

/// What `receive` produced.
#[derive(Debug, PartialEq, Eq)]
pub struct Output {
    /// Whole frames to write to the peer, possibly none.
    pub bytes: Vec<u8>,
    /// `false`: write `bytes` (if any) and close the connection.
    pub open: bool,
}

struct Staged {
    attempt: u64,
    csr: Vec<u8>,
    password: Password,
}

/// The password of a staged enrollment, never the password itself.
enum Password {
    /// A new person's: the hash to store.
    New(String),
    /// An existing person's (task T418b): the stored hash it matched, or `None` if it did not match.
    Existing(Option<String>),
}

/// A Redeem that passed the limits and is waiting for the password hash, which the caller computes with no lock held.
struct Awaiting {
    attempt: u64,
    csr: Vec<u8>,
    request_id: u32,
    /// `None` for an existing person, who has an authenticator (task T418b).
    totp_uri: Option<String>,
}

/// An enrollment through the provider, staged (task T611i).
struct StagedExternal {
    attempt: u64,
    csr: Vec<u8>,
}

/// A provider call in flight for request `request_id`.
struct AwaitingExternal {
    attempt: u64,
    csr: Vec<u8>,
    request_id: u32,
}

enum State {
    Start,
    AwaitingHash(Box<Awaiting>),
    Staged(Box<Staged>),
    AwaitingBegin(Box<AwaitingExternal>),
    StagedExternal(Box<StagedExternal>),
    AwaitingVerify(Box<AwaitingExternal>),
    Done,
}

enum Step {
    NeedsHash(HashJob),
    /// Stop until the provider call `take_external_job` hands out is made and its outcome given to `finish_external`.
    NeedsExternal,
    Reply(Vec<u8>),
    ReplyAndClose(Vec<u8>),
    Close,
}

fn frame(id: u32, response: BootstrapResponse) -> Option<Vec<u8>> {
    encode_bootstrap_response(id, &response).ok().and_then(|payload| encode(&payload).ok())
}

fn error_open(id: u32, code: u16) -> Step {
    frame(id, BootstrapResponse::Error { code }).map_or(Step::Close, Step::Reply)
}

fn error_close(id: u32, code: u16) -> Step {
    frame(id, BootstrapResponse::Error { code }).map_or(Step::Close, Step::ReplyAndClose)
}

/// The password to hash, or to check against the stored hash of someone who has an account (task T418b). `run` it WITHOUT
/// holding any lock, then give the result to `finish_hash`.
pub struct HashJob {
    stored: Option<String>,
    password: Zeroizing<String>,
}

impl HashJob {
    pub fn password(&self) -> &str {
        &self.password
    }
}

impl HashJob {
    /// The Argon2id PHC string of a new password, made with `hash`; for an existing person the stored one, if it matches.
    /// Takes as long as Argon2 does: hold no lock.
    pub fn run(&self, hash: impl FnOnce(&str) -> Option<String>) -> Option<String> {
        match &self.stored {
            None => hash(&self.password),
            Some(stored) => password::verify(&self.password, stored).is_ok_and(|matches| matches).then(|| stored.clone()),
        }
    }
}

impl std::fmt::Debug for HashJob {
    // The password is never printed.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("HashJob(..)")
    }
}

/// Where `receive_step` and `finish_hash` stopped.
#[derive(Debug)]
pub enum Progress {
    /// Everything buffered so far is handled.
    Done(Output),
    /// A Redeem passed its limits and is staged; `bytes` are the replies produced before it. Hash `job` (no lock held) and
    /// call `finish_hash`. Frames that arrived after the Redeem wait until then.
    NeedsHash { bytes: Vec<u8>, job: HashJob },
}

/// The pattern for a listener: lock the shared enroller only for each short step, and hash the password with NO lock held.
/// `hasher` turns a password into an Argon2id PHC string (`None` on failure). Socket I/O stays outside, as before.
pub fn receive_shared<S: Services>(
    conn: &mut BootstrapConnection,
    enroller: &Mutex<Enroller<S>>,
    hasher: &dyn Fn(&str) -> Option<String>,
    input: &[u8],
) -> Output {
    let mut bytes = Vec::new();
    let Ok(mut guard) = enroller.lock() else {
        conn.closed = true;
        return Output { bytes, open: false };
    };
    let external = guard.external.clone();
    let mut progress = conn.receive_step(&mut guard, input);
    drop(guard);
    loop {
        match progress {
            Progress::Done(out) => {
                bytes.extend(out.bytes);
                // A provider call (task T611i), made with no lock held like the hash.
                let Some(job) = conn.take_external_job() else { return Output { bytes, open: out.open } };
                let Some(provider) = &external else {
                    conn.closed = true;
                    return Output { bytes, open: false };
                };
                let outcome = job.run(provider.as_ref());
                let Ok(mut guard) = enroller.lock() else {
                    conn.closed = true;
                    return Output { bytes, open: false };
                };
                progress = conn.finish_external(&mut guard, outcome);
            }
            Progress::NeedsHash { bytes: before, job } => {
                bytes.extend(before);
                let phc = job.run(hasher);
                let Ok(mut guard) = enroller.lock() else {
                    conn.closed = true;
                    return Output { bytes, open: false };
                };
                progress = conn.finish_hash(&mut guard, job, phc);
            }
        }
    }
}

/// One bootstrap connection, from its first admitted byte.
pub struct BootstrapConnection {
    /// The bootstrap key the peer was admitted with; with a joining link, the key of this attempt.
    key: [u8; 32],
    /// The joining link the peer was admitted with (task T637).
    link: Option<[u8; 32]>,
    /// The peer's address, for the per-source limit.
    source: String,
    decoder: Decoder,
    state: State,
    closed: bool,
    /// The provider call the connection waits on (task T611i).
    job: Option<ExternalJob>,
}

impl std::fmt::Debug for BootstrapConnection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "BootstrapConnection(closed: {})", self.closed)
    }
}

impl BootstrapConnection {
    /// A connection for the peer admitted as `Class::Bootstrap(bootstrap_pub)` from `source`.
    pub fn new(bootstrap_pub: [u8; 32], source: &str) -> Self {
        Self { key: bootstrap_pub, link: None, source: source.to_string(), decoder: Decoder::new(), state: State::Start, closed: false, job: None }
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// Take bytes from the peer and return what to send back. After `open: false` write the bytes and drop the
    /// connection; later calls return nothing. This hashes the password with `Services::hash_password` while the caller
    /// holds the `Enroller`; a listener that shares the enroller between connections should use `receive_shared`.
    pub fn receive<S: Services>(&mut self, enroller: &mut Enroller<S>, input: &[u8]) -> Output {
        let mut bytes = Vec::new();
        let mut progress = self.receive_step(enroller, input);
        loop {
            match progress {
                Progress::Done(out) => {
                    bytes.extend(out.bytes);
                    let Some(job) = self.take_external_job() else { return Output { bytes, open: out.open } };
                    let Some(provider) = enroller.external.clone() else {
                        self.closed = true;
                        return Output { bytes, open: false };
                    };
                    let outcome = job.run(provider.as_ref());
                    progress = self.finish_external(enroller, outcome);
                }
                Progress::NeedsHash { bytes: before, job } => {
                    bytes.extend(before);
                    let phc = job.run(|password| enroller.services.hash_password(password));
                    progress = self.finish_hash(enroller, job, phc);
                }
            }
        }
    }

    /// Like `receive`, but stops at the password hash instead of computing it, so the caller can release the lock first.
    /// The limits and the staging have already happened when it stops: a rate-limited Redeem never asks for a hash.
    pub fn receive_step<S: Services>(&mut self, enroller: &mut Enroller<S>, input: &[u8]) -> Progress {
        if self.closed || enroller.is_poisoned() {
            self.closed = true;
            return Progress::Done(Output { bytes: Vec::new(), open: false });
        }
        self.decoder.push(input);
        self.drive(enroller, Vec::new())
    }

    /// Resume after `NeedsHash` with the PHC string for the job's password (`None` if hashing failed). Re-checks the
    /// enroller (it may have been poisoned while the lock was released), answers the pending Redeem with Setup, and goes on
    /// with any frames that arrived meanwhile.
    pub fn finish_hash<S: Services>(&mut self, enroller: &mut Enroller<S>, job: HashJob, phc: Option<String>) -> Progress {
        drop(job);
        let State::AwaitingHash(awaiting) = std::mem::replace(&mut self.state, State::Done) else {
            self.closed = true;
            return Progress::Done(Output { bytes: Vec::new(), open: false });
        };
        if self.closed || enroller.is_poisoned() {
            self.closed = true;
            return Progress::Done(Output { bytes: Vec::new(), open: false });
        }
        let Awaiting { attempt, csr, request_id, totp_uri } = *awaiting;
        let (password, response) = match (totp_uri, phc) {
            (Some(totp_uri), Some(phc)) => (Password::New(phc), BootstrapResponse::Setup { totp_uri }),
            (Some(_), None) => {
                self.closed = true;
                let bytes = frame(request_id, BootstrapResponse::Error { code: ERR_UNAVAILABLE }).unwrap_or_default();
                return Progress::Done(Output { bytes, open: false });
            }
            // The same answer for a right and a wrong password: only `ConfirmTotp` says whether both were right.
            (None, matched) => (Password::Existing(matched), BootstrapResponse::ExistingAccount),
        };
        let Some(reply) = frame(request_id, response) else {
            self.closed = true;
            return Progress::Done(Output { bytes: Vec::new(), open: false });
        };
        self.state = State::Staged(Box::new(Staged { attempt, csr, password }));
        self.drive(enroller, reply)
    }

    fn drive<S: Services>(&mut self, enroller: &mut Enroller<S>, mut bytes: Vec<u8>) -> Progress {
        if matches!(self.state, State::AwaitingHash(_) | State::AwaitingBegin(_) | State::AwaitingVerify(_)) {
            // Frames wait until the hash, or the provider's answer, is supplied.
            return Progress::Done(Output { bytes, open: !self.closed });
        }
        loop {
            let payload = match self.decoder.next_frame() {
                Ok(Some(payload)) => payload,
                Ok(None) => break,
                Err(_) => {
                    self.closed = true;
                    break;
                }
            };
            match self.handle(enroller, &payload) {
                Step::Reply(reply) => bytes.extend(reply),
                Step::ReplyAndClose(reply) => {
                    bytes.extend(reply);
                    self.closed = true;
                    break;
                }
                Step::NeedsHash(job) => return Progress::NeedsHash { bytes, job },
                Step::NeedsExternal => return Progress::Done(Output { bytes, open: !self.closed }),
                Step::Close => {
                    self.closed = true;
                    break;
                }
            }
        }
        Progress::Done(Output { bytes, open: !self.closed })
    }

    fn handle<S: Services>(&mut self, enroller: &mut Enroller<S>, payload: &[u8]) -> Step {
        let Ok((id, request)) = decode_bootstrap_request(payload) else { return Step::Close };
        let staged = matches!(self.state, State::Staged(_));
        let start = matches!(self.state, State::Start);
        match request {
            // One server, one way in (task T611i).
            BootstrapRequest::Redeem { .. } if start && enroller.external.is_some() => error_close(id, ERR_WRONG_PATH),
            BootstrapRequest::RedeemExternal { .. } if start && enroller.external.is_none() => error_close(id, ERR_WRONG_PATH),
            BootstrapRequest::Redeem { device_name, csr, password } if start || staged => {
                // The decoded password is wiped when this arm ends.
                let password = Zeroizing::new(password);
                self.redeem(enroller, id, &device_name, csr, &password)
            }
            BootstrapRequest::ConfirmTotp { code } if staged => self.confirm(enroller, id, &code),
            BootstrapRequest::RedeemExternal { device_name, csr } if start => self.redeem_external(enroller, id, &device_name, csr),
            BootstrapRequest::ConfirmExternal { code, verifier, redirect_uri } if matches!(self.state, State::StagedExternal(_)) => {
                self.confirm_external(enroller, id, Zeroizing::new(code), Zeroizing::new(verifier), redirect_uri)
            }
            BootstrapRequest::EnrollService { device_name, csr } if start => self.enroll_service(enroller, id, &device_name, &csr),
            _ => Step::Close,
        }
    }

    /// The provider call this connection waits on, if any (task T611i). Run it with no lock held (`ExternalJob::run`)
    /// and give the outcome to `finish_external`.
    pub fn take_external_job(&mut self) -> Option<ExternalJob> {
        self.job.take()
    }

    /// Resume after a provider call with its outcome: answer `RedeemExternal` with `ExternalStart`, or commit the
    /// enrollment for `ConfirmExternal`. Re-checks the enroller, which may have been poisoned meanwhile.
    pub fn finish_external<S: Services>(&mut self, enroller: &mut Enroller<S>, outcome: ExternalOutcome) -> Progress {
        let state = std::mem::replace(&mut self.state, State::Done);
        if self.closed || enroller.is_poisoned() {
            self.closed = true;
            return Progress::Done(Output { bytes: Vec::new(), open: false });
        }
        let step = match (state, outcome) {
            (State::AwaitingBegin(awaiting), ExternalOutcome::Begun(Some(start))) => {
                let AwaitingExternal { attempt, csr, request_id } = *awaiting;
                let reply = BootstrapResponse::ExternalStart {
                    issuer: start.issuer,
                    client_id: start.client_id,
                    authorization_endpoint: start.authorization_endpoint,
                    nonce: start.nonce,
                };
                match frame(request_id, reply) {
                    Some(bytes) => {
                        self.state = State::StagedExternal(Box::new(StagedExternal { attempt, csr }));
                        Step::Reply(bytes)
                    }
                    None => Step::Close,
                }
            }
            (State::AwaitingBegin(awaiting), ExternalOutcome::Begun(None)) => {
                enroller.staging.finish(&self.key);
                error_close(awaiting.request_id, ERR_UNAVAILABLE)
            }
            (State::AwaitingVerify(awaiting), ExternalOutcome::Verified(identity)) => self.activate_external(enroller, *awaiting, identity),
            _ => Step::Close,
        };
        let bytes = match step {
            Step::Reply(bytes) => bytes,
            Step::ReplyAndClose(bytes) => {
                self.closed = true;
                return Progress::Done(Output { bytes, open: false });
            }
            Step::NeedsHash(_) | Step::NeedsExternal | Step::Close => {
                self.closed = true;
                return Progress::Done(Output { bytes: Vec::new(), open: false });
            }
        };
        self.drive(enroller, bytes)
    }

    /// `RedeemExternal`: the checks and limits of `redeem`, with no password, then a provider call to begin.
    fn redeem_external<S: Services>(&mut self, e: &mut Enroller<S>, id: u32, device_name: &str, csr: Vec<u8>) -> Step {
        let now = e.services.now_ms();
        let email = match e.services.preview(&self.key, now) {
            Some(preview) => preview.email,
            // Who it is, the provider says later.
            None if e.services.joins(&self.key, now) => {
                self.link = Some(self.key);
                String::new()
            }
            None => return Step::Close,
        };
        let name = device_name.trim();
        if name.is_empty() || name.chars().count() > MAX_NAME_CHARS || name.chars().any(char::is_control) {
            return error_close(id, ERR_BAD_REQUEST);
        }
        let Ok(key_id) = csr_key_id(&csr) else { return error_close(id, ERR_BAD_REQUEST) };
        if e.services.key_registered(&key_id) {
            return error_close(id, ERR_UNAVAILABLE);
        }
        // The person has no authenticator: this secret is sealed in the account and shown to no one, so no code made
        // from it can ever be typed. For another device of someone who is enrolled it is not used at all.
        let Some(mut drawn) = e.services.new_totp_secret() else { return error_close(id, ERR_UNAVAILABLE) };
        let secret = Zeroizing::new(drawn);
        drawn.zeroize();
        if let Some(link) = &self.link {
            self.key =
                Sha256::new_with_prefix(b"crewcraft joining").chain_update(link).chain_update(key_id).chain_update(&secret[..]).finalize().into();
        }
        let services = &e.services;
        e.staging.retain_live(now, |key| services.preview(key, now).is_some() || services.joins(key, now));
        let candidate = Candidate { email: &email, device_name: name, key_id, secret, link: self.link };
        let begun = match e.staging.begin(&self.source, &self.key, candidate, now) {
            Ok(begun) => begun,
            Err(StageError::RateLimited) => return error_close(id, ERR_RATE_LIMITED),
            Err(_) => return error_close(id, ERR_UNAVAILABLE),
        };
        self.state = State::AwaitingBegin(Box::new(AwaitingExternal { attempt: begun.attempt, csr, request_id: id }));
        self.job = Some(ExternalJob { key: self.key, now_ms: now, kind: JobKind::Begin });
        Step::NeedsExternal
    }

    /// `ConfirmExternal`: the limits, then a provider call to verify the sign-in.
    fn confirm_external<S: Services>(
        &mut self,
        e: &mut Enroller<S>,
        id: u32,
        code: Zeroizing<String>,
        verifier: Zeroizing<String>,
        redirect_uri: String,
    ) -> Step {
        let State::StagedExternal(staged) = std::mem::replace(&mut self.state, State::Done) else { return Step::Close };
        let now = e.services.now_ms();
        // `join` asks about a joining link, after the provider answered.
        if self.link.is_none() && e.services.preview(&self.key, now).is_none() {
            return Step::Close;
        }
        match e.staging.take_attempt(&self.source, &self.key, staged.attempt, now) {
            Ok(()) => {}
            Err(StageError::RateLimited) => return error_close(id, ERR_RATE_LIMITED),
            Err(_) => return Step::Close,
        }
        let StagedExternal { attempt, csr } = *staged;
        self.state = State::AwaitingVerify(Box::new(AwaitingExternal { attempt, csr, request_id: id }));
        self.job = Some(ExternalJob { key: self.key, now_ms: now, kind: JobKind::Verify { code, verifier, redirect_uri } });
        Step::NeedsExternal
    }

    /// The provider verified someone (or refused): check it is the invitation's person, then commit once with the binding.
    fn activate_external<S: Services>(&mut self, e: &mut Enroller<S>, awaiting: AwaitingExternal, identity: Option<VerifiedIdentity>) -> Step {
        let AwaitingExternal { attempt, csr, request_id: id } = awaiting;
        let now = e.services.now_ms();
        if let Some(link) = self.link
            && let Err(code) = self.join(e, &link, identity.as_ref(), now)
        {
            e.staging.finish(&self.key);
            return error_close(id, code);
        }
        let Some(Preview { email, next_device_id }) = e.services.preview(&self.key, now) else { return Step::Close };
        let same_person = |claimed: &str| normalize_email(claimed).is_ok_and(|claimed| claimed == email);
        let Some(identity) = identity.filter(|identity| identity.email.as_deref().is_some_and(same_person)) else {
            // The nonce is spent: this attempt cannot be finished. The invitation stays live for a new connection.
            e.staging.finish(&self.key);
            return error_close(id, ERR_EXTERNAL_REFUSED);
        };
        let confirmed = match e.staging.confirmed_elsewhere(&self.key, attempt) {
            Some(confirmed) if self.link.is_some() || confirmed.email == email => confirmed,
            _ => return Step::Close,
        };
        let binding = ExternalBinding { issuer: identity.issuer, subject: identity.subject };
        // Someone who is enrolled gets another device (task T418a). The store takes it only for the provider identity
        // the person is bound to, so a provider account that merely claims their address gets nothing.
        let another_device = e.services.has_person(&email);
        let activation = Activation { email: &email, csr: &csr, confirmed: &confirmed, password_phc: None, external: Some(binding), another_device };
        match self.commit(e, id, next_device_id, activation, now) {
            Committed::Done(step) => step,
            Committed::NotWritten => error_close(id, ERR_UNAVAILABLE),
        }
    }

    /// Whoever the provider signed in gets an invitation, which this attempt's key stands for, or the code that says why not.
    fn join<S: Services>(&self, e: &mut Enroller<S>, link: &[u8; 32], identity: Option<&VerifiedIdentity>, now: u64) -> Result<(), u16> {
        let identity = identity.filter(|identity| identity.email_verified).ok_or(ERR_EXTERNAL_REFUSED)?;
        let email = identity.email.as_deref().and_then(|email| normalize_email(email).ok()).ok_or(ERR_EXTERNAL_REFUSED)?;
        let binding = ExternalBinding { issuer: identity.issuer.clone(), subject: identity.subject.clone() };
        e.services.join(link, self.key, &email, &binding, now).map_err(|refusal| match refusal {
            JoinRefusal::HasAccount => ERR_HAS_ACCOUNT,
            JoinRefusal::NotAllowed => ERR_EXTERNAL_REFUSED,
            JoinRefusal::Store(_) => ERR_UNAVAILABLE,
        })
    }

    fn redeem<S: Services>(&mut self, e: &mut Enroller<S>, id: u32, device_name: &str, csr: Vec<u8>, password: &str) -> Step {
        let now = e.services.now_ms();
        // The store is the truth about whether this invitation is live, asked again now.
        let Some(Preview { email, .. }) = e.services.preview(&self.key, now) else { return Step::Close };
        let name = device_name.trim();
        if name.is_empty() || name.chars().count() > MAX_NAME_CHARS || name.chars().any(char::is_control) {
            return error_open(id, ERR_BAD_REQUEST);
        }
        // Someone who has an account types the password they have, whatever the rules for a new one are now.
        let existing = e.services.has_person(&email);
        if !existing && password::check_policy(password).is_err() {
            return error_open(id, ERR_PASSWORD);
        }
        // Possession of the key and P-256 are checked here; the stable key identity is staged from the request.
        let Ok(key_id) = csr_key_id(&csr) else { return error_close(id, ERR_BAD_REQUEST) };
        // A key that was ever registered, revoked or not, never enrolls again.
        if e.services.key_registered(&key_id) {
            return error_close(id, ERR_UNAVAILABLE);
        }
        let stored = if existing { e.services.stored_password(&email) } else { None };
        if existing && stored.is_none() {
            return error_close(id, ERR_UNAVAILABLE);
        }
        if existing && !e.services.may_try(&email, now) {
            return error_close(id, ERR_RATE_LIMITED);
        }
        // Staged for everyone; an existing person keeps the authenticator they have, and this one is never shown.
        let Some(mut drawn) = e.services.new_totp_secret() else { return error_close(id, ERR_UNAVAILABLE) };
        let secret = Zeroizing::new(drawn);
        drawn.zeroize();
        let services = &e.services;
        e.staging.retain_live(now, |key| services.preview(key, now).is_some() || services.joins(key, now));
        // The limits are taken inside `begin`, before any password hashing.
        let candidate = Candidate { email: &email, device_name: name, key_id, secret, link: None };
        let begun = match e.staging.begin(&self.source, &self.key, candidate, now) {
            Ok(begun) => begun,
            Err(StageError::RateLimited) => return error_close(id, ERR_RATE_LIMITED),
            Err(_) => return error_close(id, ERR_UNAVAILABLE),
        };
        // The limits are taken and the setup is staged. The hash is the caller's to compute, so it can run with no lock held;
        // `finish_hash` answers the Redeem.
        let totp_uri = (!existing).then_some(begun.otpauth_uri);
        self.state = State::AwaitingHash(Box::new(Awaiting { attempt: begun.attempt, csr, request_id: id, totp_uri }));
        Step::NeedsHash(HashJob { stored, password: Zeroizing::new(password.to_string()) })
    }

    fn confirm<S: Services>(&mut self, e: &mut Enroller<S>, id: u32, code: &str) -> Step {
        let State::Staged(staged) = std::mem::replace(&mut self.state, State::Done) else { return Step::Close };
        let now = e.services.now_ms();
        // Re-check against the store immediately before the invitation is used.
        let Some(Preview { email, next_device_id }) = e.services.preview(&self.key, now) else { return Step::Close };
        let new_hash = match &staged.password {
            Password::New(phc) => phc.clone(),
            Password::Existing(matched) => {
                let matched = matched.clone();
                return self.confirm_existing(e, id, staged, matched.as_deref(), code, now);
            }
        };
        let confirmed = match e.staging.confirm(&self.source, &self.key, staged.attempt, code, now) {
            Ok(confirmed) if confirmed.email == email => confirmed,
            Err(StageError::BadCode) => {
                self.state = State::Staged(staged);
                return error_open(id, ERR_BAD_CODE);
            }
            Err(StageError::RateLimited) => return error_close(id, ERR_RATE_LIMITED),
            _ => return Step::Close,
        };
        let activation = Activation {
            email: &email,
            csr: &staged.csr,
            confirmed: &confirmed,
            password_phc: Some(new_hash),
            external: None,
            another_device: false,
        };
        match self.commit(e, id, next_device_id, activation, now) {
            Committed::Done(step) => step,
            Committed::NotWritten => {
                // The journal left the file exactly as before. The staged setup is untouched, so the client may send
                // ConfirmTotp again on this connection (within the source limit).
                self.state = State::Staged(staged);
                error_open(id, ERR_UNAVAILABLE)
            }
        }
    }

    /// A service's device (task T620b): the one request of its connection, which every way out of here closes. Nothing
    /// is answered unless the store holds this connection's invitation for a service.
    fn enroll_service<S: Services>(&mut self, e: &mut Enroller<S>, id: u32, device_name: &str, csr: &[u8]) -> Step {
        let now = e.services.now_ms();
        let Some(ServicePreview { name: service_name, mut next_device_id }) = e.services.preview_service(&self.key, now) else { return Step::Close };
        let name = device_name.trim();
        if name.is_empty() || name.chars().count() > MAX_NAME_CHARS || name.chars().any(char::is_control) {
            return error_close(id, ERR_BAD_REQUEST);
        }
        // Possession of the key and P-256 are checked here. Whether the key was ever registered is the store's to say,
        // when it commits.
        let Ok(key_id) = csr_key_id(csr) else { return error_close(id, ERR_BAD_REQUEST) };
        let address = service::address(&service_name);
        for round in 0..2 {
            let device_id = next_device_id;
            let issued = match e.authority.prepare_device(csr, &Claims { person: &address, device_id }, now) {
                Ok(issued) if issued.key_id == key_id => issued,
                _ => return error_close(id, ERR_UNAVAILABLE),
            };
            let record =
                ServiceRecord { device_id, key_id, device_name: name.to_owned(), certificate: issued.certificate.clone(), bootstrap_pub: self.key };
            match e.services.enroll_service(&record, now) {
                Ok(allocated) if allocated == device_id => {
                    // Durable, and the subject names the allocated id. Only now does the peer see the leaf.
                    let reply =
                        BootstrapResponse::Activated { certificate: issued.certificate, issuer_certificate: e.authority.certificate().to_vec() };
                    return frame(id, reply).map_or(Step::Close, Step::ReplyAndClose);
                }
                Ok(_) | Err(CommitFailure::Ambiguous) => {
                    // Durable under another id than the certificate claims, or not known to be durable: release nothing.
                    e.poison();
                    return error_close(id, ERR_UNAVAILABLE);
                }
                Err(CommitFailure::OrdinalMoved) if round == 0 => {
                    // Nothing was written; the store says which id it would assign now.
                    match e.services.preview_service(&self.key, now) {
                        Some(moved) => next_device_id = moved.next_device_id,
                        None => return Step::Close,
                    }
                }
                Err(CommitFailure::NotWritten | CommitFailure::Refused | CommitFailure::OrdinalMoved) => return error_close(id, ERR_UNAVAILABLE),
            }
        }
        error_close(id, ERR_UNAVAILABLE)
    }

    /// `ConfirmTotp` of someone who has an account (task T418b): the limits, then their password and code together, then the
    /// one commit, which adds the device and uses up the code.
    fn confirm_existing<S: Services>(
        &mut self,
        e: &mut Enroller<S>,
        id: u32,
        staged: Box<Staged>,
        matched: Option<&str>,
        code: &str,
        now: u64,
    ) -> Step {
        let Some(Preview { email, next_device_id }) = e.services.preview(&self.key, now) else { return Step::Close };
        match e.staging.take_attempt(&self.source, &self.key, staged.attempt, now) {
            Ok(()) => {}
            Err(StageError::RateLimited) => return error_close(id, ERR_RATE_LIMITED),
            Err(_) => return Step::Close,
        }
        let Some(counter) = e.services.confirm_person(&email, matched, code, now) else {
            e.staging.finish(&self.key);
            return error_close(id, ERR_NOT_CONFIRMED);
        };
        let confirmed = match e.staging.confirmed_elsewhere(&self.key, staged.attempt) {
            Some(confirmed) if confirmed.email == email => Confirmed { counter, ..confirmed },
            _ => return Step::Close,
        };
        let activation =
            Activation { email: &email, csr: &staged.csr, confirmed: &confirmed, password_phc: None, external: None, another_device: true };
        match self.commit(e, id, next_device_id, activation, now) {
            Committed::Done(step) => step,
            Committed::NotWritten => {
                // As for a new person: nothing was written, so the same code may be sent again.
                self.state = State::Staged(staged);
                error_open(id, ERR_UNAVAILABLE)
            }
        }
    }

    /// Build the leaf with the device id the store will allocate and commit once. If the id moved in between (nothing
    /// was written), build again with the new id; a second move is a refusal.
    fn commit<S: Services>(&mut self, e: &mut Enroller<S>, id: u32, mut next_device_id: u64, activation: Activation<'_>, now: u64) -> Committed {
        let Activation { email, csr, confirmed, password_phc, external, another_device } = activation;
        for round in 0..2 {
            let device_id = next_device_id;
            let claims = Claims { person: email, device_id };
            let issued = match e.authority.prepare_device(csr, &claims, now) {
                Ok(issued) if issued.key_id == confirmed.key_id => issued,
                _ => return Committed::Done(error_close(id, ERR_UNAVAILABLE)),
            };
            let record = ActivationRecord {
                email: email.to_owned(),
                password_phc: password_phc.clone(),
                external: external.clone(),
                another_device,
                device_id,
                key_id: confirmed.key_id,
                device_name: confirmed.device_name.clone(),
                chain: issued.chain.clone(),
                serial: issued.serial.clone(),
                not_after: issued.not_after,
                totp_secret: confirmed.secret.clone(),
                accepted_counter: confirmed.counter,
                bootstrap_pub: self.key,
            };
            match e.services.activate(&record, now) {
                Ok(allocated) if allocated == device_id => {
                    // Durable, and the subject names the allocated id. Only now does the peer see the leaf.
                    e.staging.finish(&self.key);
                    let reply =
                        BootstrapResponse::Activated { certificate: issued.certificate, issuer_certificate: e.authority.certificate().to_vec() };
                    return Committed::Done(frame(id, reply).map_or(Step::Close, Step::ReplyAndClose));
                }
                Ok(_) => {
                    // Durable under a different id than the certificate claims: the identity is split. Release nothing.
                    e.poison();
                    return Committed::Done(error_close(id, ERR_UNAVAILABLE));
                }
                Err(CommitFailure::OrdinalMoved) if round == 0 => {
                    // Nothing was written; the store says which id it would assign now.
                    match e.services.preview(&self.key, now) {
                        Some(moved) => next_device_id = moved.next_device_id,
                        None => return Committed::Done(Step::Close),
                    }
                }
                Err(CommitFailure::NotWritten) => return Committed::NotWritten,
                Err(CommitFailure::Refused | CommitFailure::OrdinalMoved) => return Committed::Done(error_close(id, ERR_UNAVAILABLE)),
                Err(CommitFailure::Ambiguous) => {
                    e.poison();
                    return Committed::Done(error_close(id, ERR_UNAVAILABLE));
                }
            }
        }
        Committed::Done(error_close(id, ERR_UNAVAILABLE))
    }
}

/// What `commit` activates: the invitation's address, the device's certificate request and confirmed setup, and how the
/// person signs in (a password hash, or a binding to the organization's identity provider).
struct Activation<'a> {
    email: &'a str,
    csr: &'a [u8],
    confirmed: &'a Confirmed,
    password_phc: Option<String>,
    external: Option<ExternalBinding>,
    /// Another device of someone who is enrolled (task T418a).
    another_device: bool,
}

/// How `commit` ended: a reply (or close), or nothing written so the caller decides whether a retry is possible.
enum Committed {
    Done(Step),
    NotWritten,
}
