//! T566: who will speak, show a camera and share a screen in a meeting, chosen before it begins: who may choose, how the
//! meeting's call begins then, and that a restart keeps it.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::path::PathBuf;

use crewcraft_proto::call_acts::CallAct;
use crewcraft_proto::call_roles::{CallRoles, MAX_PRESENTERS, MeetingRoles, SHARE, SPEAK, decode_meeting_roles};
use crewcraft_proto::frame::{Decoder, encode};
use crewcraft_proto::guest::{GuestMeetingChange, GuestMeetingDraft, GuestReply};
use crewcraft_proto::more;
use crewcraft_proto::request::{FEATURE_MEETINGS, FEATURE_MORE, Request, Response, decode_response, encode_request};
use crewcraft_server_core::connection::Connection;
use crewcraft_server_core::dispatch::{E_BAD_TEXT, E_NO_SUCH_MEETING, E_NOT_ALLOWED};
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::meetings::{Draft, MeetingError};
use crewcraft_server_core::room::Role;

const T0: u64 = 1_800_000_000_000;
const MINUTE: u64 = 60_000;
/// Owns the room.
const ANA: &str = "ana@example.org";
/// Calls the meetings.
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";
const DEE: &str = "dee@example.org";
/// Not in the room.
const EVE: &str = "eve@example.org";

struct Office {
    path: PathBuf,
    server: DurableServer,
    room: String,
}

impl Office {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("t566-{name}-{}", std::process::id()));
        let _ = fs::remove_file(&path);
        let mut server = DurableServer::open(&path).unwrap();
        let room = server.create_room(ANA, "Project").unwrap();
        for person in [BO, CY, DEE] {
            server.add_member(&room, ANA, person, Role::Member).unwrap();
        }
        Self { path, server, room }
    }

    fn meeting(&mut self) -> u64 {
        let draft = Draft { title: "Plans", start_ms: T0 + 60 * MINUTE, duration: 30, agenda: "" };
        self.server.schedule_meeting(&self.room, BO, &draft, T0).unwrap()
    }

    fn choose(&mut self, who: &str, meeting: u64, act: CallAct) -> Result<(), MeetingError> {
        self.server.change_meeting_roles(who, meeting, &act, T0)
    }

    /// Only presenters speak, and Cy is one.
    fn chosen(&mut self) -> u64 {
        let meeting = self.meeting();
        self.choose(BO, meeting, CallAct::OnlyPresenters(SPEAK)).unwrap();
        self.choose(BO, meeting, CallAct::Present(CY.into())).unwrap();
        meeting
    }

    fn in_call(&mut self, who: &str, call: u64) -> (bool, CallRoles) {
        let now = self.server.call_act(&self.room, who, call, &CallAct::Look, T0).unwrap();
        (now.leads, now.roles.unwrap())
    }

    /// Who the media server passes on, where that is not everybody.
    fn heard(&self, call: u64) -> Option<Vec<String>> {
        self.server.call_limits().remove(&call).filter(|limits| limits.what == SPEAK).map(|limits| limits.people)
    }

    fn everybody_leaves(&mut self, call: u64) {
        let there: Vec<String> = self.server.open_call(&self.room).unwrap().present.keys().cloned().collect();
        for person in there {
            self.server.call_leave(&self.room, &person, call, T0).unwrap();
        }
    }
}

