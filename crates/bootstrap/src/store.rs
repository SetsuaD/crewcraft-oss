//! The real `Services`: the durable `AccountStore` (issue #35, W6 A to C) plus an `Environment` for the clock, the random source and
//! the password hasher. Every decision about who may enroll comes from the store, so nothing is lost or decided in
//! memory across a restart.
//!
//! How a store failure is classified (this is the recovery policy of the bootstrap connection):
//! - **`Append(NotWritten)`**: the journal promises the file is exactly as before the call. `NotWritten` (retryable): the
//!   handler answers an error and keeps the connection staged, so the client may send ConfirmTotp again.
//! - **Proven before anything was written** (`check` refused it, or `Append(TooLarge)`): `Refused`. Nothing durable
//!   changed, the staged setup is untouched, and the connection is closed with an error.
//! - **The device id moved** between building the certificate and committing (`DeviceIdMoved`): `OrdinalMoved`, nothing
//!   written. The handler rebuilds the certificate once with the new id and commits again.
//! - **Anything else** (`Append(Ambiguous)`, `Poisoned`, `WrongKey`, `Corrupt`, `Open`): `Ambiguous`. A failed sync whose
//!   cut-back could not be confirmed can leave the record on disk although the caller was told it failed, so the
//!   activation may be durable with a certificate nobody received. The store poisons itself, the handler poisons itself,
//!   and nothing is released.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use crewcraft_accounts::password;
use crewcraft_accounts::throttle::Throttle;
use crewcraft_accounts::totp_guard::SKEW_STEPS;
use crewcraft_server_core::account_journal::AppendError;
use crewcraft_server_core::account_store::{AccountStore, Activation, AppendLog, FirstDevice, ServiceEnrollment, StoreError};
use crewcraft_server_core::joining::JoinRefusal;
use crewcraft_totp::Totp;

use crate::{ActivationRecord, CommitFailure, ExternalBinding, Preview, ServicePreview, ServiceRecord, Services, random_totp_secret};

/// The clock, the random source and the password hasher the handler uses.
pub trait Environment {
    fn now_ms(&self) -> u64;

    /// A fresh 20-byte TOTP secret from the system random source, or `None` if it failed.
    fn totp_secret(&mut self) -> Option<[u8; 20]>;

    /// Hash a new account password (Argon2id PHC). Called only after the request passed the rate limits.
    fn hash_password(&mut self, password: &str) -> Option<String> {
        password::hash(password).ok()
    }
}

/// The wall clock and the operating system's random source.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemEnvironment;

impl Environment for SystemEnvironment {
    fn now_ms(&self) -> u64 {
        SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
    }

    fn totp_secret(&mut self) -> Option<[u8; 20]> {
        random_totp_secret()
    }
}

/// `Services` over the durable account store. The store is SHARED: the sign-in path and the TLS admission hold the same
/// `Arc<Mutex<AccountStore>>`, so there is exactly one durable writer. Lock order is Enroller, then the account store; the
/// sign-in and admission paths never take the Enroller. Every store call here takes the account lock for just that call,
/// and no socket is read or written under it.
pub struct StoreServices<L: AppendLog, E: Environment> {
    store: Arc<Mutex<AccountStore<L>>>,
    env: E,
    /// Told of each service device that is enrolled (`on_service_enrolled`).
    service_enrolled: Option<ServiceEnrolled>,
    /// Told of each person who joined with the link (`on_person_joined`), and the key of the one who is joining.
    person_joined: Option<PersonJoined>,
    joining: Option<[u8; 32]>,
    /// Wrong passwords and codes per person. Taken after the account lock, as sign-in does.
    throttle: Arc<Mutex<Throttle>>,
}

/// The service's name, its new device's number, and when.
type ServiceEnrolled = Box<dyn Fn(&str, u64, u64) + Send>;
/// The person's address, and when.
type PersonJoined = Box<dyn Fn(&str, u64) + Send>;

impl<L: AppendLog, E: Environment> std::fmt::Debug for StoreServices<L, E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("StoreServices(..)")
    }
}

impl<L: AppendLog, E: Environment> StoreServices<L, E> {
    /// Take sole ownership of `store`; `shared()` hands the same writer to the other paths.
    pub fn new(store: AccountStore<L>, env: E) -> Self {
        Self::new_shared(Arc::new(Mutex::new(store)), env)
    }

