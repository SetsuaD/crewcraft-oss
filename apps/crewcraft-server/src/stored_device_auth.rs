//! Sign-in and per-frame authorization for an admitted CrewCraft device. Task T223. Task T611e adds sign-in through an
//! external identity provider (`with_external`), for this device's own person only.
//!
//! While signed in (task T611j, SECURITY-DESIGN.md section 9): for a person bound to the provider, on a server with an
//! external authorizer, every request checks the person's stored authorization record by the T600 rules
//! (`crewcraft_authz`). When the record is due (10 minutes after a good answer, 60 seconds after a failed ask) the
//! authorizer is asked again (`purpose: recheck`) with no lock held, and the new record is stored before it is used. A
//! refusal (a `deny`, or no confirmation for longer than the grace) ends this session in the store, so it cannot be
//! resumed either; the person's other devices stop at their own next request, by the same record. The session layer then
//! also takes the person out of any open call, so the media server drops them at once (`DeviceAuth::revoked`, task
//! T360b4).
//!
//! Renewal (task T242, `with_renewals`): a signed-in device gets a new 90-day certificate for the key it already has.
//! The session must be live before the certificate is built and again when it is recorded; the account store records
//! it before the device sees it, and keeps admitting the certificate the request came in on until the device connects
//! with the new one (`bind`).
//!
//! A service account's device (task T620e): `bind` learns from the account store that the device is a service's. Such
//! a connection never signs in; `with_live_service` admits the device again for each request instead.

use std::ops::RangeInclusive;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crewcraft_accounts::sessions::token_hash;
use crewcraft_accounts::sign_in::{Credentials, OwnAccount, verify_own};
use crewcraft_accounts::throttle::Throttle;
use crewcraft_authz::{Access, Area, Capability, commit_decision};
use crewcraft_oidc::Identity;
use crewcraft_pki::{Claims, DeviceIssuer};
use crewcraft_proto::administration::AdminAct;
use crewcraft_proto::devices::{EndDevice, OwnDevice};
use crewcraft_proto::signin::SignIn;
use crewcraft_server_core::account_store::{AccountStore, StoreError};
use crewcraft_server_core::connection::DevicesAsk;
use crewcraft_server_core::devices::Device;
use crewcraft_server_core::durable::{DurableServer, Moderated, Moderation};
use crewcraft_server_core::look_into::Looked;
use crewcraft_server_core::new_room::{Accounts, People};
use crewcraft_server_core::service;
use crewcraft_totp::Totp;
use rand_core::{OsRng, RngCore};
use x509_parser::parse_x509_certificate;

use crate::administration::{self, Administered, Asking};
use crate::app_releases::AppReleases;
use crate::audit_file::Audit;
use crate::device_code;
use crate::device_session::{AuthError, CommittedSignIn, DeviceAuth, DevicesAnswer, Renewal};
use crate::external_signin::{ExternalSignIn, Redirect, Start};
use crate::feedback::FeedbackDesk;
use crate::link_previews::LinkPreviews;
use crate::server_look::LookFiles;
use crate::service_refusals::ServiceRefusals;

/// An opaque, server-side handle to the committed session. The client token is never retained here.
pub struct StoredSession([u8; 32]);

/// One adapter per TLS connection. All connections share the account store and the sign-in throttle.
pub struct StoredDeviceAuth {
    store: Arc<Mutex<AccountStore>>,
    throttle: Arc<Mutex<Throttle>>,
    leaf_der: Vec<u8>,
    validity: RangeInclusive<i64>,
    user: String,
    device_id: u64,
    /// The device belongs to a service account, by the account store (task T620e).
    service: bool,
    external: Option<Arc<ExternalSignIn>>,
    /// Set when the authorizer refused this person and their session was ended for it (task T360b4).
    revoked: AtomicBool,
    /// Issues this device's next certificate (task T242); `None` on a server that renews nothing.
    renewals: Option<DeviceIssuer>,
    /// Where a service's refused requests are counted (task T620j); `None` counts nothing.
    refusals: Option<Arc<ServiceRefusals>>,
    /// The versions of the app this server's people should have (task T413a); `None` tells an app nothing.
    apps: Option<Arc<AppReleases>>,
    /// Where what people say about the app goes (task T506); `None` takes none.
    feedback: Option<Arc<FeedbackDesk>>,
    links: Option<Arc<LinkPreviews>>,
    /// How the organization wants the app to look (task T653).
    look: Option<Arc<LookFiles>>,
    /// Where deleting someone else's message is recorded (task T477); `None` records nothing.
    audit: Option<Arc<Audit>>,
}

