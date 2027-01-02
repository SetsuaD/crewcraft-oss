//! T637: one link for a whole organization. Whoever the identity provider signs in, with an address it vouches for at one
//! of the link's domains, gets an account; everybody else gets nothing and nothing is written. Against the real account
//! store, with a provider played by the test.
#![allow(clippy::unwrap_used, clippy::panic)]

mod common;

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use common::*;
use crewcraft_bootstrap::{
    BootstrapConnection, ERR_EXTERNAL_REFUSED, ERR_HAS_ACCOUNT, EnrollmentStart, ExternalEnrollment, Output, VerifiedIdentity,
};
use crewcraft_proto::bootstrap::{BootstrapRequest, BootstrapResponse};
use crewcraft_server_core::joining::{JoiningLink, domain};

const ISSUER: &str = "https://id.example.org/";
const LINK: [u8; 32] = [9; 32];
const DAY: u64 = 24 * HOUR;

/// Signs in whoever the code names: `subject/address`, or `subject/address/unverified`. Each attempt has its own nonce,
/// which only it can finish with.
#[derive(Default)]
struct Provider {
    attempts: Mutex<HashSet<[u8; 32]>>,
    /// Done once, while somebody is signing in.
    meanwhile: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl ExternalEnrollment for Provider {
    fn begin(&self, key: &[u8; 32], _: u64) -> Option<EnrollmentStart> {
        assert!(self.attempts.lock().unwrap().insert(*key), "two people under one key");
        Some(EnrollmentStart {
            issuer: ISSUER.into(),
            client_id: "chat".into(),
            authorization_endpoint: "https://id.example.org/authorize/".into(),
            nonce: "A".repeat(43),
        })
    }

    fn verify(&self, key: &[u8; 32], code: &str, _: &str, _: &str, _: u64) -> Option<VerifiedIdentity> {
        if let Some(meanwhile) = self.meanwhile.lock().unwrap().take() {
            meanwhile();
        }
        self.attempts.lock().unwrap().take(key)?;
        let mut words = code.split('/');
        let (subject, email) = (words.next()?.to_owned(), words.next()?.to_owned());
        Some(VerifiedIdentity { issuer: ISSUER.into(), subject, email: Some(email), email_verified: words.next().is_none() })
    }
}

struct Office {
    world: World<MemLog>,
    log: MemLog,
    joined: Arc<Mutex<Vec<String>>>,
    provider: Arc<Provider>,
}

impl Office {
    /// A server whose link is for everybody at example.org and example.net, for one day.
    fn new() -> Self {
        let log = MemLog::default();
        let mut store = mem_store(&log);
        let (parts, now) = (parts(), real_now_ms());
        store.set_joining(Some(link(LINK, now))).unwrap();
        let secrets: Vec<[u8; 20]> = (1..40).map(|n| [n; 20]).collect();
        let joined = Arc::<Mutex<Vec<String>>>::default();
        let told = Arc::clone(&joined);
        let provider = Arc::<Provider>::default();
        let services = crewcraft_bootstrap::StoreServices::new(store, env_at(now, &secrets))
            .on_person_joined(move |email, _| told.lock().unwrap().push(email.to_owned()));
        let enroller = crewcraft_bootstrap::Enroller::new(parts.authority, services).with_external(provider.clone());
        let world = World { enroller, bootstrap_key: parts.bootstrap_key, key: LINK, root_cert: parts.root_cert, secret: parts.secret };
        Self { world, log, joined, provider }
    }

    fn begin(&mut self) -> BootstrapConnection {
        let mut conn = connection(&self.world);
        let redeem = frame_of(1, &BootstrapRequest::RedeemExternal { device_name: "laptop".into(), csr: device_csr().1 });
        let out = conn.receive(&mut self.world.enroller, &redeem);
        assert!(matches!(only(&out), BootstrapResponse::ExternalStart { .. }));
        // The limit on new connections has nothing to do with the link.
        self.world.advance(2_000);
        conn
    }

    fn finish(&mut self, conn: &mut BootstrapConnection, who: &str) -> Output {
        let confirm =
            BootstrapRequest::ConfirmExternal { code: who.into(), verifier: "A".repeat(43), redirect_uri: "http://127.0.0.1:5/callback".into() };
        conn.receive(&mut self.world.enroller, &frame_of(2, &confirm))
    }

    fn join(&mut self, who: &str) -> Output {
        let mut conn = self.begin();
        self.finish(&mut conn, who)
    }

    /// Somebody who gets nothing, and leaves nothing behind.
    fn refused(&mut self, who: &str, code: u16) {
        let before = self.log.len();
        let out = self.join(who);
        assert_eq!((out.open, only(&out)), (false, BootstrapResponse::Error { code }), "{who}");
        assert_eq!((self.log.len(), self.world.enroller.staged_count()), (before, 0), "{who}");
    }

