//! T553: a service suggests a message to a person, who alone sends it: as it is or changed, now or later, in their own name.
//! It takes a direct message of the two, which the person can end; it is made once for its key; the service learns what
//! became of it; and all of it is there after a restart.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::path::PathBuf;

use crewcraft_proto::frame::{Decoder, encode};
use crewcraft_proto::later::Act;
use crewcraft_proto::more;
use crewcraft_proto::new_room::FoundPeople;
use crewcraft_proto::posting::Posting;
use crewcraft_proto::request::{FEATURE_MORE, Request, Response, decode_response, encode_request};
use crewcraft_proto::room_details::Detail;
use crewcraft_proto::service_post::decode_posted;
use crewcraft_proto::suggestions::{Fate, MAX_ANSWERS, MAX_SUGGESTIONS, Suggest, Suggested, decode_fates, decode_suggestions};
use crewcraft_server_core::connection::Connection;
use crewcraft_server_core::cursor_log::Since;
use crewcraft_server_core::dispatch::{E_CONFLICT, E_NO_SUCH_MESSAGE, E_NOT_ALLOWED, E_TOO_MANY_WAITING};
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::later::LaterError;
use crewcraft_server_core::new_room::People;
use crewcraft_server_core::room::Role;
use crewcraft_server_core::service_post::Posted;
use crewcraft_server_core::suggestions::SuggestError;

const T0: u64 = 1_800_000_000_000;
/// Long enough between two requests that nobody meets the rate limit.
const STEP: u64 = 5_000;
const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const HELPER: &str = "service:helper";
const OTHER: &str = "service:other";

/// Everybody at example.org, and services people may write to.
struct Known;

impl People for Known {
    fn includes(&self, email: &str) -> bool {
        email.ends_with("@example.org")
    }

    fn find(&self, _: &str, _: &str) -> FoundPeople {
        FoundPeople::default()
    }

    fn takes_messages(&self, address: &str) -> bool {
        address.starts_with("service:")
    }
}

struct Fixture {
    path: PathBuf,
    server: DurableServer,
    room: String,
    direct: String,
    now: u64,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

impl Fixture {
    /// Ana's room with Bo and the helper in it, who may read it; and Ana's direct message with the helper.
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("crewcraft-t553-{name}-{}.journal", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let mut server = DurableServer::open(&path).unwrap();
        let room = server.create_room(ANA, "Plans").unwrap();
        for member in [BO, HELPER] {
            server.add_member(&room, ANA, member, Role::Member).unwrap();
        }
        server.post(&room, BO, "Before the helper could read", T0).unwrap();
        server.let_service_read(&room, ANA, HELPER, true, T0).unwrap();
        let direct = server.open_direct(ANA, HELPER, &Known, T0).unwrap();
        Self { path, server, room, direct, now: T0 }
    }

    fn tick(&mut self) -> u64 {
        self.now += STEP;
        self.now
    }

    fn suggest(&mut self, suggest: &Suggest) -> Result<Posted, SuggestError> {
        let now = self.tick();
        self.server.suggest(HELPER, suggest, &Known, now)
    }

    /// Suggest `text` for Ana; its number.
    fn suggested(&mut self, key: &str, text: &str) -> u64 {
        let one = self.one(key, text);
        self.suggest(&one).unwrap().cursor
    }

    fn one(&self, key: &str, text: &str) -> Suggest {
        Suggest { person: ANA.into(), room: self.room.clone(), quoted: None, key: key.into(), text: text.into(), note: String::new() }
    }

    fn act(&mut self, person: &str, act: &Act) -> Result<usize, LaterError> {
        let now = self.tick();
        self.server.waiting(person, Some(act), now).map(|waiting| waiting.len())
    }

    /// What the server program does again and again.
    fn send_due(&mut self) {
        for (number, _) in self.server.due(self.now) {
            self.server.send_due(number, true, self.now).unwrap();
        }
    }

    /// Who said what in the room, oldest first.
    fn said(&self) -> Vec<(String, String)> {
        let Since::Events(events) = self.server.server().room(&self.room).unwrap().sync(BO, 0).unwrap() else { panic!("too much was said") };
        events.into_iter().filter(|(_, event)| !event.html.is_empty()).map(|(_, event)| (event.actor, event.html)).collect()
    }