impl StoredDeviceAuth {
    /// Record in `audit` when this person deletes what someone else wrote (task T477).
    pub fn with_audit(mut self, audit: Arc<Audit>) -> Self {
        self.audit = Some(audit);
        self
    }

    /// Count this service's refused requests in `refusals`, which `health` shows (task T620j).
    pub fn with_service_refusals(mut self, refusals: Arc<ServiceRefusals>) -> Self {
        self.refusals = Some(refusals);
        self
    }

    /// Also offer sign-in through an external identity provider (task T611e).
    pub fn with_external(mut self, external: Arc<ExternalSignIn>) -> Self {
        self.external = Some(external);
        self
    }

    /// Also renew this device's certificate when it asks (task T242).
    pub fn with_renewals(mut self, issuer: DeviceIssuer) -> Self {
        self.renewals = Some(issuer);
        self
    }

    /// Tell this device's app about a newer version in `apps` (task T413a).
    pub fn with_apps(mut self, apps: Option<Arc<AppReleases>>) -> Self {
        self.apps = apps;
        self
    }

    /// Say how the organization wants the app to look (task T653).
    pub fn with_look(mut self, look: Option<Arc<LookFiles>>) -> Self {
        self.look = look;
        self
    }

    /// Look behind links with `links` (task T579).
    pub fn with_link_previews(mut self, links: Option<Arc<LinkPreviews>>) -> Self {
        self.links = links;
        self
    }

    /// Pass what people say about the app on to `feedback` (task T506).
    pub fn with_feedback(mut self, feedback: Option<Arc<FeedbackDesk>>) -> Self {
        self.feedback = feedback;
        self
    }

    /// Bind the exact certificate whose chain and proof of possession the TLS admission layer verified.
    pub fn bind(store: Arc<Mutex<AccountStore>>, throttle: Arc<Mutex<Throttle>>, verified_peer_der: &[u8], now_ms: u64) -> Result<Self, AuthError> {
        let (remaining, certificate) = parse_x509_certificate(verified_peer_der).map_err(|_| AuthError::UnauthorizedDevice)?;
        let validity = certificate.validity().not_before.timestamp()..=certificate.validity().not_after.timestamp();
        if !remaining.is_empty() || !validity.contains(&unix_seconds(now_ms)) {
            return Err(AuthError::UnauthorizedDevice);
        }
        let (device, service) = {
            let mut store = store.lock().map_err(|_| AuthError::Unavailable)?;
            let device = enrolled_device(&mut store, verified_peer_der, now_ms)?;
            // A device that connects with its renewed certificate has it: the one before stops being good (task T242).
            store.settle_renewal(verified_peer_der, now_ms).map_err(|_| AuthError::Unavailable)?;
            let service = service::name_of(&device.user).is_some_and(|name| store.service(name).is_some());
            (device, service)
        };
        Ok(Self {
            store,
            throttle,
            leaf_der: verified_peer_der.to_vec(),
            validity,
            user: device.user,
            device_id: device.id,
            service,
            external: None,
            revoked: AtomicBool::new(false),
            renewals: None,
            refusals: None,
            apps: None,
            feedback: None,
            links: None,
            look: None,
            audit: None,
        })
    }
}

impl DeviceAuth for StoredDeviceAuth {
    type Session = StoredSession;

