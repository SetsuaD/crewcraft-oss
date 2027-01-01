//! T656: what an organization lets its people do: each rule keeps those it is not for from every way to do that thing, and from
//! nothing else; who is in which group decides, at once; and a restart keeps the rules.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::path::PathBuf;

use crewcraft_proto::frame::{Decoder, encode};
use crewcraft_proto::guest::{GuestMeetingChange, GuestMeetingDraft};
use crewcraft_proto::importance::Importance;
use crewcraft_proto::later::{Draft, Every, Repeat};
use crewcraft_proto::more;
use crewcraft_proto::new_room::FoundPeople;
use crewcraft_proto::request::{FEATURE_MORE, Request, Response, decode_response, encode_request};
use crewcraft_proto::rules::{Barred, Doing, Who};
use crewcraft_proto::series::{About, SeriesAct};
use crewcraft_proto::teams::TeamAsk;
use crewcraft_server_core::connection::Connection;
use crewcraft_server_core::dispatch::{E_NOT_ALLOWED, E_NOT_BY_RULE};
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::new_room::People;
use crewcraft_server_core::room::Role;
use crewcraft_server_core::rules::RuleError;

const T0: u64 = 1_800_000_000_000;
const HOUR: u64 = 60 * 60_000;
/// Owns the room, and is in no group.
const ANA: &str = "ana@example.org";
/// In the group "leads".
const BO: &str = "bo@example.org";
/// In the group "temps".
const CY: &str = "cy@example.org";

struct Staff;

impl People for Staff {
    fn includes(&self, _: &str) -> bool {
        true
    }

    fn find(&self, _: &str, _: &str) -> FoundPeople {
        FoundPeople::default()
    }
}

struct Office {
    path: PathBuf,
    server: Option<DurableServer>,
    room: String,
    now: u64,
}

impl Office {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("t656-{name}-{}", std::process::id()));
        let _ = fs::remove_file(&path);
        let mut server = DurableServer::open(&path).unwrap();
        let room = server.create_room(ANA, "Project").unwrap();
        for (person, group) in [(BO, "leads"), (CY, "temps")] {
            server.add_member(&room, ANA, person, Role::Member).unwrap();
            assert_eq!(server.put_in_group(group, person, &Staff), Ok(true));
        }
        Self { path, server: Some(server), room, now: T0 }
    }

    fn server(&mut self) -> &mut DurableServer {
        self.server.as_mut().unwrap()
    }

    /// The code `who` is refused with, whose app asked for the features `more`.
    fn refused_with(&mut self, who: &str, more: u64, request: &Request) -> Option<u16> {
        // So that nobody asks too much at once.
        self.now += 10_000;
        let (now, mut connection) = (self.now, Connection::with_features(who, u32::MAX));
        let server = self.server.as_mut().unwrap();
        let mut asked =
            |request: &Request| connection.receive_durable_with(server, &Staff, &encode(&encode_request(1, request).unwrap()).unwrap(), now).unwrap();
        asked(&Request::MoreFeatures { features: more });
        let mut decoder = Decoder::new();
        decoder.push(&asked(request));
        match decode_response(&decoder.next_frame().unwrap().unwrap()).unwrap().1 {
            Response::Error { code, .. } => Some(code),
            Response::Ok { .. } => None,
        }
    }

    fn refused(&mut self, who: &str, request: &Request) -> Option<u16> {
        self.refused_with(who, more::ALL, request)
    }

    fn set(&mut self, doing: Doing, who: &str) {
        assert_eq!(self.server().set_rule(doing, Who::from_words(who).unwrap()), Ok(true), "{doing:?} {who}");
    }

    fn post(&mut self, who: &str) -> u64 {
        let room = self.room.clone();
        self.now += 10_000;
        let now = self.now;
        self.server().post(&room, who, "hello", now).unwrap()
    }

    /// Every request that is `doing`, for somebody who wrote the message at `own`.
    fn ways(&self, doing: Doing, own: u64) -> Vec<Request> {
        let room = || self.room.clone();
        let soon = self.now + 20 * HOUR;
        let about = || About { duration: 30, title: "Round".into(), agenda: String::new() };
        let draft = Draft { room: room(), at_ms: soon, importance: Some(Importance::Urgent), quoted: None, text: "now".into(), files: Vec::new() };
        match doing {
            Doing::EditMessages => vec![Request::Edit { room: room(), target: own, text: "changed".into() }],
            Doing::DeleteMessages => vec![Request::Delete { room: room(), target: own }],
            Doing::CreateRooms => vec![
                Request::CreateRoom { name: "Yard".into(), people: Vec::new() },
                Request::Continue { archive: room() },
                Request::Team(TeamAsk::Create { name: "Crew".into(), people: Vec::new() }),
                Request::Team(TeamAsk::AddChannel { team: "crew".into(), name: "Plans".into(), private: false }),
                Request::Team(TeamAsk::CreateLike { name: "Crew".into(), people: Vec::new(), like: "crew".into() }),
            ],
            Doing::UrgentMessages => vec![
                Request::Marked { importance: Importance::Urgent, post: Box::new(Request::Post { room: room(), text: "now".into() }) },
                Request::Repeat { draft: draft.clone(), repeat: Repeat { every: Every::Day, times: vec![soon, soon + 24 * HOUR] } },
                Request::Later { draft },
            ],
            Doing::SendFiles => vec![Request::UploadBegin { room: room(), name: "plan.pdf".into(), size: 9, sha256: [1; 32] }],
            Doing::StartCalls => vec![
                Request::CallStart { room: room(), video: false },
                Request::MeetingSave {
                    room: room(),
                    meeting: 0,
                    version: 0,
                    start_ms: soon,
                    duration: 30,
                    title: "Round".into(),
                    agenda: String::new(),
                },
                Request::MeetingSeries(SeriesAct::Make { room: room(), every: Every::Day, about: about(), starts: vec![soon, soon + 24 * HOUR] }),
            ],
            Doing::InviteGuests => vec![self.guest_meeting()],
        }
    }

    fn guest_meeting(&self) -> Request {
        let start_ms = self.now + 20 * HOUR;
        let draft = GuestMeetingDraft {
            room: self.room.clone(),
            start_ms,
            duration: 30,
            title: "Visit".into(),
            agenda: String::new(),
            host_name: "Cy".into(),
            expires_ms: start_ms + 24 * HOUR,
            lobby: true,
            confirm_direct: false,
        };
        Request::GuestMeetingSave { change: GuestMeetingChange::Create(draft) }
    }
}