    fn fates(&mut self) -> Vec<(u64, Fate)> {
        self.server.suggested_by(HELPER, None).unwrap().into_iter().map(|told| (told.number, told.fate)).collect()
    }

    fn restart(&mut self) {
        // The first server closes its journal before the second opens it.
        let spare = std::env::temp_dir().join(format!("crewcraft-t553-spare-{}-{:p}.journal", std::process::id(), &self.now));
        self.server = DurableServer::open(&spare).unwrap();
        self.server = DurableServer::open(&self.path).unwrap();
        let _ = std::fs::remove_file(&spare);
    }
}

fn texts(suggestions: &[Suggested]) -> Vec<&str> {
    suggestions.iter().map(|one| one.text.as_str()).collect()
}

#[test]
fn only_the_person_sends_it_and_in_their_own_name() {
    let mut f = Fixture::new("sends");
    f.server.open_direct(BO, HELPER, &Known, T0).unwrap();
    let now = f.tick();
    let asked = f.server.post(&f.room, BO, "Can *you* come on Friday?", now).unwrap();
    let whole = Suggest { quoted: Some(asked), note: "You are free then".into(), ..f.one("friday", "Yes, at 8.") };
    let friday = f.suggest(&whole).unwrap();
    let made_ms = f.now;
    let (later, dropped, back) = (f.suggested("later", "The parts are here"), f.suggested("dropped", "No"), f.suggested("back", "Wrong"));
    let shown = f.server.suggestions(ANA);
    let expected = Suggested {
        number: friday.cursor,
        by: HELPER.into(),
        room: f.room.clone(),
        made_ms,
        answers: format!("{BO}: Can you come on Friday?"),
        text: "Yes, at 8.".into(),
        note: "You are free then".into(),
    };
    assert_eq!(shown[0], expected);
    assert_eq!(texts(&shown), ["Yes, at 8.", "The parts are here", "No", "Wrong"]);
    assert!(f.server.suggestions(BO).is_empty() && f.server.waiting(ANA, None, f.now).unwrap().is_empty());

    // Time sends nothing, and nobody else can.
    assert!(f.server.due(u64::MAX).is_empty());
    let send = |number, at_ms, text: &str| Act::Change { number, at_ms, text: text.into() };
    assert_eq!(f.act(BO, &send(friday.cursor, 0, "Yes, at 8.")), Err(LaterError::NotWaiting));
    assert_eq!(f.act(BO, &Act::Remove(friday.cursor)), Err(LaterError::NotWaiting));
    f.restart();
    assert_eq!(f.server.suggestions(ANA), shown);

    // Ana changes one before it goes, keeps one for tomorrow, does not want one; the service takes one back.
    let tomorrow = f.now + 24 * 60 * 60 * 1000;
    assert_eq!(f.act(ANA, &send(friday.cursor, 0, "Yes, at 9.")), Ok(1));
    assert_eq!(f.act(ANA, &send(later, tomorrow, "The parts are here")), Ok(2));
    assert_eq!(f.act(ANA, &Act::Remove(dropped)), Ok(2));
    f.server.suggested_by(HELPER, Some(back)).unwrap();
    f.send_due();
    let told = vec![(back, Fate::Dropped), (dropped, Fate::Dropped), (later, Fate::Later), (friday.cursor, Fate::Sent)];
    for _ in 0..2 {
        assert!(f.server.suggestions(ANA).is_empty());
        assert_eq!(f.fates(), told);
        let (who, what) = f.said().pop().unwrap();
        assert!(who == ANA && what.contains("Yes, at 9."), "{who} {what}");
        assert!(f.said().iter().all(|(_, what)| !what.contains("You are free") && !what.contains("at 8.")));
        let cursor = f.server.server().room(&f.room).unwrap().head();
        assert_eq!(f.server.quote_of(&f.room, cursor).unwrap().of, asked);
        // What was decided stays so: asking again with the key makes no other one.
        assert_eq!(f.suggest(&whole), Ok(Posted { cursor: friday.cursor, found: true }));
        assert_eq!(f.server.suggested_by(HELPER, Some(later)), Err(SuggestError::NotWaiting));
        f.restart();
    }
    f.now = tomorrow;
    f.send_due();
    assert_eq!(f.said().pop().unwrap().0, ANA);
    assert_eq!(f.fates()[2], (later, Fate::Sent));
    // Numbers go on where they were.
    f.restart();
    assert!(f.suggested("next", "Next") > back);
}

#[test]
fn it_ends_with_their_direct_message() {
    let mut f = Fixture::new("ends");
    let said = f.said();
    let to_bo = Suggest { person: BO.into(), ..f.one("bo", "Hello") };
    assert_eq!(f.suggest(&to_bo), Err(SuggestError::NotAllowed), "Bo never wrote with it");
    let number = f.suggested("a", "Hello");
    f.server.remove_member(&f.direct.clone(), ANA, HELPER).unwrap();
    assert!(f.server.suggestions(ANA).is_empty());
    assert_eq!(f.act(ANA, &Act::Change { number, at_ms: 0, text: "Hello".into() }), Err(LaterError::NotWaiting));
    let next = f.one("b", "Hello?");
    assert_eq!(f.suggest(&next), Err(SuggestError::NotAllowed));
    f.send_due();
    assert_eq!(f.said(), said);
}

#[test]
fn what_the_person_could_not_send_or_the_service_not_read_is_refused() {
    let mut f = Fixture::new("refused");
    let good = f.one("k", "Hello");
    let now = f.tick();
    let elsewhere = f.server.create_room(ANA, "Private").unwrap();
    let readable = f.server.post(&f.room, BO, "Who comes?", now).unwrap();
    let refused = |f: &mut Fixture, suggest: Suggest| f.suggest(&suggest).unwrap_err();
    for room in [elsewhere.as_str(), "nowhere"] {
        assert!(matches!(refused(&mut f, Suggest { room: room.into(), ..good.clone() }), SuggestError::Durable(_)), "{room}");
    }
    assert!(matches!(refused(&mut f, Suggest { text: " ".into(), ..good.clone() }), SuggestError::Durable(_)));
    assert_eq!(refused(&mut f, Suggest { key: "a b".into(), ..good.clone() }), SuggestError::BadKey);
    // The first message was written before the service could read there.
    let first = readable - 2;
    for quoted in [first, readable + 9] {
        assert_eq!(refused(&mut f, Suggest { quoted: Some(quoted), ..good.clone() }), SuggestError::NoSuchMessage, "{quoted}");
    }
    let answer = Suggest { quoted: Some(readable), ..good.clone() };
    f.suggest(&answer).unwrap();
    for other in [good.clone(), Suggest { text: "Bye".into(), ..answer.clone() }, Suggest { note: "Psst".into(), ..answer.clone() }] {
        assert_eq!(refused(&mut f, other), SuggestError::Conflict);
    }
    // The message it answers is deleted: it can be sent without it, and shows nothing of it.
    f.server.delete(&f.room, BO, readable).unwrap();
    assert_eq!(f.server.suggestions(ANA)[0].answers, "");

    for number in 1..MAX_SUGGESTIONS {
        f.suggested(&number.to_string(), "More");
    }
    let more = f.one("many", "More");
    assert_eq!(refused(&mut f, more.clone()), SuggestError::TooMany);
    f.server.remove_member(&f.room.clone(), ANA, HELPER).unwrap();
    assert!(matches!(refused(&mut f, more), SuggestError::Durable(_)));
}

#[test]
fn a_person_who_may_not_write_there_is_not_asked_to() {
    let mut f = Fixture::new("posting");
    let room = f.server.create_room(BO, "News").unwrap();
    for member in [ANA, HELPER] {
        f.server.add_member(&room, BO, member, Role::Member).unwrap();
    }
    let news = Suggest { room: room.clone(), ..f.one("news", "Hello") };
    let rule = |f: &mut Fixture, posting: Posting| {
        let now = f.tick();
        f.server.describe_room(BO, &room, Detail::Posting, posting.text(), now).unwrap();
    };
    rule(&mut f, Posting::Admins);
    assert_eq!(f.suggest(&news), Err(SuggestError::NoSuchPerson));
    rule(&mut f, Posting::Everyone);
    f.suggest(&news).unwrap();
}

#[test]
fn what_it_answers_is_shortened_and_only_for_who_can_read_it() {
    let mut f = Fixture::new("long");
    let now = f.tick();
    let asked = f.server.post(&f.room, BO, &"é".repeat(1500), now).unwrap();
    let answer = Suggest { quoted: Some(asked), ..f.one("k", "Yes") };
    f.suggest(&answer).unwrap();
    assert!(f.server.suggestions(ANA)[0].answers.len() <= MAX_ANSWERS);

    let room = f.server.create_room(BO, "News").unwrap();
    for member in [ANA, HELPER] {
        f.server.add_member(&room, BO, member, Role::Member).unwrap();
    }
    f.server.let_service_read(&room, BO, HELPER, true, now).unwrap();
    let asked = f.server.post(&room, BO, "Who comes?", now + STEP).unwrap();
    let answer = Suggest { room: room.clone(), quoted: Some(asked), ..f.one("news", "I do") };
    f.suggest(&answer).unwrap();
    assert!(f.server.suggestions(ANA)[1].answers.contains("Who comes?"));
    f.server.remove_member(&room, BO, ANA).unwrap();
    assert_eq!(f.server.suggestions(ANA)[1].answers, "");
}

/// The answers to `requests` on this connection.
fn answers(f: &mut Fixture, connection: &mut Connection, requests: &[Request]) -> Vec<Vec<u8>> {
    let bytes: Vec<u8> = requests.iter().flat_map(|request| encode(&encode_request(9, request).unwrap()).unwrap()).collect();
    let mut decoder = Decoder::new();
    let now = f.tick();
    decoder.push(&connection.receive_durable_with(&mut f.server, &Known, &bytes, now).unwrap());
    std::iter::from_fn(|| decoder.next_frame().unwrap()).collect()
}

fn answered(answer: &[u8]) -> Result<u64, u16> {
    match decode_response(answer).unwrap().1 {
        Response::Ok { cursor } => Ok(cursor),
        Response::Error { code, .. } => Err(code),
    }
}

#[test]
fn each_side_has_its_own_requests() {
    let mut f = Fixture::new("wire");
    let suggest = Request::ServiceSuggest(f.one("k", "Hello"));
    let fates = |withdraw| Request::ServiceSuggestions { withdraw };
    let agree = |features| Request::MoreFeatures { features };

    let mut helper = Connection::new(HELPER).for_service();
    let told = answers(&mut f, &mut helper, &[suggest.clone(), suggest.clone(), fates(None), Request::Suggestions]);
    let number = answered(&told[0]).unwrap();
    assert_eq!((decode_posted(&told[1]).unwrap(), decode_posted(&told[3]).unwrap()), ((9, false), (9, true)));
    let (_, own) = decode_fates(&told[5]).unwrap();
    assert_eq!((own.len(), own[0].number, own[0].person.as_str(), own[0].key.as_str(), own[0].fate), (1, number, ANA, "k", Fate::Waiting));
    assert_eq!(answered(&told[6]), Err(E_NOT_ALLOWED), "that is a person's");
    let other = Request::ServiceSuggest(f.one("k", "Bye"));
    assert_eq!(answered(&answers(&mut f, &mut helper, &[other])[0]), Err(E_CONFLICT));

    // Another service learns nothing of it, and cannot take it back.
    let mut stranger = Connection::new(OTHER).for_service();
    let told = answers(&mut f, &mut stranger, &[fates(None), fates(Some(number))]);
    assert!(decode_fates(&told[1]).unwrap().1.is_empty());
    assert_eq!(answered(&told[2]), Err(E_NO_SUCH_MESSAGE));

    let person = |features| (Connection::with_features(ANA, FEATURE_MORE), agree(features));
    let (mut ana, both) = person(more::LATER | more::SUGGESTIONS);
    let told = answers(&mut f, &mut ana, &[both, Request::Suggestions, suggest]);
    assert_eq!(texts(&decode_suggestions(&told[2]).unwrap().1), ["Hello"]);
    assert_eq!(answered(&told[3]), Err(E_NOT_ALLOWED), "that is a service's");
    // Without the requests that send one there is no point in showing it.
    for half in [more::LATER, more::SUGGESTIONS] {
        let (mut old, agree) = person(half);
        assert!(answered(&answers(&mut f, &mut old, &[agree, Request::Suggestions])[1]).is_err());
    }

    for more in 1..MAX_SUGGESTIONS {
        f.suggested(&more.to_string(), "More");
    }
    let many = Request::ServiceSuggest(f.one("many", "More"));
    assert_eq!(answered(&answers(&mut f, &mut helper, &[many])[0]), Err(E_TOO_MANY_WAITING));
}