impl Drop for Office {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

fn roles(only: u8, presenters: &[&str]) -> CallRoles {
    CallRoles { only, presenters: presenters.iter().map(|person| (*person).to_owned()).collect() }
}

#[test]
fn whoever_called_the_meeting_and_the_admins_choose_until_it_was_joined() {
    let mut o = Office::new("choose");
    let meeting = o.chosen();
    for (who, may) in [(ANA, true), (BO, true), (CY, false), (DEE, false)] {
        assert_eq!(o.server.meeting_roles(who, meeting).unwrap(), MeetingRoles { may, roles: roles(SPEAK, &[CY]) }, "{who}");
    }
    assert!(matches!(o.server.meeting_roles(EVE, meeting), Err(MeetingError::NoSuchMeeting)));
    assert!(matches!(o.choose(EVE, meeting, CallAct::OnlyPresenters(0)), Err(MeetingError::NoSuchMeeting)));
    assert!(matches!(o.choose(CY, meeting, CallAct::OnlyPresenters(0)), Err(MeetingError::NotAllowed)));
    assert!(matches!(o.choose(BO, meeting, CallAct::Present(EVE.into())), Err(MeetingError::BadField)), "Eve is not in the room");
    o.choose(ANA, meeting, CallAct::OnlyPresenters(SPEAK | SHARE)).unwrap();
    o.choose(ANA, meeting, CallAct::StopPresenting(CY.into())).unwrap();
    assert_eq!(o.server.meeting_roles(BO, meeting).unwrap().roles, roles(SPEAK | SHARE, &[]));

    o.server.join_meeting(DEE, meeting, T0).unwrap();
    assert!(!o.server.meeting_roles(BO, meeting).unwrap().may);
    assert!(matches!(o.choose(BO, meeting, CallAct::OnlyPresenters(0)), Err(MeetingError::NotAllowed)));
    let cancelled = o.meeting();
    o.server.cancel_meeting(&o.room, BO, cancelled, 1, T0).unwrap();
    assert!(matches!(o.choose(BO, cancelled, CallAct::OnlyPresenters(SPEAK)), Err(MeetingError::NotAllowed)));
}

#[test]
fn the_call_begins_with_them_and_whoever_comes_first_does_not_lead_it() {
    let mut o = Office::new("begin");
    let meeting = o.chosen();
    let (_, call) = o.server.join_meeting(DEE, meeting, T0).unwrap();
    assert_eq!(o.in_call(DEE, call), (false, roles(SPEAK, &[CY])));
    assert_eq!(o.heard(call), Some(vec![]), "Dee came first and is not heard");
    for person in [ANA, BO, CY] {
        o.server.join_meeting(person, meeting, T0).unwrap();
    }
    assert_eq!(o.heard(call), Some(vec![ANA.into(), BO.into(), CY.into()]));
    // Bo changes them for this call. The next one begins as it was chosen.
    assert!(o.in_call(BO, call).0);
    o.server.call_act(&o.room, BO, call, &CallAct::OnlyPresenters(0), T0).unwrap();
    assert_eq!(o.heard(call), None);
    o.server.join_meeting(DEE, meeting, T0).unwrap();
    assert_eq!(o.in_call(DEE, call).1.only, 0, "joining again changes nothing");
    o.everybody_leaves(call);
    let (_, next) = o.server.join_meeting(DEE, meeting, T0).unwrap();
    assert_eq!(o.in_call(DEE, next), (false, roles(SPEAK, &[CY])));

    // Where nothing was chosen, whoever starts the call leads it.
    o.everybody_leaves(next);
    let plain = o.meeting();
    let (_, call) = o.server.join_meeting(DEE, plain, T0).unwrap();
    assert_eq!(o.in_call(DEE, call), (true, roles(0, &[])));
}

#[test]
fn a_call_that_was_open_already_gets_them_unless_some_were_chosen_in_it() {
    let mut o = Office::new("open");
    let meeting = o.chosen();
    let call = o.server.call_start(&o.room, DEE, false, T0).unwrap();
    assert_eq!(o.in_call(DEE, call), (true, roles(0, &[])));
    o.server.join_meeting(CY, meeting, T0).unwrap();
    assert_eq!(o.in_call(DEE, call), (false, roles(SPEAK, &[CY])));
    o.everybody_leaves(call);

    let meeting = o.chosen();
    let call = o.server.call_start(&o.room, DEE, false, T0).unwrap();
    o.server.call_act(&o.room, DEE, call, &CallAct::OnlyPresenters(SHARE), T0).unwrap();
    o.server.join_meeting(CY, meeting, T0).unwrap();
    assert_eq!(o.in_call(CY, call).1, roles(SHARE, &[]));
}

#[test]
fn a_meeting_with_guests_begins_with_them_too() {
    let mut o = Office::new("guests");
    let draft = GuestMeetingDraft {
        room: o.room.clone(),
        start_ms: T0 + 60 * MINUTE,
        duration: 30,
        title: "Visit".into(),
        agenda: String::new(),
        host_name: "Bo".into(),
        expires_ms: T0 + 24 * 60 * MINUTE,
        lobby: true,
        confirm_direct: false,
    };
    let GuestReply::Created { lobby, .. } = o.server.guest_meeting_save(BO, &GuestMeetingChange::Create(draft), T0).unwrap() else { panic!() };
    o.choose(BO, lobby.meeting, CallAct::OnlyPresenters(SPEAK)).unwrap();
    let (_, call) = o.server.join_meeting(DEE, lobby.meeting, T0).unwrap();
    assert_eq!((o.in_call(DEE, call), o.heard(call)), ((false, roles(SPEAK, &[])), Some(vec![])));
    let before = o.server.call_limits();
    o.server = DurableServer::open(&o.path).unwrap();
    assert_eq!(o.server.call_limits(), before);
}

#[test]
fn a_restart_keeps_them_for_the_meeting_and_for_its_call() {
    let mut o = Office::new("restart");
    let (waits, goes_on) = (o.chosen(), o.chosen());
    let (_, call) = o.server.join_meeting(DEE, goes_on, T0).unwrap();
    o.server.join_meeting(CY, goes_on, T0).unwrap();
    o.server = DurableServer::open(&o.path).unwrap();
    assert_eq!(o.server.meeting_roles(BO, waits).unwrap(), MeetingRoles { may: true, roles: roles(SPEAK, &[CY]) });
    assert_eq!((o.in_call(DEE, call), o.heard(call)), ((false, roles(SPEAK, &[CY])), Some(vec![CY.into()])));
}

#[test]
fn there_is_a_most_of_presenters() {
    let mut o = Office::new("most");
    let meeting = o.meeting();
    for n in 0..=MAX_PRESENTERS {
        let person = format!("p{n}@example.org");
        o.server.add_member(&o.room, ANA, &person, Role::Member).unwrap();
        assert_eq!(o.choose(BO, meeting, CallAct::Present(person)).is_ok(), n < MAX_PRESENTERS, "{n}");
    }
}

#[test]
fn an_app_asks_and_changes_them_over_the_wire() {
    let mut o = Office::new("wire");
    let meeting = o.chosen();
    let mut told = |who: &str, more: u64, meeting: u64, act: CallAct| {
        let mut connection = Connection::with_features(who, FEATURE_MEETINGS | FEATURE_MORE);
        let mut ask =
            |request: &Request| connection.receive_durable(&mut o.server, &encode(&encode_request(1, request).unwrap()).unwrap(), T0).unwrap();
        ask(&Request::MoreFeatures { features: more });
        let mut decoder = Decoder::new();
        decoder.push(&ask(&Request::MeetingRoles { meeting, act }));
        match decode_response(&decoder.next_frame().unwrap().unwrap()).unwrap().1 {
            Response::Error { code, .. } => Err(code),
            Response::Ok { .. } => Ok(decode_meeting_roles(&decoder.next_frame().unwrap().unwrap()).unwrap()),
        }
    };
    let is = |may, only, presenters: &[&str]| Ok((1, MeetingRoles { may, roles: roles(only, presenters) }));
    assert_eq!(told(CY, more::MEETING_ROLES, meeting, CallAct::Look), is(false, SPEAK, &[CY]), "anybody in the room may read them");
    assert_eq!(told(BO, more::MEETING_ROLES, meeting, CallAct::Present(DEE.into())), is(true, SPEAK, &[CY, DEE]));
    for (who, more, meeting, act, code) in [
        (BO, 0, meeting, CallAct::Look, E_NOT_ALLOWED),
        (CY, more::MEETING_ROLES, meeting, CallAct::OnlyPresenters(0), E_NOT_ALLOWED),
        (BO, more::MEETING_ROLES, meeting, CallAct::Present(EVE.into()), E_BAD_TEXT),
        (BO, more::MEETING_ROLES, 9, CallAct::Look, E_NO_SUCH_MEETING),
    ] {
        assert_eq!(told(who, more, meeting, act.clone()), Err(code), "{who} {act:?}");
    }
    assert!(
        encode_request(1, &Request::MeetingRoles { meeting, act: CallAct::MuteOthers })
            .is_ok_and(|bytes| crewcraft_proto::request::decode_request(&bytes).is_err())
    );
}
