//! T649: a call on hold on the server: who is told, what the media server does, what ends it, and who may ask for it.
#![allow(clippy::unwrap_used)]

use std::fs;
use std::path::PathBuf;

use crewcraft_media_auth::Issuer;
use crewcraft_proto::call_acts::{CallAct, CallNow, decode_call_now};
use crewcraft_proto::frame::{Decoder, encode};
use crewcraft_proto::more;
use crewcraft_proto::request::{FEATURE_CALLS, FEATURE_MORE, Request, Response, decode_response, encode_request};
use crewcraft_server_core::calls::HEARTBEAT_TIMEOUT_MS;
use crewcraft_server_core::connection::Connection;
use crewcraft_server_core::dispatch::E_NOT_ALLOWED;
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::media::{MediaEvent, MediaIssuer};
use crewcraft_server_core::room::Role;

const T0: u64 = 1_800_000_000_000;
const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";

struct Call {
    path: PathBuf,
    server: DurableServer,
    room: String,
    call: u64,
}

impl Call {
    /// Ana's room, and a call with her and Bo in it.
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("t649-{name}-{}", std::process::id()));
        let _ = fs::remove_file(&path);
        let mut server = DurableServer::open(&path).unwrap();
        let key = Issuer::from_pkcs8(&Issuer::generate().unwrap()).unwrap();
        server.set_media(MediaIssuer::new(key, "media.example.org", "192.0.2.1:3478"));
        let room = server.create_room(ANA, "Project").unwrap();
        server.add_member(&room, ANA, BO, Role::Member).unwrap();
        let call = server.call_start(&room, ANA, false, T0).unwrap();
        server.call_join(&room, BO, call, T0).unwrap();
        Self { path, server, room, call }
    }

    fn act(&mut self, who: &str, act: CallAct, now_ms: u64) -> CallNow {
        self.server.call_act(&self.room, who, self.call, &act, now_ms).unwrap()
    }

    fn held(&mut self, now_ms: u64) -> Vec<String> {
        self.act(ANA, CallAct::Look, now_ms).held
    }
}

impl Drop for Call {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

#[test]
fn whoever_holds_the_call_is_in_it_without_sound_until_they_join_again() {
    let mut c = Call::new("holds");
    let (room, call) = (c.room.clone(), c.call);
    let dropped = [MediaEvent::DropPerson { call, person: BO.into() }];
    c.act(BO, CallAct::RaiseHand, T0);
    c.act(ANA, CallAct::Spotlight(BO.into()), T0);
    c.server.take_media_events();
    assert_eq!(c.act(BO, CallAct::Hold, T0).held, [BO]);
    assert_eq!(c.server.take_media_events(), dropped);
    let now = c.act(ANA, CallAct::Look, T0);
    assert!(now.held == [BO] && now.hands.is_empty() && now.spotlight.is_none(), "{now:?}");

    // The app says it again and again, which keeps the person in the call and drops nobody.
    let later = T0 + HEARTBEAT_TIMEOUT_MS;
    c.act(BO, CallAct::Hold, later);
    c.held(later);
    assert_eq!((c.held(later + HEARTBEAT_TIMEOUT_MS), c.server.take_media_events()), (vec![BO.to_owned()], Vec::new()));

    c.server.call_join(&room, BO, call, later).unwrap();
    assert!(c.held(later).is_empty());
    c.act(BO, CallAct::Hold, later);
    assert_eq!(c.server.take_media_events(), dropped);

    // Leaving ends it, and so does the last one's leaving.
    c.server.call_leave(&room, BO, call, later).unwrap();
    assert!(c.held(later).is_empty());
    c.server.call_join(&room, BO, call, later).unwrap();
    assert!(c.held(later).is_empty());
    // Joining again keeps the person in the call as a heartbeat does.
    let (soon, much_later) = (later + 1_000, later + 1_000 + HEARTBEAT_TIMEOUT_MS);
    c.server.call_join(&room, BO, call, soon).unwrap();
    c.held(soon);
    c.held(much_later);
    assert!(c.server.open_call(&room).is_some_and(|open| open.present.contains_key(BO)));
    c.act(BO, CallAct::Hold, much_later);
    c.server.call_leave(&room, ANA, call, much_later).unwrap();
    assert!(c.server.open_call(&room).is_some_and(|open| open.present.contains_key(BO)), "the call waits for whoever holds it");
}

#[test]
fn only_an_app_that_knows_of_it_may_hold_and_is_told() {
    let mut c = Call::new("wire");
    let (room, call) = (c.room.clone(), c.call);
    let mut ask = |who: &str, features: u64, act: CallAct| {
        let mut connection = Connection::with_features(who, FEATURE_CALLS | FEATURE_MORE);
        let request = Request::CallAct { room: room.clone(), call, act };
        let mut out = Vec::new();
        for request in [Request::MoreFeatures { features }, request] {
            out = connection.receive_durable(&mut c.server, &encode(&encode_request(1, &request).unwrap()).unwrap(), T0).unwrap();
        }
        let mut decoder = Decoder::new();
        decoder.push(&out);
        let answer = decode_response(&decoder.next_frame().unwrap().unwrap()).unwrap().1;
        (answer, decoder.next_frame().unwrap().map(|frame| decode_call_now(&frame).unwrap().1))
    };
    let roles = more::CALL_ACTS | more::CALL_ROLES;
    let (refused, frame) = ask(BO, roles, CallAct::Hold);
    assert!(matches!(refused, Response::Error { code: E_NOT_ALLOWED, .. }) && frame.is_none());
    let (answer, frame) = ask(BO, roles | more::CALL_HOLD, CallAct::Hold);
    assert_eq!((answer, frame.unwrap().held), (Response::Ok { cursor: call }, vec![BO.to_owned()]));
    // An older app is told all the rest.
    let old = ask(ANA, roles, CallAct::Look).1.unwrap();
    assert!(old.held.is_empty() && old.roles.is_some());
    assert_eq!(ask(ANA, roles | more::CALL_HOLD, CallAct::Look).1.unwrap().held, [BO]);
}
