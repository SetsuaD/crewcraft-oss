//! T510: raised hands, reactions, muting everybody else and the spotlight on the server: who may do what, what everybody in
//! the call is told, and when it ends.
#![allow(clippy::unwrap_used)]

use std::fs;
use std::path::PathBuf;

use crewcraft_proto::call_acts::{CallAct, CallNow, decode_call_now};
use crewcraft_proto::call_roles::CallRoles;
use crewcraft_proto::frame::{Decoder, encode};
use crewcraft_proto::more;
use crewcraft_proto::request::{FEATURE_CALLS, FEATURE_MORE, Request, Response, decode_response, encode_request};
use crewcraft_server_core::call_acts::REACTION_MS;
use crewcraft_server_core::calls::{CallError, HEARTBEAT_TIMEOUT_MS};
use crewcraft_server_core::connection::Connection;
use crewcraft_server_core::dispatch::{E_NO_SUCH_CALL, E_NOT_ALLOWED};
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::meetings::Draft;
use crewcraft_server_core::room::Role;

const T0: u64 = 1_800_000_000_000;
const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";
const DEE: &str = "dee@example.org";

struct Call {
    path: PathBuf,
    server: DurableServer,
    room: String,
    call: u64,
}

impl Call {
    /// Ana's room, a call that Bo started, and Cy in it. Dee is in the room only.
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("t510-{name}-{}", std::process::id()));
        let _ = fs::remove_file(&path);
        let mut server = DurableServer::open(&path).unwrap();
        let room = server.create_room(ANA, "Project").unwrap();
        for person in [BO, CY, DEE] {
            server.add_member(&room, ANA, person, Role::Member).unwrap();
        }
        let call = server.call_start(&room, BO, false, T0).unwrap();
        server.call_join(&room, CY, call, T0).unwrap();
        Self { path, server, room, call }
    }

    fn act(&mut self, who: &str, act: CallAct, now_ms: u64) -> Result<CallNow, CallError> {
        self.server.call_act(&self.room, who, self.call, &act, now_ms)
    }

    fn now(&mut self, who: &str, now_ms: u64) -> CallNow {
        self.act(who, CallAct::Look, now_ms).unwrap()
    }
}