impl Drop for Office {
    fn drop(&mut self) {
        self.server = None;
        let _ = fs::remove_file(&self.path);
    }
}

#[test]
fn a_rule_keeps_people_from_every_way_to_do_its_thing_and_from_nothing_else() {
    let mut o = Office::new("ways");
    for doing in Doing::ALL {
        o.set(doing, "only leads");
        for of in Doing::ALL {
            let own = o.post(CY);
            for way in o.ways(of, own) {
                // A meeting with guests is a meeting too.
                let kept = of == doing || (doing, of) == (Doing::StartCalls, Doing::InviteGuests);
                assert_eq!(o.refused(CY, &way) == Some(E_NOT_BY_RULE), kept, "{doing:?}: {way:?}");
            }
        }
        let own = o.post(BO);
        for way in o.ways(doing, own) {
            assert_ne!(o.refused(BO, &way), Some(E_NOT_BY_RULE), "{way:?}");
        }
        o.set(doing, "everybody");
    }
}

#[test]
fn what_is_ordinary_stays_possible() {
    let mut o = Office::new("ordinary");
    let call = {
        let room = o.room.clone();
        o.server().call_start(&room, BO, false, T0).unwrap()
    };
    let (of_bo, of_cy) = (o.post(BO), o.post(CY));
    for doing in Doing::ALL {
        o.set(doing, "nobody");
    }
    let room = o.room.clone();
    let post = || Box::new(Request::Post { room: room.clone(), text: "hello".into() });
    for free in [
        *post(),
        Request::Marked { importance: Importance::Important, post: post() },
        Request::CallJoin { room: room.clone(), call },
        Request::OpenDirect { person: BO.into() },
    ] {
        assert_eq!(o.refused(CY, &free), None, "{free:?}");
    }
    // A service has an operator, who says what it may do.
    let upload = o.ways(Doing::SendFiles, 0).remove(0);
    let now = o.now;
    let mut service = Connection::with_features(CY, u32::MAX).for_service();
    let mut decoder = Decoder::new();
    decoder.push(&service.receive_durable_with(o.server(), &Staff, &encode(&encode_request(1, &upload).unwrap()).unwrap(), now).unwrap());
    let answer = decode_response(&decoder.next_frame().unwrap().unwrap()).unwrap().1;
    assert!(!matches!(answer, Response::Error { code: E_NOT_BY_RULE, .. }), "{answer:?}");
    // Who leads the room, and is kept from deleting their own messages, still deletes what others wrote.
    let of_ana = o.post(ANA);
    assert_eq!(o.refused(ANA, &Request::Delete { room: room.clone(), target: of_ana }), Some(E_NOT_BY_RULE));
    assert_eq!(o.refused(ANA, &Request::Delete { room: room.clone(), target: of_bo }), None);
    assert_eq!(o.refused(BO, &Request::Delete { room: room.clone(), target: of_cy }), Some(E_NOT_ALLOWED), "no rule's doing");
}