    /// Use a store that the sign-in path and admission also hold.
    pub fn new_shared(store: Arc<Mutex<AccountStore<L>>>, env: E) -> Self {
        Self { store, env, service_enrolled: None, person_joined: None, joining: None, throttle: Arc::default() }
    }

    /// Call `told` with the service's name, the device's number and the time, after each service device is durably
    /// enrolled (task T620k: the server's audit log). The account store is not locked during the call.
    pub fn on_service_enrolled(mut self, told: impl Fn(&str, u64, u64) + Send + 'static) -> Self {
        self.service_enrolled = Some(Box::new(told));
        self
    }

    /// Call `told` with the address of each person who made their account with the joining link, once it is durable (task
    /// T637: the server's audit log). The account store is not locked during the call.
    pub fn on_person_joined(mut self, told: impl Fn(&str, u64) + Send + 'static) -> Self {
        self.person_joined = Some(Box::new(told));
        self
    }

    /// Count wrong passwords and codes with sign-in's, so that an invitation gives no extra tries (task T418b).
    pub fn with_throttle(mut self, throttle: Arc<Mutex<Throttle>>) -> Self {
        self.throttle = throttle;
        self
    }

    /// The one durable writer, for the paths that must use the same store.
    pub fn shared(&self) -> Arc<Mutex<AccountStore<L>>> {
        Arc::clone(&self.store)
    }

    /// Lock the account store for a short, I/O-free step (a poisoned mutex still gives the store; the store tracks its own
    /// health with `healthy()`).
    pub fn store(&self) -> MutexGuard<'_, AccountStore<L>> {
        self.store.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn store_mut(&mut self) -> MutexGuard<'_, AccountStore<L>> {
        self.store.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn env(&self) -> &E {
        &self.env
    }

    pub fn env_mut(&mut self) -> &mut E {
        &mut self.env
    }

    /// Give back the shared store and the environment, for a restart that reopens the store.
    pub fn into_parts(self) -> (Arc<Mutex<AccountStore<L>>>, E) {
        (self.store, self.env)
    }
}

/// Whether `error` was found before anything was appended.
fn proven_before_write(error: &StoreError) -> bool {
    matches!(
        error,
        StoreError::NoInvite
            | StoreError::Invite(_)
            | StoreError::PersonExists
            | StoreError::NoSuchPerson
            | StoreError::NoOwnPassword
            | StoreError::Device(_)
            | StoreError::StaleCounter { .. }
            | StoreError::BadField
            | StoreError::NotCanonical
            | StoreError::Seal(_)
            | StoreError::KeyInUse
            | StoreError::NotActiveLeaf
            | StoreError::Session
            | StoreError::ExternalInUse
            | StoreError::ExternalMismatch
            | StoreError::ExternalPassword
            | StoreError::NoSuchService
            | StoreError::ServiceExists
            | StoreError::Codec(_)
            | StoreError::Append(AppendError::TooLarge)
    )
}

/// The failure class of a store error (see the module docs).
pub fn classify(error: &StoreError) -> CommitFailure {
    match error {
        StoreError::DeviceIdMoved { .. } => CommitFailure::OrdinalMoved,
        StoreError::Append(AppendError::NotWritten(_)) => CommitFailure::NotWritten,
        e if proven_before_write(e) => CommitFailure::Refused,
        _ => CommitFailure::Ambiguous,
    }
}

impl<L: AppendLog, E: Environment> Services for StoreServices<L, E> {
    fn now_ms(&self) -> u64 {
        self.env.now_ms()
    }

    fn new_totp_secret(&mut self) -> Option<[u8; 20]> {
        self.env.totp_secret()
    }

    fn hash_password(&mut self, password: &str) -> Option<String> {
        self.env.hash_password(password)
    }

    fn preview(&self, bootstrap_pub: &[u8; 32], now_ms: u64) -> Option<Preview> {
        let store = self.store.lock().ok()?;
        store.preview_activation(bootstrap_pub, now_ms).ok().map(|(email, next_device_id)| Preview { email, next_device_id })
    }

    fn joins(&self, bootstrap_pub: &[u8; 32], now_ms: u64) -> bool {
        self.store.lock().is_ok_and(|store| store.joins(bootstrap_pub, now_ms))
    }

    fn join(&mut self, link: &[u8; 32], place: [u8; 32], email: &str, identity: &ExternalBinding, now_ms: u64) -> Result<(), JoinRefusal> {
        let mut store = self.store.lock().map_err(|_| JoinRefusal::Store(StoreError::Poisoned))?;
        store.join(link, place, email, (&identity.issuer, &identity.subject), now_ms)?;
        self.joining = Some(place);
        Ok(())
    }

