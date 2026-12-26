//! T440: the server copies a message to another room, with its files, and says who wrote it and when. A client names
//! only the message and the room, so it can neither read what it may not nor put words in anyone's mouth.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::path::PathBuf;

use crewcraft_client_core::inbox::Inbox;
use crewcraft_client_core::notify::Settings;
use crewcraft_client_core::room_view::{CurrentWindow, RoomView};
use crewcraft_proto::activity::ActivityFilter;
use crewcraft_proto::current::{CurrentPage, CurrentRecord, decode_page};
use crewcraft_proto::forward::Origin;
use crewcraft_proto::frame::{Decoder, encode};
use crewcraft_proto::push::{Push, decode_push, encode_push};
use crewcraft_proto::request::{FEATURE_FORWARD, FEATURE_GAP_REPLAY, Request, Response, decode_request, decode_response, encode_request};
use crewcraft_server_core::connection::Connection;
use crewcraft_server_core::dispatch::E_NO_SUCH_MESSAGE;
use crewcraft_server_core::durable::{DurableError, DurableServer, StoredFile};
use crewcraft_server_core::file_store::FileStore;
use crewcraft_server_core::forward::ForwardError;
use crewcraft_server_core::room::Role;
use sha2::{Digest, Sha256};

const T0: u64 = 1_800_000_000_000;
const ANA: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CY: &str = "cy@example.org";

/// Ana and Bo are in `plans`; Bo and Cy are in `site`.
struct Fixture {
    path: PathBuf,
    server: DurableServer,
    plans: String,
    site: String,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

impl Fixture {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("crewcraft-t440-{name}-{}.journal", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let mut server = DurableServer::open(&path).unwrap();
        let plans = server.create_room(ANA, "Plans").unwrap();
        server.add_member(&plans, ANA, BO, Role::Member).unwrap();
        let site = server.create_room(BO, "Site").unwrap();
        server.add_member(&site, BO, CY, Role::Member).unwrap();
        Self { path, server, plans, site }
    }

    fn restart(&mut self) {
        self.server = DurableServer::open(&self.path).unwrap();
    }

    fn file(&mut self, id: u8, size: u64) {
        let stored =
            StoredFile { room: self.plans.clone(), uploader: ANA.into(), sha256: [id; 32], size, name: "plan.png".into(), image: Some((4, 3)) };
        self.server.record_file([id; 16], stored).unwrap();
    }

    /// `BO` forwards the message at `cursor` in `plans` to `site`.
    fn forward(&mut self, cursor: u64, now_ms: u64) -> Result<u64, ForwardError> {
        self.server.forward(&self.plans, cursor, &self.site, BO, now_ms)
    }

