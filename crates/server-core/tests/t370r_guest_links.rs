//! T370r: the server tells staff where the guest link of their meeting leads.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_proto::guest::{GuestMeetingChange, GuestMeetingDraft, GuestReply};
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::guest_gate::GateKey;
use crewcraft_server_core::guests::{GuestError, MIN_LINK_MS};

const HOST: &str = "host@example.org";
const NOW: u64 = 1_800_000_000_000;

#[test]
fn only_staff_of_the_meeting_learn_where_its_open_link_leads() {
    let path = std::env::temp_dir().join(format!("crewcraft-t370r-{}", std::process::id()));
    let mut rooms = DurableServer::open(&path).unwrap();
    let room = rooms.create_room(HOST, "Planning").unwrap();
    let draft = GuestMeetingDraft {
        room,
        start_ms: NOW,
        duration: 30,
        title: "Planning".into(),
        agenda: String::new(),
        host_name: "Host".into(),
        expires_ms: NOW + MIN_LINK_MS,
        lobby: true,
        confirm_direct: false,
    };
    let GuestReply::Created { lobby, .. } = rooms.guest_meeting_save(HOST, &GuestMeetingChange::Create(draft), NOW).unwrap() else {
        panic!("expected a new meeting");
    };
    let meeting = lobby.meeting;
    assert!(!rooms.has_guest_entrance());
    assert!(matches!(rooms.guest_link_place(HOST, meeting, NOW), Err(GuestError::NotAllowed)));

    let key = GateKey::generate();
    rooms.set_guest_entrance("meet.example.org".into(), 8443, key.clone());
    let place = rooms.guest_link_place(HOST, meeting, NOW).unwrap();
    assert_eq!((place.meeting, place.host.as_str(), place.port), (meeting, "meet.example.org", 8443));
    assert_eq!(key.check(&place.gate, NOW + MIN_LINK_MS - 1), Ok(meeting));
    assert!(key.check(&place.gate, NOW + MIN_LINK_MS).is_err(), "the gate ends with the link");
    assert!(rooms.guest_link_place("other@example.org", meeting, NOW).is_err());
    assert!(rooms.guest_link_place(HOST, meeting + 1, NOW).is_err());
    rooms.guest_link_close(HOST, meeting, lobby.revision, NOW).unwrap();
    assert!(matches!(rooms.guest_link_place(HOST, meeting, NOW), Err(GuestError::LinkClosed)));
    drop(rooms);
    let _ = std::fs::remove_file(&path);
}
