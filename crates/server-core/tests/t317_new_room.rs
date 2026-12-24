//! T317: group rooms made by the people who use them, and who can be found and put in one.
#![allow(clippy::unwrap_used)]

use std::path::PathBuf;

use crewcraft_authz::{Capabilities, Grant, Ledger, Record};
use crewcraft_proto::new_room::{FoundPeople, MAX_PEOPLE, encode_people};
use crewcraft_server_core::account_store::{AccountStore, Activation, FirstDevice};
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::invites::Invite;
use crewcraft_server_core::new_room::{Accounts, MAX_ROOMS_A_DAY, NewRoomError, People};
use crewcraft_server_core::room::Role;
use crewcraft_server_core::seal::ServiceKey;

const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";
const DAY_MS: u64 = 86_400_000;
const NOW: u64 = 1_800_000_000_000;

/// A file that goes when the test does.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("crewcraft-t317-{name}-{}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Everyone whose address ends in `example.org`.
struct Everyone;

impl People for Everyone {
    fn includes(&self, email: &str) -> bool {
        email.ends_with("@example.org")
    }

    fn find(&self, _: &str, _: &str) -> FoundPeople {
        FoundPeople::default()
    }
}

fn names(people: &[&str]) -> Vec<String> {
    people.iter().map(|person| (*person).to_owned()).collect()
}

fn store(scratch: &Scratch, people: &[&str]) -> AccountStore {
    let mut store = AccountStore::create(&scratch.0, ServiceKey::from_bytes([7; 32])).unwrap();
    for (n, email) in (1u8..).zip(people) {
        store.issue_invite(Invite { email: (*email).into(), bootstrap_pub: [n; 32], expires_ms: NOW + DAY_MS }, NOW).unwrap();
        let first = Activation {
            bootstrap_pub: [n; 32],
            device_name: "laptop",
            certificate: &[0x30, 0x82, n, n],
            spki_sha256: [n + 100; 32],
            counter: 1000 + u64::from(n),
            first_device: Some(FirstDevice { password_phc: Some("$argon2id$synthetic"), totp_secret: b"synthetic-totp-AAAAA" }),
            expected_device_id: None,
        };
        store.activate(first, NOW + 1).unwrap();
    }
    store
}

#[test]
fn a_new_room_has_its_maker_and_the_people_picked_and_keeps_them_after_a_restart() {
    let scratch = Scratch::new("restart");
    let mut server = DurableServer::open(&scratch.0).unwrap();
    // Someone picked twice, and the maker picked too, are in it once.
    let room = server.create_group(ANA, "  Summer plans ", &names(&[BO, ANA, CY, BO]), &Everyone, NOW).unwrap();
    let again = server.create_group(BO, "Summer plans", &[], &Everyone, NOW).unwrap();
    assert_ne!(room, again, "a second room of the same name is another room");
    let expected = vec![(ANA.to_owned(), Role::Owner), (BO.to_owned(), Role::Member), (CY.to_owned(), Role::Member)];
    assert_eq!(server.server().room(&room).unwrap().members(), expected);
    drop(server);

    let mut server = DurableServer::open(&scratch.0).unwrap();
    assert_eq!(server.server().room(&room).unwrap().members(), expected);
    server.post(&room, CY, "hello", NOW).unwrap();
}

#[test]
fn a_refused_room_changes_nothing() {
    let scratch = Scratch::new("refused");
    let mut server = DurableServer::open(&scratch.0).unwrap();
    assert!(matches!(server.create_group(ANA, " \t ", &names(&[BO]), &Everyone, NOW), Err(NewRoomError::BadName(_))));
    assert_eq!(server.create_group(ANA, "Plans", &names(&[BO, "bo@example.com"]), &Everyone, NOW), Err(NewRoomError::NoSuchPerson));
    assert!(server.server().rooms_of(ANA).is_empty() && server.server().rooms_of(BO).is_empty());
}

