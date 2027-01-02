//! T638: `export` of the real server program has the meetings and calls of a room with all that is known of them, and in the
//! export of a person only what is theirs. On a stopped server, so it runs on every system.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::process::{Command, Stdio};

use crewcraft_proto::answers::Answer;
use crewcraft_proto::guest::{GuestDecision, GuestMeetingChange, GuestMeetingDraft, GuestReply};
use crewcraft_proto::later::Every;
use crewcraft_proto::new_room::FoundPeople;
use crewcraft_proto::series::About;
use crewcraft_server::server_install::{self, ServerConfig};
use crewcraft_server::server_name::ServerName;
use crewcraft_server_core::guests::GuestEntrance;
use crewcraft_server_core::meetings::Draft;
use crewcraft_server_core::new_room::People;
use crewcraft_server_core::room::Role;
use serde_json::{Value, json};

const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";
const PEER: IpAddr = IpAddr::V4(Ipv4Addr::new(198, 51, 100, 1));
/// 2026-03-01T00:00:00Z.
const FIRST: u64 = 1_772_323_200_000;
const MINUTE: u64 = 60_000;
const DAY: u64 = 24 * 60 * MINUTE;

fn at(minutes: u64) -> u64 {
    FIRST + minutes * MINUTE
}

/// Everybody is an administrator.
struct Staff;

impl People for Staff {
    fn includes(&self, _: &str) -> bool {
        true
    }

    fn find(&self, _: &str, _: &str) -> FoundPeople {
        FoundPeople::default()
    }

    fn administers(&self, _: &str) -> bool {
        true
    }
}

/// A stopped server. Ana called a meeting, which she and Bo came to; a second one for a guest; and one that repeats, from
/// the next day on. Bo said no to the second, and called Cy, who did not come.
struct Fixture {
    folder: PathBuf,
    room: String,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.folder);
    }
}

impl Fixture {
    fn new(name: &str) -> Self {
        let folder = std::env::temp_dir().join(format!("crewcraft-t638-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder).unwrap();
        let data = folder.join("data");
        let config = ServerConfig { name: ServerName::parse("127.0.0.1").unwrap(), listen: "127.0.0.1:7443".parse().unwrap() };
        drop(server_install::create(&data, &config, FIRST).unwrap());
        let (mut installation, _) = server_install::open(&data, FIRST).unwrap();
        let rooms = &mut installation.rooms;
        let room = rooms.create_room(ANA, "Site").unwrap();
        for person in [BO, CY] {
            rooms.add_member(&room, ANA, person, Role::Member).unwrap();
        }

        let draft = Draft { title: "Budget <2027>", start_ms: at(10), duration: 30, agenda: "the roof & doors" };
        let budget = rooms.schedule_meeting(&room, ANA, &draft, at(0)).unwrap();
        rooms.give_answer(BO, &[budget], Some(Answer::Maybe), at(1)).unwrap();
        rooms.propose_time(BO, budget, Some(at(40)), at(1)).unwrap();
        let place = rooms.add_venue(ANA, &Staff, "Room <one>", 0, at(1)).unwrap();
        rooms.book_venue(ANA, Some(place), &[budget], at(1)).unwrap();
        rooms.save_meeting_notes(BO, budget, 0, "nothing yet", at(2)).unwrap();
        rooms.save_meeting_notes(ANA, budget, 1, "the roof is <first>", at(3)).unwrap();
        let (_, call) = rooms.join_meeting(ANA, budget, at(10)).unwrap();
        rooms.join_meeting(BO, budget, at(10) + 1000).unwrap();
        rooms.call_leave(&room, BO, call, at(11)).unwrap();
        rooms.call_leave(&room, ANA, call, at(11) + 1000).unwrap();

        let visit = GuestMeetingDraft {
            room: room.clone(),
            start_ms: at(20),
            duration: 30,
            title: "Visit".into(),
            agenda: String::new(),
            host_name: "Ana".into(),
            expires_ms: at(24 * 60),
            lobby: true,
            confirm_direct: false,
        };
        let made = rooms.guest_meeting_save(ANA, &GuestMeetingChange::Create(visit), at(12)).unwrap();
        let GuestReply::Created { lobby, code } = made else { panic!("{made:?}") };
        rooms.give_answer(BO, &[lobby.meeting], Some(Answer::No), at(13)).unwrap();
        let guest = rooms.guest_entrance(|| at(20)).knock(PEER, &code.0, "Vera <guest>").unwrap().proof.guest;
        let (_, call) = rooms.join_meeting(ANA, lobby.meeting, at(20)).unwrap();
        let revision = rooms.guest_lobby(ANA, lobby.meeting, at(20)).unwrap().revision;
        rooms.guest_lobby_decide(ANA, lobby.meeting, guest, revision, GuestDecision::Admit, at(20) + 1000).unwrap();
        rooms.call_leave(&room, ANA, call, at(21)).unwrap();

        let about = About { title: "Round".into(), duration: 15, agenda: "news".into() };
        rooms.schedule_series(&room, ANA, (Every::Week, &about), &[FIRST + DAY, FIRST + 8 * DAY], at(22)).unwrap();
        let call = rooms.call_start(&room, BO, true, at(30)).unwrap();
        rooms.call_leave(&room, BO, call, at(31)).unwrap();
        Self { folder, room }
    }

    /// The meetings and the calls of an export, and its one page.
    fn export(&self, name: &str, asked: &[&str]) -> (Vec<Value>, Vec<Value>, String) {
        let out = self.folder.join(name);
        let program = env!("CARGO_BIN_EXE_crewcraft-server");
        let done = Command::new(program).arg("export").arg(self.folder.join("data")).arg(&out).args(asked).stdin(Stdio::null()).output().unwrap();
        assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stderr));
        let lines = |file: &str| -> Vec<Value> {
            fs::read_to_string(out.join(file)).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect()
        };
        let (meetings, calls) = (lines("meetings.jsonl"), lines("calls.jsonl"));
        let manifest: Value = serde_json::from_str(&fs::read_to_string(out.join("manifest.json")).unwrap()).unwrap();
        for counts in [&manifest["counts"], &manifest["rooms"][0]] {
            assert_eq!((&counts["meetings"], &counts["calls"]), (&json!(meetings.len()), &json!(calls.len())));
        }
        let sums = fs::read_to_string(out.join("SHA256SUMS")).unwrap();
        assert!(sums.contains("  meetings.jsonl\n") && sums.contains("  calls.jsonl\n"), "{sums}");
        (meetings, calls, fs::read_to_string(out.join("rooms/0001.html")).unwrap())
    }
}

