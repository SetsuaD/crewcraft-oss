//! T652: a call is split into small groups by whoever leads it, for a time or until they end it: who may, what everybody is
//! told, a guest too, what the media server is told, and that a restart keeps them apart.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::path::PathBuf;

use crewcraft_proto::call_acts::{CallAct, CallNow};
use crewcraft_proto::call_groups::CallGroups;
use crewcraft_proto::call_roles::{EVERYTHING, SPEAK};
use crewcraft_proto::frame::{Decoder, encode};
use crewcraft_proto::guest::{GuestDecision, GuestMeetingChange, GuestMeetingDraft, GuestReply, person};
use crewcraft_proto::more;
use crewcraft_proto::request::{FEATURE_CALLS, FEATURE_MORE, Request, encode_request};
use crewcraft_server_core::calls::CallError;
use crewcraft_server_core::connection::Connection;
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::guests::{GuestEntrance, MIN_LINK_MS};
use crewcraft_server_core::room::Role;

const T0: u64 = 1_800_000_000_000;
const MINUTE: u64 = 60_000;
const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";
const PEER: [u8; 4] = [198, 51, 100, 1];

struct Call {
    path: PathBuf,
    server: DurableServer,
    room: String,
    call: u64,
}

impl Call {
    /// A call that Ana started, with Bo and Cy in it.
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("t652-{name}-{}", std::process::id()));
        let _ = fs::remove_file(&path);
        let mut server = DurableServer::open(&path).unwrap();
        let room = server.create_room(ANA, "Project").unwrap();
        let call = server.call_start(&room, ANA, false, T0).unwrap();
        for who in [BO, CY] {
            server.add_member(&room, ANA, who, Role::Member).unwrap();
            server.call_join(&room, who, call, T0).unwrap();
        }
        Self { path, server, room, call }
    }

    fn act(&mut self, who: &str, act: CallAct, now_ms: u64) -> Result<CallNow, CallError> {
        self.server.call_act(&self.room, who, self.call, &act, now_ms)
    }

    fn split(&mut self, minutes: u16, places: &[(&str, u8)]) -> Option<CallGroups> {
        self.act(ANA, CallAct::Split { minutes, places: listed(places) }, T0).unwrap().groups
    }

    fn now(&mut self, who: &str, now_ms: u64) -> Option<CallGroups> {
        self.act(who, CallAct::Look, now_ms).unwrap().groups
    }

    fn enforced(&self) -> Option<Vec<(String, u8)>> {
        self.server.call_limits().remove(&self.call).and_then(|limits| limits.groups)
    }
}