    fn sign_in(&self, credentials: SignIn<'_>, now_ms: u64) -> Result<Option<CommittedSignIn<Self::Session>>, AuthError> {
        if !self.validity.contains(&unix_seconds(now_ms)) {
            return Err(AuthError::UnauthorizedDevice);
        }
        let mut store = self.store.lock().map_err(|_| AuthError::Unavailable)?;
        let device = enrolled_device(&mut store, &self.leaf_der, now_ms)?;
        if device.id != self.device_id || device.user != self.user {
            return Err(AuthError::UnauthorizedDevice);
        }

        let mut throttle = self.throttle.lock().map_err(|_| AuthError::Unavailable)?;
        if throttle.check(&self.user, now_ms).is_err() {
            return Ok(None);
        }
        let person = store.person(&self.user).ok_or(AuthError::Unavailable)?;
        let secret = store.totp_secret(&self.user).map_err(|_| AuthError::Unavailable)?;
        let totp = Totp::with_defaults(secret.to_vec()).map_err(|_| AuthError::Unavailable)?;
        let account = person.password_phc.as_deref().map(|password_hash| OwnAccount {
            email: &self.user,
            password_hash,
            totp: &totp,
            last_totp_counter: Some(person.last_totp_counter),
        });
        let credentials = Credentials { email: credentials.email, password: credentials.password, code: credentials.code };
        let Some(verified) = verify_own(Some(&self.user), account.as_ref(), credentials, now_ms / 1000) else {
            throttle.fail(&self.user, now_ms);
            return Ok(None);
        };

        let mut random = [0; 32];
        OsRng.try_fill_bytes(&mut random).map_err(|_| AuthError::Unavailable)?;
        let token = store.sign_in(random, &self.user, self.device_id, verified.accepted_counter, now_ms).map_err(|_| AuthError::Unavailable)?;
        throttle.succeed(&self.user);
        let session = StoredSession(token_hash(&token));
        Ok(Some(CommittedSignIn { user: self.user.clone(), token, session }))
    }

    fn resume(&self, token: &str, now_ms: u64) -> Result<Option<CommittedSignIn<Self::Session>>, AuthError> {
        if !self.validity.contains(&unix_seconds(now_ms)) {
            return Err(AuthError::UnauthorizedDevice);
        }
        let mut store = self.store.lock().map_err(|_| AuthError::Unavailable)?;
        if !store.healthy() {
            return Err(AuthError::Unavailable);
        }
        let hash = token_hash(token);
        let Some(live) = store.resume_session_by_hash(&hash, &self.leaf_der, now_ms) else {
            return Ok(None);
        };
        if live.user != self.user || live.device != self.device_id.to_string() {
            return Ok(None);
        }
        Ok(Some(CommittedSignIn { user: self.user.clone(), token: token.to_owned(), session: StoredSession(hash) }))
    }

    fn end(&self, token: &str, now_ms: u64) -> Result<bool, AuthError> {
        let mut store = self.store.lock().map_err(|_| AuthError::Unavailable)?;
        store.end_session_by_hash(&token_hash(token), &self.leaf_der, now_ms).map_err(|_| AuthError::Unavailable)
    }

    fn begin_external(&self, now_ms: u64) -> Result<Option<Start>, AuthError> {
        let Some(external) = &self.external else { return Ok(None) };
        if !self.validity.contains(&unix_seconds(now_ms)) {
            return Err(AuthError::UnauthorizedDevice);
        }
        {
            let mut store = self.store.lock().map_err(|_| AuthError::Unavailable)?;
            let device = enrolled_device(&mut store, &self.leaf_der, now_ms)?;
            if device.id != self.device_id || device.user != self.user {
                return Err(AuthError::UnauthorizedDevice);
            }
        }
        let mut random = [0; 32];
        OsRng.try_fill_bytes(&mut random).map_err(|_| AuthError::Unavailable)?;
        Ok(external.begin(self.device_id, random, now_ms).ok())
    }

