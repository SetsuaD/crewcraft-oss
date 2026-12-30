//! T560: the people of a server are found by what is known of them, what the operator gave goes before what a person gives of
//! themself, a card says who reports to whom, and all of it is there after a restart. Only an app that knows the directory can
//! ask, and a service cannot.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::fs;

use crewcraft_proto::directory::{Card, Details, DirectoryAnswer, DirectoryAsk, Entry, Field, MAX_DETAIL_CHARS, MAX_ENTRIES, decode_directory};
use crewcraft_proto::frame::{Decoder, encode};
use crewcraft_proto::more;
use crewcraft_proto::new_room::FoundPeople;
use crewcraft_proto::request::{FEATURE_MORE, Request, Response, decode_response, encode_request};
use crewcraft_server_core::connection::Connection;
use crewcraft_server_core::directory::CardError;
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::new_room::People;

const T0: u64 = 1_800_000_000_000;
const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";
const GONE: &str = "gone@example.org";

struct Staff(Vec<String>);

impl People for Staff {
    fn includes(&self, email: &str) -> bool {
        self.0.iter().any(|person| person == email)
    }

    fn find(&self, _: &str, _: &str) -> FoundPeople {
        FoundPeople::default()
    }

    fn everyone(&self) -> Vec<&str> {
        self.0.iter().map(String::as_str).collect()
    }
}

fn staff(people: &[&str]) -> Staff {
    Staff(people.iter().map(|person| (*person).to_owned()).collect())
}

fn start(name: &str) -> (std::path::PathBuf, DurableServer) {
    let path = std::env::temp_dir().join(format!("t560-{name}-{}", std::process::id()));
    let _ = fs::remove_file(&path);
    let server = DurableServer::open(&path).unwrap();
    (path, server)
}

fn details(given: &[(Field, &str)]) -> Details {
    let mut details = Details::default();
    given.iter().for_each(|(field, text)| details.set(*field, *text));
    details
}

fn addresses(entries: &[Entry]) -> Vec<&str> {
    entries.iter().map(|entry| entry.address.as_str()).collect()
}

fn found(server: &DurableServer, query: &str, known: &Staff) -> Vec<String> {
    server.find_in_directory(query, known).0.into_iter().map(|entry| entry.address).collect()
}

#[test]
fn people_are_found_by_every_word_of_what_is_known_of_them() {
    let (path, mut server) = start("found");
    let all = staff(&[ANA, BO, CY]);
    server.give_details(ANA, &details(&[(Field::Name, "Zoe  Ray "), (Field::Phone, "218 555 0100")]), &all, T0).unwrap();
    server.give_details(BO, &details(&[(Field::Title, "Dispatcher"), (Field::Location, "Duluth")]), &all, T0).unwrap();
    server.name_detail(CY, Field::Department, "Field work", &all).unwrap();
    assert_eq!(found(&server, "", &all), [BO, CY, ANA], "by name, and by address without one");
    for (query, who) in
        [("dul DISP", vec![BO]), ("work", vec![CY]), ("zoe ray", vec![ANA]), ("example.org field", vec![CY]), ("bo ray", vec![]), ("0100", vec![])]
    {
        assert_eq!(found(&server, query, &all), who, "{query}");
    }
    assert_eq!(found(&server, "", &staff(&[ANA, BO])), [BO, ANA], "someone who cannot use the server any more is not in it");

    let many = Staff((0..=MAX_ENTRIES).map(|number| format!("p{number:03}@example.org")).collect());
    let (first, more) = server.find_in_directory("p0", &many);
    assert_eq!((first.len(), more), (MAX_ENTRIES, true));
    assert!(!server.find_in_directory("p01", &many).1);
    fs::remove_file(&path).unwrap();
}

#[test]
fn the_operators_details_go_first_and_a_card_says_who_reports_to_whom_also_after_a_restart() {
    let (path, mut server) = start("cards");
    let all = staff(&[ANA, BO, CY]);
    let own = details(&[(Field::Name, "Bo"), (Field::Title, "King"), (Field::Manager, "ANA@example.org"), (Field::Phone, "1")]);
    server.give_details(BO, &own, &all, T0).unwrap();
    let written = fs::metadata(&path).unwrap().len();
    server.give_details(BO, &own, &all, T0).unwrap();
    assert_eq!(fs::metadata(&path).unwrap().len(), written, "the same again is no record");
    assert!(server.name_detail(BO, Field::Title, "Dispatcher", &all).unwrap());
    assert!(!server.name_detail(BO, Field::Title, " Dispatcher ", &all).unwrap(), "that was so already");
    assert!(server.name_detail(CY, Field::Manager, ANA, &all).unwrap());
    drop(server);

    let mut server = DurableServer::open(&path).unwrap();
    let card = |server: &DurableServer, asking: &str, person: &str, known: &Staff| server.card(asking, person, known).unwrap();
    let bo = card(&server, BO, BO, &all);
    assert_eq!(bo.person.details, details(&[(Field::Name, "Bo"), (Field::Title, "Dispatcher"), (Field::Manager, ANA), (Field::Phone, "1")]));
    assert_eq!(bo.manager.as_ref().map(|manager| manager.address.as_str()), Some(ANA));
    assert!(bo.is_fixed(Field::Title) && !bo.is_fixed(Field::Name) && !bo.is_fixed(Field::Manager));
    let seen = card(&server, ANA, BO, &all);
    assert_eq!((seen.fixed, &seen.person), (0, &bo.person), "what is fixed is only for the person to know");
    let ana = card(&server, CY, ANA, &all);
    assert_eq!((addresses(&ana.reports), ana.manager, ana.more), (vec![BO, CY], None, false));

    // What the person gives for a detail of the operator's changes nothing, and what they gave before comes back.
    server.give_details(BO, &details(&[(Field::Name, "Bob"), (Field::Title, "Queen")]), &all, T0).unwrap();
    let bo = card(&server, ANA, BO, &all);
    assert_eq!(bo.person.details, details(&[(Field::Name, "Bob"), (Field::Title, "Dispatcher")]));
    assert!(server.name_detail(BO, Field::Title, "", &all).unwrap());
    assert_eq!(card(&server, ANA, BO, &all).person.details.get(Field::Title), "King");

    let without = staff(&[BO, CY]);
    assert_eq!(server.card(CY, ANA, &without), None);
    let cy = card(&server, CY, CY, &without);
    assert_eq!((cy.person.details.get(Field::Manager), cy.manager), ("", None), "who left is nobody's manager");
    fs::remove_file(&path).unwrap();
}

