//! T565: who may speak, show a camera and share a screen in a call, on the server: who chooses it, what each person is told
//! they may do, what the media server is told, and that a restart opens no call to everybody.
#![allow(clippy::unwrap_used)]

use std::fs;
use std::path::PathBuf;

use crewcraft_proto::call_acts::{CallAct, CallNow, decode_call_now};
use crewcraft_proto::call_roles::{CallRoles, EVERYTHING, MAX_PRESENTERS, SHARE, SHOW, SPEAK};
use crewcraft_proto::frame::{Decoder, encode};
use crewcraft_proto::more;
use crewcraft_proto::request::{FEATURE_CALLS, FEATURE_MORE, Request, Response, decode_response, encode_request};
use crewcraft_server_core::call_roles::CallLimits;
use crewcraft_server_core::calls::CallError;
use crewcraft_server_core::connection::Connection;
use crewcraft_server_core::dispatch::E_NOT_ALLOWED;
use crewcraft_server_core::durable::DurableServer;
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
        let path = std::env::temp_dir().join(format!("t565-{name}-{}", std::process::id()));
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

/// What only presenters may do, and who they are.
fn roles(only: u8, presenters: &[&str]) -> Option<CallRoles> {
    Some(CallRoles { only, presenters: presenters.iter().map(|person| (*person).to_owned()).collect() })
}

impl Drop for Call {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

#[test]
fn whoever_leads_the_call_chooses_who_may_do_what() {
    let mut c = Call::new("choose");
    assert_eq!(c.now(CY, T0).roles, roles(0, &[]));
    assert_eq!(c.now(CY, T0).allows(CY), EVERYTHING);
    for act in [CallAct::OnlyPresenters(SPEAK), CallAct::Present(CY.into()), CallAct::StopPresenting(BO.into())] {
        assert_eq!(c.act(CY, act, T0), Err(CallError::NotAllowed));
    }
    let now = c.act(BO, CallAct::OnlyPresenters(SPEAK | SHARE), T0).unwrap();
    assert_eq!((now.roles.clone(), now.allows(BO)), (roles(SPEAK | SHARE, &[]), EVERYTHING), "who leads the call may do everything");
    assert_eq!(c.now(CY, T0).allows(CY), SHOW);
    c.act(BO, CallAct::Present(CY.into()), T0).unwrap();
    let now = c.now(CY, T0);
    assert_eq!((now.roles.clone(), now.leads, now.allows(CY)), (roles(SPEAK | SHARE, &[CY]), false, EVERYTHING));
    assert_eq!(c.act(BO, CallAct::Present(DEE.into()), T0), Err(CallError::NoSuchCall), "Dee is not in the call");
    c.act(BO, CallAct::StopPresenting(CY.into()), T0).unwrap();
    assert_eq!(c.now(CY, T0).allows(CY), SHOW);
    c.act(BO, CallAct::OnlyPresenters(0), T0).unwrap();
    assert_eq!(c.now(CY, T0).allows(CY), EVERYTHING);
}

#[test]
fn the_media_server_is_told_who_may_and_for_which_calls() {
    let mut c = Call::new("limits");
    let limits = |c: &Call| c.server.call_limits().remove(&c.call);
    let only = |what, people: &[&str]| Some(CallLimits { what, people: people.iter().map(|person| (*person).to_owned()).collect(), groups: None });
    assert_eq!(limits(&c), None);
    c.act(BO, CallAct::Present(CY.into()), T0).unwrap();
    assert_eq!(limits(&c), None, "a presenter where everybody may do everything");
    c.act(BO, CallAct::OnlyPresenters(SHOW), T0).unwrap();
    assert_eq!(limits(&c), only(SHOW, &[BO, CY]));
    // Ana owns the room, Dee does not.
    for person in [ANA, DEE] {
        c.server.call_join(&c.room, person, c.call, T0).unwrap();
    }
    assert_eq!(limits(&c), only(SHOW, &[ANA, BO, CY]));
    // A presenter who comes back still is one.
    c.server.call_leave(&c.room, CY, c.call, T0).unwrap();
    assert_eq!(limits(&c), only(SHOW, &[ANA, BO]));
    c.server.call_join(&c.room, CY, c.call, T0).unwrap();
    assert_eq!(limits(&c), only(SHOW, &[ANA, BO, CY]));
    c.act(BO, CallAct::OnlyPresenters(0), T0).unwrap();
    assert_eq!(limits(&c), only(0, &[]), "the media server may still have the last");
    for person in [ANA, BO, CY, DEE] {
        c.server.call_leave(&c.room, person, c.call, T0).unwrap();
    }
    assert!(c.server.call_limits().is_empty(), "the call is over");
    c.call = c.server.call_start(&c.room, BO, false, T0).unwrap();
    assert_eq!(c.now(BO, T0).roles, roles(0, &[]), "the next call begins with none");
}

#[test]
fn a_restart_keeps_the_roles() {
    let mut c = Call::new("restart");
    c.act(BO, CallAct::OnlyPresenters(SPEAK), T0).unwrap();
    c.act(BO, CallAct::Present(CY.into()), T0).unwrap();
    let before = (c.now(CY, T0).roles, c.server.call_limits());
    let again = DurableServer::open(&c.path).unwrap();
    c.server = again;
    assert_eq!((c.now(CY, T0).roles, c.server.call_limits()), before);
}

#[test]
fn there_is_a_most_of_presenters() {
    let mut c = Call::new("most");
    for n in 0..=MAX_PRESENTERS {
        let person = format!("p{n}@example.org");
        c.server.add_member(&c.room, ANA, &person, Role::Member).unwrap();
        c.server.call_join(&c.room, &person, c.call, T0).unwrap();
        let made = c.act(BO, CallAct::Present(person), T0);
        assert_eq!(made.is_ok(), n < MAX_PRESENTERS, "{n}: {made:?}");
    }
}

#[test]
fn an_older_app_is_told_what_it_knows() {
    let mut c = Call::new("wire");
    c.act(BO, CallAct::OnlyPresenters(SPEAK), T0).unwrap();
    let (room, call) = (c.room.clone(), c.call);
    let mut told = |more: u64, act: CallAct| {
        let mut bo = Connection::with_features(BO, FEATURE_CALLS | FEATURE_MORE);
        let mut ask = |request: &Request| bo.receive_durable(&mut c.server, &encode(&encode_request(1, request).unwrap()).unwrap(), T0).unwrap();
        ask(&Request::MoreFeatures { features: more });
        let mut decoder = Decoder::new();
        decoder.push(&ask(&Request::CallAct { room: room.clone(), call, act }));
        let answer = decode_response(&decoder.next_frame().unwrap().unwrap()).unwrap().1;
        (answer, decoder.next_frame().unwrap().map(|frame| decode_call_now(&frame).unwrap().1.roles))
    };
    let both = more::CALL_ACTS | more::CALL_ROLES;
    assert_eq!(told(both, CallAct::Look), (Response::Ok { cursor: call }, Some(roles(SPEAK, &[]))));
    assert_eq!(told(more::CALL_ACTS, CallAct::Look), (Response::Ok { cursor: call }, Some(None)));
    let (refused, frame) = told(more::CALL_ACTS, CallAct::OnlyPresenters(0));
    assert!(matches!(refused, Response::Error { code: E_NOT_ALLOWED, .. }) && frame.is_none());
    assert_eq!(told(both, CallAct::OnlyPresenters(0)), (Response::Ok { cursor: call }, Some(roles(0, &[]))));
}