    fn finish_external(
        &self,
        code: &str,
        verifier: &str,
        redirect_uri: &str,
        now_ms: u64,
    ) -> Result<Option<CommittedSignIn<Self::Session>>, AuthError> {
        let Some(external) = &self.external else { return Ok(None) };
        if !self.validity.contains(&unix_seconds(now_ms)) {
            return Err(AuthError::UnauthorizedDevice);
        }
        let mut store = self.store.lock().map_err(|_| AuthError::Unavailable)?;
        let device = enrolled_device(&mut store, &self.leaf_der, now_ms)?;
        if device.id != self.device_id || device.user != self.user {
            return Err(AuthError::UnauthorizedDevice);
        }
        let mut throttle = self.throttle.lock().map_err(|_| AuthError::Unavailable)?;
        if throttle.check(&self.user, now_ms).is_err() {
            return Ok(None);
        }
        let mut random = [0; 32];
        OsRng.try_fill_bytes(&mut random).map_err(|_| AuthError::Unavailable)?;
        match external.finish(&mut store, &self.user, self.device_id, Redirect { code, verifier, redirect_uri }, random, now_ms) {
            Ok(token) => {
                throttle.succeed(&self.user);
                let session = StoredSession(token_hash(&token));
                Ok(Some(CommittedSignIn { user: self.user.clone(), token, session }))
            }
            Err(_) => {
                throttle.fail(&self.user, now_ms);
                Ok(None)
            }
        }
    }

    fn device(&self) -> Option<u64> {
        Some(self.device_id)
    }

    fn revoked(&self) -> bool {
        self.revoked.load(Ordering::Acquire)
    }

    fn with_live_session<T>(&self, session: &Self::Session, now_ms: u64, action: impl FnOnce() -> T) -> Result<Option<T>, AuthError> {
        self.with_live_people(session, now_ms, |_| action())
    }

    fn service(&self) -> Option<&str> {
        self.service.then_some(self.user.as_str())
    }

    fn service_refused(&self, code: u16) {
        if let (Some(refusals), Some(name)) = (&self.refusals, service::name_of(&self.user).filter(|_| self.service)) {
            refusals.count(name, code);
        }
    }

    // An audit log that cannot be written does not bring the message back: `health` says what it could not record.
    fn moderated(&self, done: &Moderated, now_ms: u64) {
        if let Some(audit) = &self.audit {
            let what = match done.what {
                Moderation::Deleted => "message.delete",
                Moderation::ReadVersions => "message.versions",
                Moderation::ClosedReport => "report.close",
                Moderation::MadeLink => "link.make",
                Moderation::EndedLink => "link.end",
                Moderation::OpenedLink => "link.open",
                Moderation::SavedByLink => "link.save",
            };
            let _ = audit.record(&self.user, &[what, &done.room, &done.target.to_string(), "by", &done.author], now_ms);
        }
    }

    fn looked(&self, looked: &Looked, now_ms: u64) -> bool {
        let Some(audit) = &self.audit else { return false };
        let recorded = match looked {
            Looked::AtRooms { words } if words.is_empty() => audit.record(&self.user, &["room.list"], now_ms),
            Looked::AtRooms { words } => audit.record(&self.user, &["room.list", words], now_ms),
            Looked::Into { room, called, cursors } => {
                let read = cursors.map_or("nothing".to_owned(), |(oldest, newest)| format!("{oldest}-{newest}"));
                audit.record(&self.user, &["room.read", room, &read, "in", called], now_ms)
            }
        };
        recorded.is_ok()
    }

    // The people are whom a notice may go to (task T621).
    fn with_live_service<T>(&self, now_ms: u64, action: impl FnOnce(&dyn People) -> T) -> Result<Option<T>, AuthError> {
        let authorizer = self.asks_authorizer();
        self.with_live_service_store(now_ms, |store| action(&Accounts { store: &*store, authorizer }))
    }

    fn renew_service(&self, csr: &[u8], now_ms: u64) -> Result<Option<Renewal>, AuthError> {
        self.renew_for(&Holder::Service, csr, now_ms)
    }

    fn with_live_people<T>(&self, session: &Self::Session, now_ms: u64, action: impl FnOnce(&dyn People) -> T) -> Result<Option<T>, AuthError> {
        let authorizer = self.asks_authorizer();
        self.with_live_store(session, now_ms, |store| action(&Accounts { store: &*store, authorizer }))
    }