    /// The frames `user`'s client, which agreed to `features`, is sent for `request`; the answer itself is the first.
    fn ask(&mut self, user: &str, features: u32, request: &Request) -> Vec<Vec<u8>> {
        let bytes = encode(&encode_request(1, request).unwrap()).unwrap();
        let answer = Connection::with_features(user, features).receive_durable(&mut self.server, &bytes, T0 + 900_000).unwrap();
        let mut decoder = Decoder::new();
        decoder.push(&answer);
        std::iter::from_fn(|| decoder.next_frame().unwrap()).collect()
    }
}

fn origin(author: &str, sent_ms: u64) -> Origin {
    Origin { author: author.into(), sent_ms: Some(sent_ms) }
}

#[test]
fn the_new_shapes_have_exact_bytes() {
    let request = Request::Forward { from: "a".into(), cursor: 2, to: "b".into() };
    let bytes = [&[70, 0, 0, 0, 9, 0, 1, b'a'][..], &2u64.to_be_bytes(), &[0, 1, b'b']].concat();
    assert_eq!(encode_request(9, &request).unwrap(), bytes);
    assert_eq!(decode_request(&bytes).unwrap(), (9, request));
    for (sent_ms, tail) in [(Some(5u64), [&[1][..], &5u64.to_be_bytes()].concat()), (None, vec![0])] {
        let push = Push::Forwarded { room: "b".into(), cursor: 3, origin: Origin { author: "x".into(), sent_ms } };
        let bytes = [&[90, 0, 1, b'b'][..], &3u64.to_be_bytes(), &[0, 1, b'x'], &tail].concat();
        assert_eq!(encode_push(&push).unwrap(), bytes);
        assert_eq!(decode_push(&bytes).unwrap(), push);
        for cut in 0..bytes.len() {
            assert!(decode_push(&bytes[..cut]).is_err(), "cut at {cut}");
        }
    }
}

#[test]
fn a_copy_says_who_wrote_it_and_when_over_a_restart() {
    let mut fixture = Fixture::new("copy");
    let (plans, site) = (fixture.plans.clone(), fixture.site.clone());
    let first = fixture.server.post(&plans, ANA, "the *old* plan", T0).unwrap();
    fixture.server.edit(&plans, ANA, first, "the *new* plan", T0 + 1000).unwrap();
    let copy = fixture.forward(first, T0 + 60_000).unwrap();
    // Forwarded again, it is still Ana's message, not Bo's.
    let own = fixture.server.create_room(CY, "Cy").unwrap();
    let again = fixture.server.forward(&site, copy, &own, CY, T0 + 120_000).unwrap();
    // What becomes of the first message changes nothing.
    fixture.server.delete(&plans, ANA, first).unwrap();
    for restarted in [false, true] {
        if restarted {
            fixture.restart();
        }
        assert_eq!(fixture.server.origin_of(&site, copy), Some(origin(ANA, T0)), "restarted: {restarted}");
        assert_eq!(fixture.server.origin_of(&own, again), Some(origin(ANA, T0)), "restarted: {restarted}");
        let pushes: Vec<_> = fixture
            .ask(CY, FEATURE_FORWARD, &Request::Sync { room: site.clone(), cursor: 0 })
            .iter()
            .skip(1)
            .map(|frame| decode_push(frame).unwrap())
            .collect();
        let at = pushes.iter().position(|push| matches!(push, Push::Posted { cursor, .. } if *cursor == copy)).unwrap();
        let Push::Posted { author, html, .. } = &pushes[at] else { panic!("not a message") };
        assert_eq!(author, BO, "Bo sent it here");
        assert!(html.contains("<em>new</em>") || html.contains("<strong>new</strong>"), "{html}");
        assert_eq!(pushes[at + 1], Push::Forwarded { room: site.clone(), cursor: copy, origin: origin(ANA, T0) });
        assert!(fixture.server.search(CY, "new", 10).iter().any(|hit| hit.slug == site), "it can be found");
    }
}

#[test]
fn only_what_a_person_can_read_goes_only_where_they_can_post() {
    let mut fixture = Fixture::new("may");
    let (plans, site) = (fixture.plans.clone(), fixture.site.clone());
    let plan = fixture.server.post(&plans, ANA, "the plan", T0).unwrap();
    let gone = fixture.server.post(&plans, ANA, "a mistake", T0).unwrap();
    fixture.server.delete(&plans, ANA, gone).unwrap();
    let heads = |server: &DurableServer| [&plans, &site].map(|room| server.server().room(room).unwrap().head());
    let before = heads(&fixture.server);
    // Cy is not in `plans`: the answer does not say whether the message is there.
    for cursor in [plan, 999] {
        assert_eq!(fixture.server.forward(&plans, cursor, &site, CY, T0), Err(ForwardError::NoSuchMessage));
    }
    assert_eq!(fixture.server.forward("nowhere", plan, &site, BO, T0), Err(ForwardError::NoSuchMessage));
    assert_eq!(fixture.forward(gone, T0), Err(ForwardError::NoSuchMessage));
    // Ana is not in `site`.
    assert!(matches!(fixture.server.forward(&plans, plan, &site, ANA, T0), Err(ForwardError::Durable(DurableError::Server(_)))));
    assert_eq!(heads(&fixture.server), before, "nothing was posted");

    // A client that did not agree to forwarding is refused, and is not told of a copy's origin.
    let request = Request::Forward { from: plans.clone(), cursor: plan, to: site.clone() };
    let refused = fixture.ask(BO, 0, &request);
    assert!(matches!(decode_response(&refused[0]).unwrap(), (1, Response::Error { .. })));
    let missing = fixture.ask(CY, FEATURE_FORWARD, &request);
    assert!(matches!(decode_response(&missing[0]).unwrap(), (1, Response::Error { code: E_NO_SUCH_MESSAGE, .. })));
    let done = fixture.ask(BO, FEATURE_FORWARD, &request);
    assert!(matches!(decode_response(&done[0]).unwrap(), (1, Response::Ok { cursor }) if cursor > before[1]));
    let old = fixture.ask(CY, 0, &Request::Sync { room: site, cursor: before[1] });
    assert_eq!(old.iter().skip(1).filter(|frame| matches!(decode_push(frame), Ok(Push::Posted { .. }))).count(), 1);
    assert!(!old.iter().skip(1).any(|frame| matches!(decode_push(frame), Ok(Push::Forwarded { .. }))));
}

#[test]
fn a_copys_files_are_the_forwarders_own_and_outlive_the_first() {
    let mut fixture = Fixture::new("files");
    let (plans, site) = (fixture.plans.clone(), fixture.site.clone());
    fixture.file(7, 600);
    // A picture sent without a word.
    let picture = fixture.server.post_files(&plans, ANA, "", &[[7; 16]], T0).unwrap();
    let copy = fixture.forward(picture, T0 + 1).unwrap();
    fixture.server.delete(&plans, ANA, picture).unwrap();
    for restarted in [false, true] {
        if restarted {
            fixture.restart();
        }
        let files = fixture.server.attachments(&site, copy);
        assert_eq!(files.iter().map(|file| (file.name.as_str(), file.size, file.image)).collect::<Vec<_>>(), [("plan.png", 600, Some((4, 3)))]);
        assert_ne!(files[0].file, [7; 16], "a file is on one message");
        assert_eq!(fixture.server.file(&files[0].file).unwrap().sha256, [7; 32], "the same bytes");
        assert_eq!((fixture.server.storage_used(ANA), fixture.server.storage_used(BO)), (0, 600), "restarted: {restarted}");
    }
    // Bo has room for one more of this size, not two.
    fixture.server = DurableServer::open(&fixture.path).unwrap().with_quota(1200);
    fixture.file(8, 600);
    let second = fixture.server.post_files(&plans, ANA, "", &[[8; 16]], T0 + 2).unwrap();
    fixture.forward(second, T0 + 3).unwrap();
    assert_eq!(fixture.forward(second, T0 + 4), Err(ForwardError::OverQuota));
}

#[test]
fn a_copys_bytes_are_read_where_it_went_after_the_first_is_gone() {
    let mut fixture = Fixture::new("bytes");
    let (plans, site) = (fixture.plans.clone(), fixture.site.clone());
    let bytes = fixture.path.with_extension("files");
    let _ = std::fs::remove_dir_all(&bytes);
    let open = |path: &PathBuf| DurableServer::open(path).unwrap().with_files(FileStore::open(&bytes).unwrap()).unwrap();
    fixture.server = open(&fixture.path);
    let upload = fixture.server.begin_upload(ANA, &plans, "plan.txt", 5, Sha256::digest(b"steps").into(), T0).unwrap();
    fixture.server.upload_chunk(ANA, &upload, 0, b"steps", T0).unwrap();
    let file = fixture.server.finish_upload(ANA, &upload, T0).unwrap();
    let first = fixture.server.post_files(&plans, ANA, "the plan", &[file], T0).unwrap();
    let copy = fixture.forward(first, T0 + 1).unwrap();
    fixture.server.delete(&plans, ANA, first).unwrap();
    // Opening the server clears the bytes nothing refers to.
    fixture.server = open(&fixture.path);
    let copied = fixture.server.attachments(&site, copy)[0].file;
    assert_eq!(fixture.server.download(CY, &copied, 0, 5).unwrap(), b"steps");
    assert!(fixture.server.download(ANA, &copied, 0, 5).is_err(), "she is not in the room it went to");
    std::fs::remove_dir_all(&bytes).unwrap();
}

#[test]
fn a_copy_is_not_edited_and_mentions_nobody() {
    let mut fixture = Fixture::new("quiet");
    let (plans, site) = (fixture.plans.clone(), fixture.site.clone());
    let plan = fixture.server.post(&plans, ANA, "ask @cy about it", T0).unwrap();
    let copy = fixture.forward(plan, T0 + 1).unwrap();
    assert!(fixture.server.edit(&site, BO, copy, "Ana said yes", T0 + 2).is_err(), "nobody rewrites what Ana wrote");
    for restarted in [false, true] {
        if restarted {
            fixture.restart();
        }
        assert!(fixture.server.activity(CY, ActivityFilter::All).items.is_empty(), "restarted: {restarted}");
    }
    // It can be taken back, and then nothing of it is left.
    fixture.server.delete(&site, BO, copy).unwrap();
    assert_eq!(fixture.server.origin_of(&site, copy), None);
}

#[test]
fn the_client_keeps_where_a_message_comes_from() {
    let mut fixture = Fixture::new("client");
    let (plans, site) = (fixture.plans.clone(), fixture.site.clone());
    let plan = fixture.server.post(&plans, ANA, "the plan", T0).unwrap();
    let copy = fixture.forward(plan, T0 + 1).unwrap();
    // The page of a room as it is now carries it too, for a client that agreed.
    let origins = |fixture: &mut Fixture, features: u32| -> Vec<(u64, Origin)> {
        let frames = fixture.ask(CY, features | FEATURE_GAP_REPLAY, &Request::Current { room: site.clone() });
        let records = frames.iter().skip(1).flat_map(|frame| decode_page(frame).unwrap().1.records);
        records.filter_map(|record| if let CurrentRecord::Origin { cursor, origin } = record { Some((cursor, origin)) } else { None }).collect()
    };
    assert_eq!(origins(&mut fixture, FEATURE_FORWARD), [(copy, origin(ANA, T0))]);
    assert_eq!(origins(&mut fixture, 0), []);

    let mut inbox = Inbox::new(CY, Settings::new(CY));
    inbox.follow(&site, false);
    let mut hear = |fixture: &mut Fixture, cursor: u64| {
        for frame in fixture.ask(CY, FEATURE_FORWARD, &Request::Sync { room: site.clone(), cursor }).iter().skip(1) {
            inbox.on_push(decode_push(frame).unwrap(), T0, 0);
        }
        inbox.view(&site).unwrap().origins().clone()
    };
    assert_eq!(hear(&mut fixture, 0).get(&copy), Some(&origin(ANA, T0)));
    fixture.server.delete(&site, BO, copy).unwrap();
    assert!(hear(&mut fixture, copy).is_empty());
}

#[test]
fn a_window_of_messages_brings_where_they_come_from() {
    let message = |cursor| CurrentRecord::Message { cursor, author: BO.into(), html: "<p>x</p>".into(), edited: false, parent: None, sent_ms: None };
    let from = |cursor| CurrentRecord::Origin { cursor, origin: origin(ANA, T0) };
    let window = |older, records| {
        let page = CurrentPage { room: "site".into(), head: 9, index: 0, last: true, older, archived: false, records };
        let mut window = CurrentWindow::new("site", 9);
        window.page(page, 200).map(|_| window)
    };
    let mut view = RoomView::new();
    view.install_current(window(true, vec![message(4), from(4), message(6)]).unwrap()).unwrap();
    assert_eq!(view.origins().keys().copied().collect::<Vec<_>>(), [4]);
    // So does a window of older messages.
    let range = view.unloaded()[0];
    view.install_window(window(false, vec![message(2), message(3), from(3)]).unwrap(), range, false).unwrap();
    assert_eq!(view.origins().keys().copied().collect::<Vec<_>>(), [3, 4]);
    assert!(window(false, vec![message(4), from(5)]).is_err(), "it belongs to the message before it");
}
