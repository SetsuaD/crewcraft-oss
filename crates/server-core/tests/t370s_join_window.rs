//! T370s: guests come in from 15 minutes before the start of their meeting until 60 minutes after its end, and while its
//! call runs.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::cell::Cell;
use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;

use crewcraft_proto::guest::{GuestMeetingChange, GuestMeetingDraft, GuestReply, join_window};
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::guests::{GuestEntrance, GuestError, GuestKnock, GuestOpens, GuestPreview, GuestProof, MIN_LINK_MS};

const HOST: &str = "host@example.org";
const NOW: u64 = 1_800_000_000_000;
const MINUTE: u64 = 60_000;
const HOUR: u64 = 60 * MINUTE;
const LENGTH: u16 = 30;

struct Lab {
    rooms: DurableServer,
    room: String,
    path: PathBuf,
    /// Moves on with every request, so that the limit on their number is not what is tried.
    asked: Cell<u8>,
}

impl Drop for Lab {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

impl Lab {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("crewcraft-t370s-{name}-{}", std::process::id()));
        let mut rooms = DurableServer::open(&path).unwrap();
        let room = rooms.create_room(HOST, "Planning").unwrap();
        Self { rooms, room, path, asked: Cell::new(0) }
    }

    /// A meeting that starts then, with a link that ends then: its number and its code.
    fn meeting(&mut self, start_ms: u64, expires_ms: u64) -> (u64, String) {
        let draft = GuestMeetingDraft {
            room: self.room.clone(),
            start_ms,
            duration: LENGTH,
            title: "Planning".into(),
            agenda: String::new(),
            host_name: "Host".into(),
            expires_ms,
            lobby: true,
            confirm_direct: false,
        };
        let GuestReply::Created { lobby, code } = self.rooms.guest_meeting_save(HOST, &GuestMeetingChange::Create(draft), NOW).unwrap() else {
            panic!("expected a new meeting");
        };
        (lobby.meeting, code.0.clone())
    }

    fn peer(&self) -> IpAddr {
        self.asked.set(self.asked.get() + 1);
        IpAddr::V4(Ipv4Addr::new(192, 0, 2, self.asked.get()))
    }

    fn look(&mut self, code: &str, now: u64) -> Result<GuestPreview, GuestError> {
        let peer = self.peer();
        self.rooms.guest_entrance(|| now).lookup(peer, code)
    }

    fn opens(&mut self, code: &str, now: u64) -> Option<GuestOpens> {
        self.look(code, now).unwrap().opens
    }

    fn knock(&mut self, code: &str, now: u64) -> Result<GuestKnock, GuestError> {
        let peer = self.peer();
        self.rooms.guest_entrance(|| now).knock(peer, code, "Ada")
    }

    fn status(&mut self, proof: &GuestProof, now: u64) -> Result<(), GuestError> {
        let peer = self.peer();
        self.rooms.guest_entrance(|| now).status(peer, proof).map(|_| ())
    }
}

#[test]
fn a_meeting_opens_shortly_before_it_starts_and_shuts_after_it_ended() {
    let mut lab = Lab::new("window");
    let start = NOW + 5 * HOUR;
    let (meeting, code) = lab.meeting(start, NOW + 24 * HOUR);
    let (from, until) = join_window(start, LENGTH);
    assert!(from < start && until > start + u64::from(LENGTH) * MINUTE);

    let early = lab.look(&code, NOW).unwrap();
    assert_eq!((early.title.as_str(), early.opens), ("Planning", Some(GuestOpens { at_ms: from, in_ms: from - NOW })));
    assert_eq!(lab.opens(&code, from - 1), Some(GuestOpens { at_ms: from, in_ms: 1 }));
    assert!(matches!(lab.knock(&code, from - 1), Err(GuestError::NotAllowed)), "nobody is told of a guest before");
    assert!(lab.rooms.guest_link_live(meeting, NOW), "the link says when it opens");

    assert_eq!(lab.opens(&code, from), None);
    let proof = lab.knock(&code, from).unwrap().proof;
    assert!(lab.knock(&code, until - 1).is_ok());
    lab.status(&proof, until - 1).unwrap();

    assert_eq!(lab.look(&code, until), Err(GuestError::LinkClosed));
    assert!(matches!(lab.knock(&code, until), Err(GuestError::LinkClosed)));
    assert_eq!(lab.status(&proof, until), Err(GuestError::LinkClosed));
    assert!(!lab.rooms.guest_link_live(meeting, until));
    let lobby = lab.rooms.guest_lobby(HOST, meeting, until).unwrap();
    assert!(!lobby.closed && lab.rooms.guest_link_close(HOST, meeting, lobby.revision, until).is_ok(), "colleagues still see to it");
}

#[test]
fn a_running_call_keeps_its_meeting_open() {
    let mut lab = Lab::new("call");
    let start = NOW + 5 * HOUR;
    let (meeting, code) = lab.meeting(start, NOW + 24 * HOUR);
    let (_, other) = lab.meeting(start, NOW + 24 * HOUR);
    let call = lab.rooms.join_meeting(HOST, meeting, NOW).unwrap().1;
    assert_eq!(lab.opens(&code, NOW), None, "the host began before the time");
    assert!(lab.opens(&other, NOW).is_some(), "that says nothing of another meeting in the room");
    let proof = lab.knock(&code, NOW).unwrap().proof;
    lab.rooms.call_leave(&lab.room.clone(), HOST, call, NOW + 1).unwrap();
    assert!(lab.opens(&code, NOW + 1).is_some());
    lab.status(&proof, NOW + 1).unwrap();

    let (_, until) = join_window(start, LENGTH);
    let _ = lab.rooms.join_meeting(HOST, meeting, until - 1).unwrap();
    assert_eq!(lab.opens(&code, until + 1), None, "it goes on past the time");
    assert_eq!(lab.look(&other, until + 1), Err(GuestError::LinkClosed));
}

#[test]
fn a_call_does_not_outlive_the_link() {
    let mut lab = Lab::new("link");
    let ends = NOW + MIN_LINK_MS;
    let (meeting, code) = lab.meeting(NOW, ends);
    let _ = lab.rooms.join_meeting(HOST, meeting, ends - 1).unwrap();
    assert_eq!(lab.opens(&code, ends - 1), None);
    assert!(!lab.rooms.guest_link_live(meeting, ends));
    assert_eq!(lab.look(&code, ends), Err(GuestError::LinkClosed));
}

#[test]
fn the_entrance_is_dark_when_every_meeting_is_over() {
    let mut lab = Lab::new("dark");
    let (_, first) = join_window(NOW, LENGTH);
    let (_, second) = join_window(NOW + 5 * HOUR, LENGTH);
    let _ = lab.meeting(NOW + 5 * HOUR, NOW + 24 * HOUR);
    let _ = lab.meeting(NOW, NOW + 48 * HOUR);
    assert!(lab.rooms.any_guest_link_live(first), "one is still to come, though its link ends first");
    assert!(lab.rooms.any_guest_link_live(second - 1));
    assert!(!lab.rooms.any_guest_link_live(second), "both links have not expired, and lead nowhere");
}