    fn app_offer(&self, platform: &str, version: &str) -> Option<crewcraft_proto::app_update::Offer> {
        self.apps.as_ref()?.offer(platform, version)
    }

    fn app_part(&self, part: &crewcraft_proto::app_update::PackagePart) -> Option<Vec<u8>> {
        self.apps.as_ref()?.part(part)
    }

    fn server_look(&self, groups: &[String]) -> crewcraft_proto::server_look::ServerLook {
        self.look.as_ref().map(|files| files.look(groups)).unwrap_or_default()
    }

    fn looks_at_links(&self) -> bool {
        self.links.is_some()
    }

    fn behind_links(&self, user: &str, addresses: &[String], now_ms: u64) -> Vec<crewcraft_proto::link_previews::Looked> {
        let Some(links) = &self.links else { return vec![crewcraft_proto::link_previews::Looked::Nothing; addresses.len()] };
        links.look(user, addresses, now_ms)
    }

    fn takes_feedback(&self) -> bool {
        self.feedback.is_some()
    }

    fn pass_on(&self, user: &str, feedback: &crewcraft_proto::feedback::Feedback, now_ms: u64) -> crewcraft_proto::feedback::Answer {
        self.feedback.as_ref().map_or(crewcraft_proto::feedback::Answer::Unreachable, |desk| desk.pass_on(user, feedback, now_ms))
    }

    fn own_devices(&self, session: &Self::Session, ask: DevicesAsk, now_ms: u64) -> Result<Option<DevicesAnswer>, AuthError> {
        self.with_live_store(session, now_ms, |store| self.answer_devices(store, ask, now_ms))?.transpose()
    }

    fn administers(&self) -> bool {
        self.store.lock().is_ok_and(|store| store.administers(&self.user, self.asks_authorizer()))
    }

    fn administer(
        &self,
        session: &Self::Session,
        act: &AdminAct,
        rooms: &Mutex<DurableServer>,
        now_ms: u64,
    ) -> Result<Option<Administered>, AuthError> {
        let (authorizer, organization) = (self.asks_authorizer(), self.external.is_some());
        let asking = Asking { user: &self.user, authorizer, organization, audit: self.audit.as_deref(), rooms, look: self.look.as_deref(), now_ms };
        self.with_live_store(session, now_ms, |store| administration::administer(store, &asking, act))
    }

    fn renew(&self, session: &Self::Session, csr: &[u8], now_ms: u64) -> Result<Option<Renewal>, AuthError> {
        self.renew_for(&Holder::Session(session), csr, now_ms)
    }
}

/// Whose certificate is renewed: a person's device, in its signed-in session, or a service's device, which has none
/// (task T620h).
enum Holder<'a> {
    Session(&'a StoredSession),
    Service,
}

impl StoredDeviceAuth {
    /// Check that `holder` is still let in at `now_ms`, then run `action` on the account store while it is held.
    fn with_live_holder<T>(&self, holder: &Holder<'_>, now_ms: u64, action: impl FnOnce(&mut AccountStore) -> T) -> Result<Option<T>, AuthError> {
        match holder {
            Holder::Session(session) => self.with_live_store(session, now_ms, action),
            Holder::Service => self.with_live_service_store(now_ms, action),
        }
    }

    /// For a service's device: admit it again at `now_ms`, then run `action` on the account store while it is held.
    /// `Ok(None)` without running it for a person's device, a revoked device, a removed service or a certificate past
    /// its end.
    fn with_live_service_store<T>(&self, now_ms: u64, action: impl FnOnce(&mut AccountStore) -> T) -> Result<Option<T>, AuthError> {
        if !self.service || !self.validity.contains(&unix_seconds(now_ms)) {
            return Ok(None);
        }
        let mut store = self.store.lock().map_err(|_| AuthError::Unavailable)?;
        if !store.healthy() {
            return Err(AuthError::Unavailable);
        }
        match store.admit(&self.leaf_der, now_ms) {
            Ok(device) if device.id == self.device_id && device.user == self.user => {}
            _ => return Ok(None),
        }
        // The account guard stays live until the admitted operation returns.
        Ok(Some(action(&mut store)))
    }