#[test]
fn the_groups_decide_at_once_and_a_restart_keeps_the_rules() {
    let mut o = Office::new("groups");
    let barred = |o: &mut Office, who: &str| Doing::ALL.into_iter().filter(|doing| o.server().barred(who).has(*doing)).collect::<Vec<_>>();
    o.set(Doing::CreateRooms, "only leads");
    o.set(Doing::SendFiles, "except temps");
    o.set(Doing::StartCalls, "nobody");
    assert_eq!(barred(&mut o, ANA), [Doing::CreateRooms, Doing::StartCalls]);
    assert_eq!(barred(&mut o, BO), [Doing::StartCalls]);
    assert_eq!(barred(&mut o, CY), [Doing::CreateRooms, Doing::SendFiles, Doing::StartCalls]);

    assert_eq!(o.server().put_in_group("leads", CY, &Staff), Ok(true));
    assert_eq!(o.server().take_out_of_group("temps", CY), Ok(true));
    assert_eq!(barred(&mut o, CY), [Doing::StartCalls]);
    // The group is gone with the last of its people, and its rules stay: nobody new may by mistake.
    assert_eq!(o.server().take_out_of_group("leads", CY), Ok(true));
    assert_eq!(o.server().take_out_of_group("leads", BO), Ok(true));
    assert_eq!(barred(&mut o, BO), [Doing::CreateRooms, Doing::StartCalls]);

    let before = o.server().rules_now(Some(BO));
    o.server = None;
    o.server = Some(DurableServer::open(&o.path).unwrap());
    assert_eq!(o.server().rules_now(Some(BO)), before);
    assert_eq!(before.who(Doing::CreateRooms), Who::Only(vec!["leads".into()]));
    o.set(Doing::StartCalls, "everybody");
    o.server = None;
    o.server = Some(DurableServer::open(&o.path).unwrap());
    assert_eq!(barred(&mut o, BO), [Doing::CreateRooms]);
}

#[test]
fn a_rule_names_groups_there_are_and_is_written_once() {
    let mut o = Office::new("names");
    let rule = |words: &str| Who::from_words(words).unwrap();
    let unknown = Err(RuleError::NoSuchGroup("tmeps".into()));
    assert_eq!(o.server().set_rule(Doing::SendFiles, rule("except tmeps")), unknown);
    assert_eq!(o.server().set_rule(Doing::SendFiles, Who::Only(vec!["not a name".into()])), Err(RuleError::Bad));
    o.set(Doing::SendFiles, "except temps,leads");
    let length = fs::metadata(&o.path).unwrap().len();
    assert_eq!(o.server().set_rule(Doing::SendFiles, Who::Except(vec!["temps".into(), "leads".into()])), Ok(false));
    assert_eq!(fs::metadata(&o.path).unwrap().len(), length);
    // A rule can be kept as it is for a group that is gone meanwhile, while another of its groups goes.
    assert_eq!(o.server().take_out_of_group("temps", CY), Ok(true));
    o.set(Doing::SendFiles, "except temps");
    assert_eq!(o.server().set_rule(Doing::EditMessages, rule("only temps")), Err(RuleError::NoSuchGroup("temps".into())));
}

#[test]
fn an_app_hears_what_its_person_may_not_do_and_an_older_one_is_refused_all_the_same() {
    let mut o = Office::new("apps");
    o.set(Doing::CreateRooms, "only leads");
    let make = Request::CreateRoom { name: "Yard".into(), people: Vec::new() };
    assert_eq!(o.refused_with(CY, 0, &make), Some(E_NOT_BY_RULE));
    assert_eq!(o.refused_with(CY, 0, &Request::MayDo), Some(E_NOT_ALLOWED), "it did not ask for the rules");
    let mut connection = Connection::with_features(CY, FEATURE_MORE);
    let server = o.server.as_mut().unwrap();
    let mut asked =
        |request: &Request| connection.receive_durable_with(server, &Staff, &encode(&encode_request(1, request).unwrap()).unwrap(), T0).unwrap();
    asked(&Request::MoreFeatures { features: more::RULES });
    let mut decoder = Decoder::new();
    decoder.push(&asked(&Request::MayDo));
    let Response::Ok { cursor } = decode_response(&decoder.next_frame().unwrap().unwrap()).unwrap().1 else { panic!() };
    assert_eq!(Barred(cursor), Barred::default().with(Doing::CreateRooms));
}