    fn has_person(&self, email: &str) -> bool {
        // A poisoned mutex fails closed: the person is treated as existing, so nothing new is staged.
        self.store.lock().map_or(true, |store| store.person(email).is_some())
    }

    fn stored_password(&self, email: &str) -> Option<String> {
        self.store.lock().ok()?.person(email)?.password_phc
    }

    fn may_try(&self, email: &str, now_ms: u64) -> bool {
        self.throttle.lock().is_ok_and(|throttle| throttle.check(email, now_ms).is_ok())
    }

    fn confirm_person(&mut self, email: &str, matched: Option<&str>, code: &str, now_ms: u64) -> Option<u64> {
        let store = self.store.lock().ok()?;
        let mut throttle = self.throttle.lock().ok()?;
        throttle.check(email, now_ms).ok()?;
        let person = store.person(email)?;
        let secret = store.totp_secret(email).ok()?;
        let totp = Totp::with_defaults(secret.to_vec()).ok()?;
        // The password may have been changed since it was checked.
        let password = matched.is_some() && matched == person.password_phc.as_deref();
        let counter = totp.verify(code, now_ms / 1000, SKEW_STEPS, Some(person.last_totp_counter)).filter(|_| password);
        match counter {
            Some(_) => throttle.succeed(email),
            None => throttle.fail(email, now_ms),
        }
        counter
    }

    fn key_registered(&self, key_id: &[u8; 32]) -> bool {
        self.store.lock().map_or(true, |store| store.device_by_key(key_id).is_some())
    }

    fn preview_service(&self, bootstrap_pub: &[u8; 32], now_ms: u64) -> Option<ServicePreview> {
        let store = self.store.lock().ok()?;
        store.preview_service(bootstrap_pub, now_ms).ok().map(|(name, next_device_id)| ServicePreview { name, next_device_id })
    }

    fn enroll_service(&mut self, record: &ServiceRecord, now_ms: u64) -> Result<u64, CommitFailure> {
        let enrollment = ServiceEnrollment {
            bootstrap_pub: record.bootstrap_pub,
            device_name: &record.device_name,
            certificate: &record.certificate,
            spki_sha256: record.key_id,
            expected_device_id: Some(record.device_id),
        };
        let Ok(mut store) = self.store.lock() else { return Err(CommitFailure::Ambiguous) };
        // Enrolling uses the invitation up, so its service is read first.
        let service = store.preview_service(&record.bootstrap_pub, now_ms).ok().map(|(name, _)| name);
        let device = store.enroll_service(enrollment, now_ms).map_err(|e| classify(&e))?;
        drop(store);
        if let (Some(told), Some(name)) = (&self.service_enrolled, service) {
            told(&name, device, now_ms);
        }
        Ok(device)
    }

    fn activate(&mut self, record: &ActivationRecord, now_ms: u64) -> Result<u64, CommitFailure> {
        let Some(leaf) = record.chain.first() else { return Err(CommitFailure::Refused) };
        let activation = Activation {
            bootstrap_pub: record.bootstrap_pub,
            device_name: &record.device_name,
            certificate: leaf,
            spki_sha256: record.key_id,
            counter: record.accepted_counter,
            expected_device_id: Some(record.device_id),
            first_device: (!record.another_device)
                .then(|| FirstDevice { password_phc: record.password_phc.as_deref(), totp_secret: &record.totp_secret[..] }),
        };
        let Ok(mut store) = self.store.lock() else { return Err(CommitFailure::Ambiguous) };
        let device = match &record.external {
            None => store.activate(activation, now_ms),
            // The activation and the binding in one record (task T611i).
            Some(binding) => store.activate_external(activation, &binding.issuer, &binding.subject, now_ms),
        }
        .map_err(|e| classify(&e))?;
        if !record.another_device
            && let Ok(mut throttle) = self.throttle.lock()
        {
            // Wrong tries at the password and authenticator that a reset did away with do not count against the new
            // ones (task T468). The store is locked first and then the throttle, as at sign-in.
            throttle.reset(&record.email);
        }
        drop(store);
        if self.joining == Some(record.bootstrap_pub)
            && let Some(told) = &self.person_joined
        {
            told(&record.email, now_ms);
        }
        Ok(device)
    }
}