    /// A new certificate for this device's own key (tasks T242, T620h), recorded before it is returned. `Ok(None)`
    /// when `holder` is no longer let in.
    fn renew_for(&self, holder: &Holder<'_>, csr: &[u8], now_ms: u64) -> Result<Option<Renewal>, AuthError> {
        let Some(issuer) = &self.renewals else {
            return Ok(Some(Renewal::Refused));
        };
        let Some(claimed) = self.with_live_holder(holder, now_ms, |store| store.renewal_claims(&self.leaf_der, now_ms))? else {
            return Ok(None);
        };
        let device = match claimed {
            Ok(device) => device,
            Err(StoreError::RenewedTooSoon) => return Ok(Some(Renewal::TooSoon)),
            Err(_) => return Ok(Some(Renewal::Refused)),
        };
        // Signing takes time: no lock is held for it. The person and the device come from the server's own record of
        // the certificate this connection presented; the request supplies only its key, and the store refuses any key
        // but the device's own.
        let claims = Claims { person: &device.user, device_id: device.id };
        let Ok(issued) = issuer.prepare_device(csr, &claims, now_ms) else {
            return Ok(Some(Renewal::Refused));
        };
        let (Some(issuer_certificate), Ok(not_after)) = (issued.chain.get(1).cloned(), u64::try_from(issued.not_after)) else {
            return Err(AuthError::Unavailable);
        };
        // Recorded before the device sees it, and only if the session, or the service's device, is still let in now.
        let Some(recorded) =
            self.with_live_holder(holder, now_ms, |store| store.renew_device(&self.leaf_der, &issued.certificate, issued.key_id, now_ms))?
        else {
            return Ok(None);
        };
        match recorded {
            Ok(()) => Ok(Some(Renewal::Issued { certificate: issued.certificate, issuer_certificate, not_after })),
            Err(StoreError::RenewedTooSoon) => Ok(Some(Renewal::TooSoon)),
            Err(StoreError::Append(_) | StoreError::Poisoned) => Err(AuthError::Unavailable),
            Err(_) => Ok(Some(Renewal::Refused)),
        }
    }

    /// List this person's own devices, end some of them, or invite another (tasks T469, T630). The person is the server's own record of this
    /// connection's certificate, never something the request says.
    fn answer_devices(&self, store: &mut AccountStore, ask: DevicesAsk, now_ms: u64) -> Result<DevicesAnswer, AuthError> {
        let this = |device: &OwnDevice| device.number == self.device_id;
        let end = match ask {
            DevicesAsk::List => {
                let listed = store.own_devices(&self.user, now_ms).into_iter();
                return Ok(DevicesAnswer::Listed(listed.map(|device| OwnDevice { this: this(&device), ..device }).collect()));
            }
            DevicesAsk::End(end) => end,
            DevicesAsk::Code(code) => {
                let asking =
                    device_code::Asking { user: &self.user, code, organization: self.external.is_some(), audit: self.audit.as_deref(), now_ms };
                return Ok(match device_code::invite(store, &self.throttle, &asking) {
                    Ok(invitation) => DevicesAnswer::Invited(invitation),
                    Err(code) => DevicesAnswer::Refused(code),
                });
            }
        };
        let ended = match end {
            EndDevice::SignOut(number) | EndDevice::Remove(number) if number == self.device_id => return Ok(DevicesAnswer::ThisDevice),
            EndDevice::SignOut(number) => store.sign_out_device(&self.user, number, now_ms).map(u64::from),
            EndDevice::SignOutOthers => {
                let others = store.own_devices(&self.user, now_ms).into_iter().filter(|device| !this(device));
                others.map(|device| store.sign_out_device(&self.user, device.number, now_ms).map(u64::from)).sum()
            }
            EndDevice::Remove(number) => store.revoke_device(&self.user, number).map(u64::from),
        };
        match ended {
            // A device that was removed before is as good as none.
            Ok(0) if matches!(end, EndDevice::Remove(_)) => Ok(DevicesAnswer::NoSuchDevice),
            Ok(ended) => Ok(DevicesAnswer::Ended(ended)),
            Err(StoreError::Device(_)) => Ok(DevicesAnswer::NoSuchDevice),
            Err(_) => Err(AuthError::Unavailable),
        }
    }