#[test]
fn one_person_makes_only_so_many_rooms_a_day_across_restarts() {
    let scratch = Scratch::new("limit");
    let mut server = DurableServer::open(&scratch.0).unwrap();
    for n in 0..MAX_ROOMS_A_DAY {
        server.create_group(ANA, &format!("Room {n}"), &[], &Everyone, NOW + n as u64).unwrap();
    }
    drop(server);
    let mut server = DurableServer::open(&scratch.0).unwrap();
    assert_eq!(server.create_group(ANA, "One more", &[], &Everyone, NOW + 1_000), Err(NewRoomError::TooMany));
    server.create_group(BO, "Another person's", &[], &Everyone, NOW + 1_000).unwrap();
    // A day after the first one there is room for one again.
    server.create_group(ANA, "The next day", &[], &Everyone, NOW + DAY_MS).unwrap();
    assert_eq!(server.create_group(ANA, "Too soon", &[], &Everyone, NOW + DAY_MS), Err(NewRoomError::TooMany));
}

#[test]
fn people_are_found_by_any_part_of_their_address_in_order_without_the_one_asking() {
    let scratch = Scratch::new("find");
    let mut store = store(&scratch, &[CY, ANA, BO]);
    store.issue_invite(Invite { email: "dee@example.org".into(), bootstrap_pub: [9; 32], expires_ms: NOW + DAY_MS }, NOW).unwrap();
    let people = Accounts { store: &store, authorizer: false };
    let find = |query: &str| people.find(query, ANA).people;
    assert_eq!(find(""), [BO, CY], "someone only invited has no account yet");
    assert_eq!(find(" CY@Ex "), [CY]);
    assert!(find("ana").is_empty() && find("nobody").is_empty());
    assert!(people.includes(BO) && !people.includes("dee@example.org") && !people.includes("BO@example.org"));
}

#[test]
fn a_long_answer_is_cut_and_says_so_but_a_whole_address_is_always_found() {
    let scratch = Scratch::new("many");
    let longer: Vec<String> = (0..=MAX_PEOPLE).map(|n| format!("a{n:03}s@example.org")).collect();
    let store = store(&scratch, &longer.iter().map(String::as_str).chain(["s@example.org", ANA]).collect::<Vec<_>>());
    let people = Accounts { store: &store, authorizer: false };
    let first = people.find("s@", ANA);
    assert_eq!((first.people.as_slice(), first.more), (&longer[..MAX_PEOPLE], true));
    let whole = people.find("s@example.org", ANA);
    assert!(whole.people.contains(&"s@example.org".to_owned()) && whole.more);
    encode_people(1, &whole).unwrap();
}

#[test]
fn someone_who_can_no_longer_use_the_server_is_not_found() {
    let scratch = Scratch::new("denied");
    let mut store = store(&scratch, &[ANA, BO, CY, "dee@example.org", "eve@example.org"]);
    let grant = |names: &[&'static str]| Grant {
        capabilities: Capabilities::from_names(names.iter().copied()),
        revision: 1,
        confirmed_at: 0,
        fresh_until: 0,
    };
    let record = |grant, denied_revision| Record { grant, denied_revision, highest_revision: 2, next_check_at: 0 };
    Ledger::commit(&mut store, BO, &record(None, Some(2))).unwrap();
    // Long out of date, but never refused.
    Ledger::commit(&mut store, CY, &record(Some(grant(&["use"])), None)).unwrap();
    Ledger::commit(&mut store, "dee@example.org", &record(Some(grant(&[])), None)).unwrap();
    let device = store.devices_of("eve@example.org")[0].id;
    store.revoke_device("eve@example.org", device).unwrap();
    let people = Accounts { store: &store, authorizer: true };
    assert_eq!(people.find("", ANA).people, [CY]);
    assert!([BO, "dee@example.org", "eve@example.org"].iter().all(|person| !people.includes(person)));
    // Without an authorizer those it once refused sign in like anyone else.
    assert_eq!(Accounts { store: &store, authorizer: false }.find("", ANA).people, [BO, CY, "dee@example.org"]);
}