#[test]
fn what_cannot_be_a_detail_is_refused_and_changes_nothing() {
    let (path, mut server) = start("refused");
    let all = staff(&[ANA, BO]);
    let long = "é".repeat(MAX_DETAIL_CHARS + 1);
    for (field, text, why) in [
        (Field::Name, "Ana\nRay", CardError::BadText),
        (Field::Title, "a\u{202e}b", CardError::BadText),
        (Field::Location, long.as_str(), CardError::BadText),
        (Field::Manager, ANA, CardError::NoSuchPerson),
        (Field::Manager, GONE, CardError::NoSuchPerson),
    ] {
        assert_eq!(server.give_details(ANA, &details(&[(Field::Phone, "1"), (field, text)]), &all, T0), Err(why), "{field:?}");
        if field != Field::Location {
            assert_eq!(server.name_detail(ANA, field, text, &all), Err(why), "{field:?}");
        }
    }
    for field in [Field::Phone, Field::Location] {
        assert_eq!(server.name_detail(ANA, field, "1", &all), Err(CardError::BadText), "it is only the person's to give");
    }
    assert_eq!(server.name_detail(GONE, Field::Name, "Who", &all), Err(CardError::NoSuchPerson));
    assert_eq!(server.card(ANA, ANA, &all).unwrap().person.details, Details::default());
    server.give_details(ANA, &details(&[(Field::Name, &long[..MAX_DETAIL_CHARS * 2])]), &all, T0).unwrap();
    let give = |server: &mut DurableServer, n: usize| server.give_details(BO, &details(&[(Field::Phone, &n.to_string())]), &all, T0);
    assert!((0..60).any(|n| give(&mut server, n).is_err()), "a client cannot fill the journal");
    fs::remove_file(&path).unwrap();
}

#[test]
fn an_app_asks_and_one_that_does_not_know_it_or_a_service_cannot() {
    let (path, mut server) = start("asked");
    let all = staff(&[ANA, BO]);
    let ask = |server: &mut DurableServer, connection: &mut Connection, request: Request| {
        let out = connection.receive_durable_with(server, &all, &encode(&encode_request(7, &request).unwrap()).unwrap(), T0).unwrap();
        let mut decoder = Decoder::new();
        decoder.push(&out);
        let answer = decode_response(&decoder.next_frame().unwrap().unwrap()).unwrap().1;
        (answer, decoder.next_frame().unwrap().map(|frame| decode_directory(&frame).unwrap()))
    };
    let agreed = |server: &mut DurableServer, connection: Connection, features| {
        let mut connection = connection;
        ask(server, &mut connection, Request::MoreFeatures { features });
        connection
    };
    let mut ana = agreed(&mut server, Connection::with_features(ANA, FEATURE_MORE), more::ALL);
    let given = details(&[(Field::Name, "Ana Ray")]);
    let done = || Response::Ok { cursor: 0 };
    assert_eq!(ask(&mut server, &mut ana, Request::Directory(DirectoryAsk::Give { details: given.clone() })), (done(), None));
    let entry = Entry { address: ANA.to_owned(), details: given };
    let people = DirectoryAnswer::Found { people: vec![entry.clone()], more: false };
    assert_eq!(ask(&mut server, &mut ana, Request::Directory(DirectoryAsk::Find { query: "ray".to_owned() })), (done(), Some((7, people))));
    let own = DirectoryAnswer::Card(Box::new(Card { person: entry, ..Card::default() }));
    assert_eq!(ask(&mut server, &mut ana, Request::Directory(DirectoryAsk::Card { address: String::new() })), (done(), Some((7, own))));
    let refused = [
        DirectoryAsk::Card { address: GONE.to_owned() },
        DirectoryAsk::Give { details: details(&[(Field::Manager, GONE)]) },
        DirectoryAsk::Give { details: details(&[(Field::Name, "a\tb")]) },
    ];
    for (request, reason) in refused.into_iter().zip([20, 20, 4]) {
        let (Response::Error { code, .. }, None) = ask(&mut server, &mut ana, Request::Directory(request)) else { panic!() };
        assert_eq!(code, reason);
    }
    let old = agreed(&mut server, Connection::with_features(ANA, FEATURE_MORE), more::ALL & !more::DIRECTORY);
    let service = agreed(&mut server, Connection::with_features("service:helper", FEATURE_MORE).for_service(), more::ALL);
    for mut connection in [old, service] {
        for request in [DirectoryAsk::Find { query: String::new() }, DirectoryAsk::Card { address: ANA.to_owned() }] {
            assert!(matches!(ask(&mut server, &mut connection, Request::Directory(request)), (Response::Error { .. }, None)));
        }
    }
    fs::remove_file(&path).unwrap();
}