fn titles(meetings: &[Value]) -> Vec<&str> {
    meetings.iter().map(|meeting| meeting["title"].as_str().unwrap()).collect()
}

#[test]
fn a_room_has_all_that_is_known_of_its_meetings_and_calls() {
    let fixture = Fixture::new("room");
    let (meetings, calls, page) = fixture.export("whole", &["--room", &fixture.room]);
    assert_eq!(titles(&meetings), ["Budget <2027>", "Visit", "Round", "Round"]);
    let (budget, visit, round) = (&meetings[0], &meetings[1], &meetings[2]);
    assert_eq!(
        (&budget["called_by"], &budget["agenda"], &budget["start"], &budget["minutes"]),
        (&json!(ANA), &json!("the roof & doors"), &json!("2026-03-01T00:10:00Z"), &json!(30))
    );
    assert_eq!(budget["answers"], json!([{ "address": BO, "answer": "maybe" }]));
    assert_eq!(budget["proposed"][0]["address"], BO);
    assert_eq!((&budget["place"], &visit["place"]), (&json!("Room <one>"), &Value::Null));
    assert_eq!(budget["notes"], json!({ "text": "the roof is <first>", "saved_by": ANA, "saved": "2026-03-01T00:03:00Z" }));
    assert_eq!((&budget["repeats"], &round["repeats"]), (&Value::Null, &json!("every week")));
    assert_eq!((&budget["for_guests"], &visit["for_guests"]), (&json!(false), &json!(true)));
    let guest = json!([{ "name": "Vera <guest>", "came": "2026-03-01T00:20:01Z", "left": "2026-03-01T00:21:00Z" }]);
    assert_eq!((&budget["guests"], &visit["guests"]), (&json!([]), &guest));

    assert_eq!(calls.len(), 3);
    assert_eq!((&budget["calls"], &visit["calls"]), (&json!([calls[0]["call"]]), &json!([calls[1]["call"]])));
    let bo = json!({ "address": BO, "came": "2026-03-01T00:10:01Z", "left": "2026-03-01T00:11:00Z" });
    assert_eq!((calls[0]["people"].as_array().unwrap().len(), &calls[0]["people"][1]), (2, &bo));
    assert_eq!((&calls[2]["started_by"], &calls[2]["video"], &calls[2]["ended"]), (&json!(BO), &json!(true), &json!("2026-03-01T00:31:00Z")));

    for shown in
        ["Budget &lt;2027&gt;", "the roof is &lt;first&gt;", "Place: Room &lt;one&gt;", "the roof &amp; doors", "Vera &lt;guest&gt;", "every week"]
    {
        assert!(page.contains(shown), "{shown} is not in {page}");
    }

    // By the day something starts.
    let (meetings, calls, _) = fixture.export("later", &["--room", &fixture.room, "--from", "2026-03-02", "--to", "2026-03-02"]);
    assert_eq!((titles(&meetings), calls.len()), (vec!["Round"], 0));
}

#[test]
fn a_person_has_what_is_theirs() {
    let fixture = Fixture::new("person");
    let (meetings, calls, page) = fixture.export("bo", &["--person", BO]);
    assert_eq!(titles(&meetings), ["Budget <2027>", "Visit"], "the one he came to and the one he said no to");
    assert_eq!((&meetings[0]["calls"], &meetings[1]["calls"]), (&json!([calls[0]["call"]]), &json!([])));
    assert_eq!(meetings[0]["answers"], json!([{ "address": BO, "answer": "maybe" }]));
    assert_eq!(calls.iter().map(|call| call["people"].as_array().unwrap().len()).collect::<Vec<_>>(), [1, 1]);
    assert_eq!((&calls[0]["started_by"], &calls[1]["started_by"]), (&Value::Null, &json!(BO)));
    // The page names who is in the room now, before all else.
    let (_, page) = page.split_once("<h2>Meetings</h2>").unwrap();
    let all = format!("{meetings:?}{calls:?}{page}");
    for other in [ANA, CY, "the roof", "Vera"] {
        assert!(!all.contains(other), "{other} is in {all}");
    }

    let (meetings, _, _) = fixture.export("ana", &["--person", ANA]);
    assert_eq!((meetings.len(), &meetings[0]["agenda"], &meetings[0]["answers"]), (4, &json!("the roof & doors"), &json!([])));
    assert_eq!(meetings[0]["proposed"], json!([]), "what somebody else proposed");
    assert_eq!(meetings[0]["notes"]["saved_by"], ANA);
    // An account is not needed: whoever was in a call was here.
    let program = env!("CARGO_BIN_EXE_crewcraft-server");
    let cy = Command::new(program).arg("export").arg(fixture.folder.join("data")).arg(fixture.folder.join("cy")).args(["--person", CY]).output();
    assert!(!cy.unwrap().status.success(), "Cy did nothing here");
}