    /// Whether an external authorizer decides who may use the server, besides having an account.
    fn asks_authorizer(&self) -> bool {
        self.external.as_ref().is_some_and(|external| external.authorizer().is_some())
    }

    /// Check that `session` and this device are still authorized at `now_ms`, then run `action` on the account store
    /// while it is held. `Ok(None)` without running it when they are not.
    fn with_live_store<T>(&self, session: &StoredSession, now_ms: u64, action: impl FnOnce(&mut AccountStore) -> T) -> Result<Option<T>, AuthError> {
        if !self.validity.contains(&unix_seconds(now_ms)) {
            return Ok(None);
        }
        if !self.still_authorized(session, now_ms)? {
            return Ok(None);
        }
        let mut store = self.store.lock().map_err(|_| AuthError::Unavailable)?;
        if !store.healthy() {
            return Err(AuthError::Unavailable);
        }
        let Some(live) = store.continue_session_by_hash(&session.0, &self.leaf_der, now_ms) else {
            return Ok(None);
        };
        if live.user != self.user || live.device != self.device_id.to_string() {
            return Ok(None);
        }
        // Keep the account guard live until the authorized operation returns.
        let result = action(&mut store);
        drop(store);
        Ok(Some(result))
    }

    /// Whether this person may still use the session by the external authorizer (task T611j). Always true for a person
    /// not bound to the provider, or on a server without an authorizer. A refusal ends this session in the store.
    fn still_authorized(&self, session: &StoredSession, now_ms: u64) -> Result<bool, AuthError> {
        let Some(authorizer) = self.external.as_ref().and_then(|external| external.authorizer()) else { return Ok(true) };
        let now = now_ms / 1000;
        let (record, identity) = {
            let store = self.store.lock().map_err(|_| AuthError::Unavailable)?;
            let Some((issuer, subject)) = store.external_of(&self.user) else { return Ok(true) };
            let identity = Identity {
                issuer: issuer.to_owned(),
                subject: subject.to_owned(),
                email: Some(self.user.clone()),
                email_verified: false,
                name: None,
                amr: Vec::new(),
            };
            (store.authorization(&self.user).cloned().unwrap_or_default(), identity)
        };
        let access = if now < record.next_check_at {
            record.current(Area::Staff, now)
        } else {
            // The authorizer may be slow or unreachable: it is asked with no lock held.
            let answer = authorizer.ask(&identity, "recheck");
            let mut store = self.store.lock().map_err(|_| AuthError::Unavailable)?;
            // Another connection of this person may have stored a newer record meanwhile: build on what is stored now.
            let current = store.authorization(&self.user).cloned().unwrap_or_default();
            let (next, access) = current.recheck(&answer, Area::Staff, now);
            commit_decision(&mut *store, &self.user, &next, access)
        };
        match access {
            Access::Allowed(capabilities) if capabilities.has(Capability::Use) => Ok(true),
            _ => {
                self.revoked.store(true, Ordering::Release);
                let mut store = self.store.lock().map_err(|_| AuthError::Unavailable)?;
                let _ = store.end_session_by_hash(&session.0, &self.leaf_der, now_ms);
                Ok(false)
            }
        }
    }
}

fn enrolled_device(store: &mut AccountStore, leaf_der: &[u8], now_ms: u64) -> Result<Device, AuthError> {
    if !store.healthy() {
        return Err(AuthError::Unavailable);
    }
    store.admit(leaf_der, now_ms).map_err(|_| AuthError::UnauthorizedDevice)
}

fn unix_seconds(now_ms: u64) -> i64 {
    (now_ms / 1000) as i64
}