    fn people(&self) -> Vec<String> {
        let store = self.world.enroller.services().store();
        ["ana@example.org", "bo@example.net", "cy@example.org"].into_iter().filter(|email| store.person(email).is_some()).map(str::to_owned).collect()
    }
}

fn link(bootstrap_pub: [u8; 32], now: u64) -> JoiningLink {
    JoiningLink { bootstrap_pub, domains: vec!["example.org".into(), "example.net".into()], made_ms: now, expires_ms: now + DAY }
}

fn only(out: &Output) -> BootstrapResponse {
    let mut all = replies(&out.bytes);
    assert_eq!(all.len(), 1, "expected exactly one reply, got {all:?}");
    all.remove(0).1
}

fn activated(out: &Output) -> bool {
    matches!(only(out), BootstrapResponse::Activated { .. })
}

#[test]
fn people_join_with_one_link_also_at_the_same_time() {
    let mut office = Office::new();
    let (mut ana, mut bo) = (office.begin(), office.begin());
    assert!(activated(&office.finish(&mut bo, "sub-bo/Bo@Example.net")));
    assert!(activated(&office.finish(&mut ana, "sub-ana/ana@example.org")));
    assert_eq!(office.people(), ["ana@example.org", "bo@example.net"]);
    assert_eq!(*office.joined.lock().unwrap(), ["bo@example.net", "ana@example.org"]);
    // Somebody the administrator named before is someone new here too.
    office.world.enroller.services_mut().store_mut().expect_person("cy@example.org").unwrap();
    assert!(activated(&office.join("sub-cy/cy@example.org")));

    // The next start knows the people, whom the provider said they are, and the link.
    let store = crewcraft_server_core::account_store::AccountStore::from_records(MemLog::default(), service_key(), office.log.records()).unwrap();
    assert_eq!(store.person_for_external(ISSUER, "sub-bo"), Some("bo@example.net"));
    assert!(store.joins(&LINK, office.world.now()));
}

#[test]
fn everybody_else_gets_nothing() {
    let mut office = Office::new();
    let elsewhere = format!("sub-eve/eve@mail.{}", "example.org");
    for stranger in ["sub-eve/eve@example.com", elsewhere.as_str(), "sub-eve/eve@example.org/unverified", "sub-eve/nobody"] {
        office.refused(stranger, ERR_EXTERNAL_REFUSED);
    }
    assert!(activated(&office.join("sub-ana/ana@example.org")));
    // A second device, a second address for the same person, and somebody else who was given the address.
    for ana in ["sub-ana/ana@example.org", "sub-ana/cy@example.org", "sub-new/ana@example.org"] {
        office.refused(ana, ERR_HAS_ACCOUNT);
    }
    assert_eq!(office.people(), ["ana@example.org"]);
    // Who started over is new again.
    office.world.enroller.services_mut().store_mut().reset_person("ana@example.org").unwrap();
    assert!(activated(&office.join("sub-ana/ana@example.org")));
}

#[test]
fn a_link_that_ended_lets_nobody_in() {
    // Ended, replaced, or run out, also for somebody who is just signing in at the provider.
    let ends: [fn(&mut Office); 3] = [
        |office| assert!(office.world.enroller.services_mut().store_mut().set_joining(None).unwrap()),
        |office| {
            let now = office.world.now();
            office.world.enroller.services_mut().store_mut().set_joining(Some(link([8; 32], now))).unwrap();
        },
        |office| office.world.advance(DAY),
    ];
    for end in ends {
        let mut office = Office::new();
        let mut ana = office.begin();
        end(&mut office);
        let now = office.world.now();
        assert!(!office.world.enroller.services().store().joins(&LINK, now));
        let out = office.finish(&mut ana, "sub-ana/ana@example.org");
        assert!(!out.open && replies(&out.bytes).iter().all(|(_, reply)| !matches!(reply, BootstrapResponse::Activated { .. })));
        let mut late = connection(&office.world);
        let redeem = frame_of(1, &BootstrapRequest::RedeemExternal { device_name: "laptop".into(), csr: device_csr().1 });
        let out = late.receive(&mut office.world.enroller, &redeem);
        assert!(!out.open && out.bytes.is_empty());
        assert_eq!(office.people(), Vec::<String>::new());
    }
    // Replaced while the provider was asked.
    let mut office = Office::new();
    let (store, now) = (office.world.enroller.services().shared(), office.world.now());
    *office.provider.meanwhile.lock().unwrap() = Some(Box::new(move || {
        store.lock().unwrap().set_joining(Some(link([8; 32], now))).unwrap();
    }));
    assert_eq!(only(&office.join("sub-ana/ana@example.org")), BootstrapResponse::Error { code: ERR_EXTERNAL_REFUSED });
    assert_eq!(office.people(), Vec::<String>::new());
    // Nothing to end is not an error, and writes nothing.
    let mut office = Office::new();
    let mut store = office.world.enroller.services_mut().store_mut();
    assert_eq!((store.set_joining(None), store.set_joining(None)), (Ok(true), Ok(false)));
}

#[test]
fn unfinished_attempts_do_not_pile_up() {
    let mut office = Office::new();
    for _ in 0..3 {
        office.begin();
    }
    assert_eq!(office.world.enroller.staged_count(), 3);
    office.world.advance(HOUR);
    office.begin();
    assert_eq!(office.world.enroller.staged_count(), 1);
}

#[test]
fn a_link_is_for_whole_domains() {
    for given in ["example.org", "@Example.org", " example.org "] {
        assert_eq!(domain(given).as_deref(), Some("example.org"), "{given:?}");
    }
    for bad in ["", "@", "a@example.org", "example org", "*"] {
        assert_eq!(domain(bad), None, "{bad:?}");
    }
    let mut office = Office::new();
    let mut store = office.world.enroller.services_mut().store_mut();
    for domains in [vec![], vec!["Example.org".to_owned()], vec!["example.org".to_owned(); 11]] {
        assert!(store.set_joining(Some(JoiningLink { domains, ..link(LINK, 1) })).is_err());
    }
}
