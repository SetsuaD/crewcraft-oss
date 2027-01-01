//! T650: somebody in a call rings somebody else of its room into it: who is told, for how long, and who cannot be rung.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::path::PathBuf;

use crewcraft_proto::call_acts::{CallAct, CallNow};
use crewcraft_proto::frame::{Decoder, encode};
use crewcraft_proto::guest::{GuestMeetingChange, GuestMeetingDraft, GuestReply};
use crewcraft_proto::more;
use crewcraft_proto::push::{CALL_RUNG, Push, decode_push};
use crewcraft_proto::request::{FEATURE_CALLS, FEATURE_MORE, Request, encode_request};
use crewcraft_server_core::call_acts::RING_MS;
use crewcraft_server_core::calls::CallError;
use crewcraft_server_core::connection::Connection;
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::guests::MIN_LINK_MS;
use crewcraft_server_core::room::Role;

const T0: u64 = 1_800_000_000_000;
const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";
const KNOWS: u64 = more::CALL_ACTS | more::CALL_ROLES | more::CALL_HOLD;

struct Call {
    path: PathBuf,
    server: DurableServer,
    room: String,
    call: u64,
}

impl Call {
    /// Ana's room with Bo and Cy, and a call that she is in alone.
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("t650-{name}-{}", std::process::id()));
        let _ = fs::remove_file(&path);
        let mut server = DurableServer::open(&path).unwrap();
        let room = server.create_room(ANA, "Project").unwrap();
        for who in [BO, CY] {
            server.add_member(&room, ANA, who, Role::Member).unwrap();
        }
        let call = server.call_start(&room, ANA, false, T0).unwrap();
        Self { path, server, room, call }
    }

    fn act(&mut self, who: &str, act: CallAct, now_ms: u64) -> Result<CallNow, CallError> {
        self.server.call_act(&self.room, who, self.call, &act, now_ms)
    }

    fn ring(&mut self, who: &str, now_ms: u64) -> Result<CallNow, CallError> {
        self.act(ANA, CallAct::Ring(who.into()), now_ms)
    }

    /// Who rings `who`, as their app reads it with the room, and the number of that ring.
    fn rings(&mut self, who: &str, features: u64) -> Option<(u64, String)> {
        let mut connection = Connection::with_features(who, FEATURE_CALLS | FEATURE_MORE);
        let mut out = Vec::new();
        for request in [Request::MoreFeatures { features }, Request::Sync { room: self.room.clone(), cursor: 0 }] {
            out = connection.receive_durable(&mut self.server, &encode(&encode_request(1, &request).unwrap()).unwrap(), T0).unwrap();
        }
        let mut decoder = Decoder::new();
        decoder.push(&out);
        std::iter::from_fn(|| decoder.next_frame().unwrap()).filter(|frame| frame[0] == CALL_RUNG).find_map(|frame| match decode_push(&frame) {
            Ok(Push::CallRung { number, by, call, .. }) if call == self.call => Some((number, by)),
            _ => None,
        })
    }
}

impl Drop for Call {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

#[test]
fn who_is_rung_is_told_for_a_while_or_until_they_join() {
    let mut c = Call::new("told");
    assert_eq!(c.rings(BO, KNOWS), None);
    assert_eq!(c.ring(BO, T0).unwrap().rung, [BO]);
    let (first, by) = c.rings(BO, KNOWS).unwrap();
    assert_eq!((by.as_str(), c.rings(CY, KNOWS)), (ANA, None));
    assert_eq!(c.rings(BO, KNOWS & !more::CALL_HOLD), None, "an app from before this");

    // Once more while it rings is the same ring. Later it is another one.
    c.ring(BO, T0 + 1_000).unwrap();
    assert_eq!(c.rings(BO, KNOWS).unwrap().0, first);
    assert_eq!(c.act(ANA, CallAct::Look, T0 + RING_MS - 1).unwrap().rung, [BO]);
    assert!(c.act(ANA, CallAct::Look, T0 + RING_MS).unwrap().rung.is_empty());
    assert_eq!(c.rings(BO, KNOWS), None);
    let again = T0 + RING_MS + 1;
    c.ring(BO, again).unwrap();
    assert!(c.rings(BO, KNOWS).unwrap().0 > first);

    let (room, call) = (c.room.clone(), c.call);
    c.server.call_join(&room, BO, call, again).unwrap();
    assert!(c.act(ANA, CallAct::Look, again).unwrap().rung.is_empty());
    assert!(c.ring(BO, again).unwrap().rung.is_empty(), "he is in it");
    // Whoever was asked into the call asks others.
    assert_eq!(c.act(BO, CallAct::Ring(CY.into()), again).unwrap().rung, [CY]);
}

#[test]
fn only_somebody_of_the_room_is_rung_and_only_from_within_the_call() {
    let mut c = Call::new("who");
    assert_eq!(c.ring("dee@example.org", T0), Err(CallError::NoSuchPerson));
    assert_eq!(c.act(BO, CallAct::Ring(CY.into()), T0), Err(CallError::NoSuchCall));
    assert!(c.act(ANA, CallAct::Look, T0).unwrap().rung.is_empty());

    // A call with guests is joined through its meeting.
    let room = c.server.create_room(ANA, "Planning").unwrap();
    c.server.add_member(&room, ANA, BO, Role::Member).unwrap();
    let draft = GuestMeetingDraft {
        room: room.clone(),
        start_ms: T0,
        duration: 30,
        title: "Planning".into(),
        agenda: String::new(),
        host_name: "Ana".into(),
        expires_ms: T0 + MIN_LINK_MS,
        lobby: true,
        confirm_direct: false,
    };
    let Ok(GuestReply::Created { lobby, .. }) = c.server.guest_meeting_save(ANA, &GuestMeetingChange::Create(draft), T0) else { panic!() };
    (c.room, c.call) = c.server.join_meeting(ANA, lobby.meeting, T0).unwrap();
    assert_eq!(c.ring(BO, T0), Err(CallError::NotAllowed));
}