impl Drop for Call {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

#[test]
fn hands_stay_in_the_order_they_went_up() {
    let mut c = Call::new("hands");
    c.server.call_join(&c.room, ANA, c.call, T0).unwrap();
    for who in [CY, ANA, BO, CY] {
        c.act(who, CallAct::RaiseHand, T0).unwrap();
    }
    assert_eq!(c.now(BO, T0).hands, [CY, ANA, BO], "a hand that is up keeps its place");
    c.act(CY, CallAct::LowerHand, T0).unwrap();
    c.act(CY, CallAct::RaiseHand, T0).unwrap();
    assert_eq!(c.now(BO, T0).hands, [ANA, BO, CY]);

    // Whoever leads takes down one, or all.
    assert_eq!(c.act(CY, CallAct::LowerHandOf(ANA.into()), T0), Err(CallError::NotAllowed));
    assert_eq!(c.act(CY, CallAct::LowerHands, T0), Err(CallError::NotAllowed));
    assert_eq!(c.act(BO, CallAct::LowerHandOf(ANA.into()), T0).unwrap().hands, [BO, CY]);
    assert_eq!(c.act(BO, CallAct::LowerHands, T0).unwrap().hands, [""; 0]);
}

#[test]
fn a_reaction_shows_for_a_moment() {
    let mut c = Call::new("reactions");
    c.act(CY, CallAct::React(1), T0).unwrap();
    let first = c.now(BO, T0).reactions;
    assert_eq!(first.iter().map(|r| (r.person.as_str(), r.reaction)).collect::<Vec<_>>(), [(CY, 1)]);
    // The same again is a new one, and takes the place of the first.
    c.act(CY, CallAct::React(1), T0 + 1_000).unwrap();
    let again = c.now(BO, T0 + 1_000).reactions;
    assert!(again.len() == 1 && again[0].number > first[0].number);
    assert_eq!(c.now(BO, T0 + 999 + REACTION_MS).reactions, again);
    assert_eq!(c.now(BO, T0 + 1_000 + REACTION_MS).reactions, []);
}

#[test]
fn whoever_leads_the_call_mutes_the_others_and_chooses_the_spotlight() {
    let mut c = Call::new("leads");
    c.server.call_join(&c.room, ANA, c.call, T0).unwrap();
    // Bo started it, and Ana made the room.
    assert_eq!([ANA, BO, CY].map(|who| c.now(who, T0).leads), [true, true, false]);
    assert_eq!(c.now(CY, T0).muted_ms, 0);
    let muted = c.act(BO, CallAct::MuteOthers, T0).unwrap();
    // The app acts on a later time only, so two within one moment are still two.
    let again = c.act(ANA, CallAct::MuteOthers, T0).unwrap();
    assert!(muted.muted_ms > 0 && again.muted_ms > muted.muted_ms);
    assert_eq!((muted.muted_by.as_str(), again.muted_by.as_str()), (BO, ANA));
    let seen = c.now(CY, T0);
    assert_eq!((seen.muted_ms, seen.muted_by.as_str()), (again.muted_ms, ANA));

    c.act(BO, CallAct::Spotlight(CY.into()), T0).unwrap();
    assert_eq!(c.now(ANA, T0).spotlight.as_deref(), Some(CY));
    assert_eq!(c.act(BO, CallAct::Spotlight(DEE.into()), T0), Err(CallError::NoSuchCall), "Dee is not in the call");
    for act in [CallAct::MuteOthers, CallAct::Spotlight(CY.into()), CallAct::EndSpotlight] {
        assert_eq!(c.act(CY, act, T0), Err(CallError::NotAllowed));
    }
    let now = c.now(CY, T0);
    assert_eq!((now.spotlight.as_deref(), now.muted_ms), (Some(CY), again.muted_ms), "nothing of what was refused was done");
    assert_eq!(c.act(ANA, CallAct::EndSpotlight, T0).unwrap().spotlight, None);
}

#[test]
fn whoever_called_a_meeting_leads_its_call() {
    let mut c = Call::new("meeting");
    c.server.call_leave(&c.room, BO, c.call, T0).unwrap();
    c.server.call_leave(&c.room, CY, c.call, T0).unwrap();
    let draft = Draft { title: "Plan", start_ms: T0 + 60_000, duration: 30, agenda: "" };
    let meeting = c.server.schedule_meeting(&c.room, CY, &draft, T0).unwrap();
    c.call = c.server.join_meeting(BO, meeting, T0).unwrap().1;
    c.server.join_meeting(CY, meeting, T0).unwrap();
    c.server.join_meeting(DEE, meeting, T0).unwrap();
    assert_eq!([BO, CY, DEE].map(|who| c.now(who, T0).leads), [true, true, false]);
}

#[test]
fn what_a_person_did_goes_with_them_and_with_the_call() {
    let mut c = Call::new("gone");
    let (room, call) = (c.room.clone(), c.call);
    c.act(CY, CallAct::RaiseHand, T0).unwrap();
    c.act(CY, CallAct::React(2), T0).unwrap();
    c.act(BO, CallAct::Spotlight(CY.into()), T0).unwrap();
    c.server.call_leave(&room, CY, call, T0).unwrap();
    let now = c.now(BO, T0);
    assert!(now.hands.is_empty() && now.reactions.is_empty() && now.spotlight.is_none(), "{now:?}");
    assert_eq!(c.act(CY, CallAct::RaiseHand, T0), Err(CallError::NoSuchCall));
    assert_eq!(c.act("stranger@example.org", CallAct::Look, T0), Err(CallError::NotMember));

    // Asking keeps a person in the call as a heartbeat does; one who says nothing is taken out, with their hand.
    c.server.call_join(&room, CY, call, T0).unwrap();
    c.act(CY, CallAct::RaiseHand, T0).unwrap();
    let later = T0 + HEARTBEAT_TIMEOUT_MS;
    assert_eq!(c.now(BO, later).hands, [CY]);
    assert_eq!(c.now(BO, later + 1).hands, [""; 0]);

    // The next call of the room starts without any of it.
    c.act(BO, CallAct::RaiseHand, later).unwrap();
    c.act(BO, CallAct::MuteOthers, later).unwrap();
    c.server.call_leave(&room, BO, call, later).unwrap();
    c.call = c.server.call_start(&room, BO, false, later).unwrap();
    assert_eq!(c.now(BO, later), CallNow { leads: true, roles: Some(CallRoles::default()), ..CallNow::default() });
}

#[test]
fn only_an_app_that_knows_of_it_is_answered() {
    let mut c = Call::new("wire");
    let (room, call) = (c.room.clone(), c.call);
    let ask = |connection: &mut Connection, server: &mut DurableServer, request: &Request| {
        let out = connection.receive_durable(server, &encode(&encode_request(1, request).unwrap()).unwrap(), T0).unwrap();
        let mut decoder = Decoder::new();
        decoder.push(&out);
        let answer = decode_response(&decoder.next_frame().unwrap().unwrap()).unwrap().1;
        (answer, decoder.next_frame().unwrap().map(|frame| decode_call_now(&frame).unwrap()))
    };
    let raise = |call| Request::CallAct { room: room.clone(), call, act: CallAct::RaiseHand };
    let mut cy = Connection::with_features(CY, FEATURE_CALLS | FEATURE_MORE);
    let (refused, frame) = ask(&mut cy, &mut c.server, &raise(call));
    assert!(matches!(refused, Response::Error { code: E_NOT_ALLOWED, .. }) && frame.is_none());
    let known = ask(&mut cy, &mut c.server, &Request::MoreFeatures { features: more::CALL_ACTS }).0;
    assert_eq!(known, Response::Ok { cursor: more::CALL_ACTS });
    let (answer, frame) = ask(&mut cy, &mut c.server, &raise(call));
    assert_eq!(answer, Response::Ok { cursor: call });
    assert_eq!(frame, Some((1, CallNow { hands: vec![CY.into()], ..CallNow::default() })));
    let (refused, frame) = ask(&mut cy, &mut c.server, &raise(call + 1));
    assert!(matches!(refused, Response::Error { code: E_NO_SUCH_CALL, .. }) && frame.is_none());
}