impl Drop for Call {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

fn listed(places: &[(&str, u8)]) -> Vec<(String, u8)> {
    places.iter().map(|(who, group)| ((*who).to_owned(), *group)).collect()
}

fn groups(minutes: u16, places: &[(&str, u8)]) -> Option<CallGroups> {
    Some(CallGroups { minutes, places: listed(places) })
}

fn place(person: &str, group: u8) -> CallAct {
    CallAct::Place { person: person.into(), group }
}

#[test]
fn whoever_leads_the_call_splits_it_and_moves_people() {
    let mut c = Call::new("split");
    assert_eq!((c.now(BO, T0), c.enforced()), (None, None));
    assert_eq!(c.act(BO, CallAct::Split { minutes: 0, places: listed(&[(BO, 1)]) }, T0), Err(CallError::NotAllowed));
    assert_eq!(c.act(ANA, place(BO, 1), T0), Err(CallError::NotAllowed), "it is not split");

    // Dee left a moment before.
    assert_eq!(c.split(0, &[(BO, 1), (CY, 2), ("dee@example.org", 2)]), groups(0, &[(BO, 1), (CY, 2)]));
    assert_eq!(c.now(CY, T0), groups(0, &[(BO, 1), (CY, 2)]));
    assert_eq!(c.enforced(), Some(listed(&[(BO, 1), (CY, 2)])));

    c.act(ANA, place(ANA, 2), T0).unwrap();
    assert_eq!(c.now(BO, T0), groups(0, &[(ANA, 2), (BO, 1), (CY, 2)]));
    for act in [place(BO, 2), place(CY, 0)] {
        assert_eq!(c.act(BO, act, T0), Err(CallError::NotAllowed));
    }
    assert_eq!(c.act(ANA, place("dee@example.org", 1), T0), Err(CallError::NoSuchCall));

    // Nobody is stuck in a group.
    assert_eq!(c.act(BO, place(BO, 0), T0).unwrap().groups, groups(0, &[(ANA, 2), (CY, 2)]));
    c.split(0, &[]);
    assert_eq!((c.now(CY, T0), c.enforced()), (None, Some(Vec::new())), "the media server may still have them");
}

#[test]
fn what_only_presenters_may_do_everybody_may_in_a_group() {
    let mut c = Call::new("speak");
    c.act(ANA, CallAct::OnlyPresenters(SPEAK), T0).unwrap();
    c.split(0, &[(BO, 1)]);
    let may = |c: &mut Call, who: &str| c.act(who, CallAct::Look, T0).unwrap().allows(who);
    assert_eq!((may(&mut c, BO), may(&mut c, CY)), (EVERYTHING, EVERYTHING & !SPEAK));
}

#[test]
fn everybody_is_together_again_when_the_time_is_up() {
    let mut c = Call::new("time");
    assert_eq!(c.split(2, &[(BO, 1), (CY, 2)]), groups(2, &[(BO, 1), (CY, 2)]));
    let minutes = |c: &mut Call, at| c.now(BO, at).map(|groups| groups.minutes);
    assert_eq!((minutes(&mut c, T0 + MINUTE - 1), minutes(&mut c, T0 + MINUTE)), (Some(2), Some(1)));
    c.now(CY, T0 + MINUTE);
    c.act(ANA, place(CY, 1), T0 + MINUTE).unwrap();
    assert_eq!(minutes(&mut c, T0 + 2 * MINUTE - 1), Some(1), "a move changes nothing of the time");
    // Nobody has to ask for it.
    c.server.sweep_calls(T0 + 2 * MINUTE).unwrap();
    assert_eq!((c.now(BO, T0 + 2 * MINUTE), c.enforced()), (None, Some(Vec::new())));
}

#[test]
fn somebody_who_comes_back_is_in_their_group_again_also_after_a_restart() {
    let mut c = Call::new("back");
    c.split(5, &[(BO, 1), (CY, 2)]);
    c.server.call_leave(&c.room, BO, c.call, T0).unwrap();
    assert_eq!(c.now(ANA, T0), groups(5, &[(CY, 2)]));
    let again = DurableServer::open(&c.path).unwrap();
    c.server = again;
    assert_eq!(c.enforced(), Some(listed(&[(BO, 1), (CY, 2)])));
    c.server.call_join(&c.room, BO, c.call, T0).unwrap();
    assert_eq!(c.now(BO, T0 + MINUTE), groups(4, &[(BO, 1), (CY, 2)]));

    for who in [ANA, BO, CY] {
        c.server.call_leave(&c.room, who, c.call, T0 + MINUTE).unwrap();
    }
    assert!(c.server.call_limits().is_empty(), "the call is over");
    c.call = c.server.call_start(&c.room, BO, false, T0 + MINUTE).unwrap();
    assert_eq!(c.now(BO, T0 + MINUTE), None);
}

#[test]
fn an_app_from_before_neither_reads_of_groups_nor_makes_any() {
    let mut c = Call::new("older");
    c.split(0, &[(BO, 1)]);
    let mut asks = |features: u64, act: CallAct| {
        let mut connection = Connection::with_features(ANA, FEATURE_CALLS | FEATURE_MORE);
        let act = Request::CallAct { room: c.room.clone(), call: c.call, act };
        let mut out = Vec::new();
        for request in [Request::MoreFeatures { features }, act] {
            out = connection.receive_durable(&mut c.server, &encode(&encode_request(1, &request).unwrap()).unwrap(), T0).unwrap();
        }
        let mut decoder = Decoder::new();
        decoder.push(&out);
        std::iter::from_fn(|| decoder.next_frame().unwrap()).find_map(|frame| crewcraft_proto::call_acts::decode_call_now(&frame).ok())
    };
    assert_eq!(asks(more::ALL, CallAct::Look).unwrap().1.groups, groups(0, &[(BO, 1)]));
    let older = more::ALL & !more::CALL_GROUPS;
    assert_eq!(asks(older, CallAct::Look).unwrap().1.groups, None);
    assert_eq!(asks(older, place(CY, 2)), None);
}

#[test]
fn a_guest_is_put_into_a_group_and_told_so() {
    let mut c = Call::new("guest");
    let draft = GuestMeetingDraft {
        room: c.server.create_room(ANA, "Visitors").unwrap(),
        start_ms: T0,
        duration: 30,
        title: "Planning".into(),
        agenda: String::new(),
        host_name: "Ana".into(),
        expires_ms: T0 + MIN_LINK_MS,
        lobby: true,
        confirm_direct: false,
    };
    c.room = draft.room.clone();
    let made = c.server.guest_meeting_save(ANA, &GuestMeetingChange::Create(draft), T0).unwrap();
    let GuestReply::Created { lobby, code } = made else { panic!("expected a new meeting") };
    c.call = c.server.join_meeting(ANA, lobby.meeting, T0).unwrap().1;
    c.server.call_key(&c.room, ANA, c.call, [1; 32], T0).unwrap();
    let gus = c.server.guest_entrance(|| T0).knock(PEER.into(), &code.0, "Gus").unwrap().proof;
    let revision = c.server.guest_lobby(ANA, lobby.meeting, T0).unwrap().revision;
    c.server.guest_lobby_decide(ANA, lobby.meeting, gus.guest, revision, GuestDecision::Admit, T0).unwrap();
    c.server.guest_entrance(|| T0).publish_key(PEER.into(), &gus, [9; 32]).unwrap();

    let guest = person(gus.guest);
    let told = |c: &mut Call| {
        let call = c.server.guest_view(&gus, T0).unwrap().call.unwrap();
        (call.group, call.people.iter().map(|person| person.apart).collect::<Vec<_>>())
    };
    assert_eq!(told(&mut c), (0, vec![false]));
    assert_eq!(c.split(0, &[(&guest, 2)]), groups(0, &[(&guest, 2)]));
    assert_eq!(told(&mut c), (2, vec![true]));
    c.act(ANA, place(ANA, 2), T0).unwrap();
    assert_eq!(told(&mut c), (2, vec![false]));
}
