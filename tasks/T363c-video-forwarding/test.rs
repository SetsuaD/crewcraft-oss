//! T363c: video and screen sharing through the media server (docs/plans/EXTERNAL-MEETINGS.md section 2.2). str0m
//! clients on CrewCraft's own crypto provider join over an in-memory network, as in T363a. Each offers two VP8
//! sections it sends (camera, then screen share) and video sections it only receives (camera slots, then the
//! screen-share slot last). Frames stand for SFrame ciphertext: the server must forward them unread.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crewcraft_media::{Config, Datagram, MediaServer};
use crewcraft_media_auth::Issuer;
use str0m::change::{SdpAnswer, SdpPendingOffer};
use str0m::format::Codec;
use str0m::media::{Direction, KeyframeRequestKind, MediaKind, Mid};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, Input, Output, Rtc};

const MEDIA: &str = "media.example.org";
const T0: u64 = 1_800_000_000_000;
const CALL_A: u64 = 7;
const CALL_B: u64 = 8;
const TICK: Duration = Duration::from_millis(5);
/// Camera slots each client offers to receive; the screen-share slot comes after them.
const CAMERA_SLOTS: usize = 2;

fn server_address() -> SocketAddr {
    (Ipv4Addr::new(203, 0, 113, 10), 3478).into()
}

struct Client {
    address: SocketAddr,
    rtc: Rtc,
    camera: Mid,
    screen: Mid,
    camera_slots: Vec<Mid>,
    screen_slot: Mid,
    pending: Option<SdpPendingOffer>,
    events: Vec<Event>,
}

impl Client {
    fn new(n: u8, now: Instant) -> (Client, String) {
        let address: SocketAddr = (Ipv4Addr::new(198, 51, 100, n), 5000).into();
        let mut rtc = Rtc::builder().set_crypto_provider(Arc::new(crewcraft_media_crypto::provider())).build(now);
        rtc.add_local_candidate(Candidate::host(address, "udp").unwrap());
        let mut change = rtc.sdp_api();
        let camera = change.add_media(MediaKind::Video, Direction::SendOnly, None, None, None);
        let screen = change.add_media(MediaKind::Video, Direction::SendOnly, None, None, None);
        let camera_slots = (0..CAMERA_SLOTS).map(|_| change.add_media(MediaKind::Video, Direction::RecvOnly, None, None, None)).collect();
        let screen_slot = change.add_media(MediaKind::Video, Direction::RecvOnly, None, None, None);
        let (offer, pending) = change.apply().unwrap();
        let client = Client { address, rtc, camera, screen, camera_slots, screen_slot, pending: Some(pending), events: Vec::new() };
        (client, offer.to_sdp_string())
    }

    fn accept(&mut self, answer: &str) {
        let pending = self.pending.take().unwrap();
        self.rtc.sdp_api().accept_answer(pending, SdpAnswer::from_sdp_string(answer).unwrap()).unwrap();
    }

    fn drain(&mut self, wire: &mut Vec<(SocketAddr, SocketAddr, Vec<u8>)>) {
        loop {
            match self.rtc.poll_output().unwrap() {
                Output::Timeout(_) => return,
                Output::Transmit(sent) => wire.push((sent.source, sent.destination, sent.contents.to_vec())),
                Output::Event(event) => self.events.push(event),
            }
        }
    }

    /// Send one video frame on `mid`, 30 frames a second.
    fn send(&mut self, mid: Mid, n: u32, frame: &[u8], now: Instant) {
        let pt = self.rtc.codec_config().find(|params| params.spec().codec == Codec::Vp8).unwrap().pt();
        let time = Duration::from_micros(33_333 * u64::from(n)).into();
        self.rtc.writer(mid).unwrap().write(pt, now, time, frame.to_vec()).unwrap();
    }

    /// Every video frame received, with the section it arrived on.
    fn received(&self) -> Vec<(Mid, Vec<u8>)> {
        self.events.iter().filter_map(|event| if let Event::MediaData(data) = event { Some((data.mid, data.data.to_vec())) } else { None }).collect()
    }

    /// Keyframe requests that arrived for the section `mid` this client sends.
    fn keyframe_requests(&self, mid: Mid) -> usize {
        self.events.iter().filter(|event| matches!(event, Event::KeyframeRequest(request) if request.mid == mid)).count()
    }
}

struct Net {
    server: MediaServer,
    issuer: Issuer,
    clients: Vec<Client>,
    now: Instant,
}

impl Net {
    fn new() -> Net {
        let issuer = Issuer::from_pkcs8(&Issuer::generate().unwrap()).unwrap();
        let server = MediaServer::new(Config { server_name: MEDIA.to_owned(), trusted_key: issuer.public_key(), address: server_address() });
        Net { server, issuer, clients: Vec::new(), now: Instant::now() }
    }

    fn join(&mut self, n: u8, call: u64, person: &str) -> usize {
        let (mut client, offer) = Client::new(n, self.now);
        let credential = self.issuer.issue(call, "general", person, u64::from(n), MEDIA, T0).unwrap();
        let joined = self.server.join(call, &credential, &offer, self.now, T0 + 1_000).unwrap();
        client.accept(&joined.answer);
        self.clients.push(client);
        self.clients.len() - 1
    }

    fn step(&mut self) {
        let mut from_server: Vec<Datagram> = Vec::new();
        self.server.poll(self.now, &mut from_server);
        let mut from_clients = Vec::new();
        for client in &mut self.clients {
            client.drain(&mut from_clients);
        }
        for (source, destination, bytes) in from_clients {
            if destination == server_address() {
                self.server.receive(self.now, source, &bytes);
            }
        }
        for datagram in from_server {
            if let Some(client) = self.clients.iter_mut().find(|client| client.address == datagram.to) {
                let contents = datagram.bytes.as_slice().try_into().unwrap();
                let receive = Receive { proto: Protocol::Udp, source: server_address(), destination: client.address, contents };
                client.rtc.handle_input(Input::Receive(self.now, receive)).unwrap();
            }
        }
        self.now += TICK;
        for client in &mut self.clients {
            client.rtc.handle_input(Input::Timeout(self.now)).unwrap();
        }
    }

    fn settle(&mut self, steps: usize) {
        for _ in 0..steps {
            self.step();
        }
    }

    fn connect(&mut self) {
        for _ in 0..2000 {
            if self.clients.iter().all(|client| client.rtc.is_connected()) {
                break;
            }
            self.step();
        }
        assert!(self.clients.iter().all(|client| client.rtc.is_connected()), "a client did not connect");
        self.settle(20);
    }

    /// `client` sends `count` frames on its camera or screen section; returns what it sent.
    fn show(&mut self, client: usize, screen: bool, first: u32, count: u32) -> Vec<Vec<u8>> {
        let mut sent = Vec::new();
        for n in first..first + count {
            let kind = if screen { "screen" } else { "camera" };
            // The bytes stand for ciphertext. The first byte's low bit is clear, so nothing that peeks at a VP8 header
            // could take a frame for a non-keyframe and hold it back; the server must not peek at all.
            let frame = format!("P{client} {kind} ciphertext {n:04}").into_bytes();
            let now = self.now;
            let mid = if screen { self.clients[client].screen } else { self.clients[client].camera };
            self.clients[client].send(mid, n, &frame, now);
            sent.push(frame);
            self.settle(6);
        }
        self.settle(40);
        sent
    }
}

#[test]
fn camera_and_screen_reach_their_own_call_only() {
    let mut net = Net::new();
    let a1 = net.join(1, CALL_A, "ana@example.org");
    let a2 = net.join(2, CALL_A, "ben@example.org");
    let b1 = net.join(3, CALL_B, "cleo@example.org");
    net.connect();

    let camera = net.show(a1, false, 0, 30);
    let screen = net.show(a1, true, 0, 30);

    let at_a2 = net.clients[a2].received();
    let on_camera: Vec<&Vec<u8>> = at_a2.iter().filter(|(mid, _)| net.clients[a2].camera_slots.contains(mid)).map(|(_, frame)| frame).collect();
    let on_screen: Vec<&Vec<u8>> = at_a2.iter().filter(|(mid, _)| *mid == net.clients[a2].screen_slot).map(|(_, frame)| frame).collect();
    assert!(on_camera.len() >= 27, "only {} of 30 camera frames reached a camera slot", on_camera.len());
    assert!(on_screen.len() >= 27, "only {} of 30 screen frames reached the screen slot", on_screen.len());
    assert!(on_camera.iter().all(|frame| camera.contains(frame)), "a camera slot carried something else");
    assert!(on_screen.iter().all(|frame| screen.contains(frame)), "the screen slot carried something else");

    assert!(net.clients[b1].received().is_empty(), "video crossed into another call");
    assert!(net.clients[a1].received().is_empty(), "a sender received its own video");
}

#[test]
fn a_keyframe_request_reaches_the_sender() {
    let mut net = Net::new();
    let a1 = net.join(1, CALL_A, "ana@example.org");
    let a2 = net.join(2, CALL_A, "ben@example.org");
    net.connect();
    net.show(a1, false, 0, 10);

    // The slot at A2 that carries A1's camera.
    let slot = net.clients[a2]
        .received()
        .iter()
        .map(|(mid, _)| *mid)
        .find(|mid| net.clients[a2].camera_slots.contains(mid))
        .expect("A1's camera reached no slot at A2");
    let camera = net.clients[a1].camera;
    let before = net.clients[a1].keyframe_requests(camera);

    net.clients[a2].rtc.writer(slot).unwrap().request_keyframe(None, KeyframeRequestKind::Pli).unwrap();
    net.settle(60);
    assert!(net.clients[a1].keyframe_requests(camera) > before, "A2's keyframe request never reached A1's camera");
}

#[test]
fn a_newcomer_gets_a_keyframe() {
    let mut net = Net::new();
    let a1 = net.join(1, CALL_A, "ana@example.org");
    net.join(2, CALL_A, "ben@example.org");
    net.connect();
    net.show(a1, false, 0, 10);
    let camera = net.clients[a1].camera;
    let before = net.clients[a1].keyframe_requests(camera);

    let a3 = net.join(3, CALL_A, "dan@example.org");
    net.connect();
    assert!(net.clients[a1].keyframe_requests(camera) > before, "nobody asked A1 for a keyframe when A3 joined");

    let after = net.show(a1, false, 10, 20);
    let at_a3 = net.clients[a3].received();
    assert!(at_a3.len() >= 18, "only {} of A1's 20 frames reached the newcomer", at_a3.len());
    assert!(at_a3.iter().all(|(_, frame)| after.contains(frame)));
}

#[test]
fn a_second_screen_share_waits_for_the_first() {
    let mut net = Net::new();
    let a1 = net.join(1, CALL_A, "ana@example.org");
    let a2 = net.join(2, CALL_A, "ben@example.org");
    let a3 = net.join(3, CALL_A, "dan@example.org");
    net.connect();
    let first = net.show(a1, true, 0, 5);
    net.show(a2, true, 0, 5);
    let at_a3 = net.clients[a3].received();
    assert!(!at_a3.is_empty() && at_a3.iter().all(|(mid, frame)| *mid == net.clients[a3].screen_slot && first.contains(frame)), "{at_a3:?}");

    let screen = net.clients[a2].screen;
    let before = net.clients[a2].keyframe_requests(screen);
    net.server.drop_person(CALL_A, "ana@example.org");
    net.clients.remove(a1);
    let (a2, a3) = (a2 - 1, a3 - 1);
    net.settle(60);
    assert!(net.clients[a2].keyframe_requests(screen) > before, "nobody asked for a keyframe of the share that is now shown");
    let second = net.show(a2, true, 5, 5);
    let at_a3 = net.clients[a3].received();
    assert!(second.iter().any(|frame| at_a3.contains(&(net.clients[a3].screen_slot, frame.clone()))), "the second share is never shown");
}

#[test]
fn nobody_can_make_a_camera_send_only_keyframes() {
    let mut net = Net::new();
    let a1 = net.join(1, CALL_A, "ana@example.org");
    let a2 = net.join(2, CALL_A, "ben@example.org");
    net.connect();
    net.show(a1, false, 0, 10);
    let (slot, camera) = (net.clients[a2].received()[0].0, net.clients[a1].camera);
    let before = net.clients[a1].keyframe_requests(camera);
    // Two seconds, a request every 20 ms.
    for _ in 0..100 {
        net.clients[a2].rtc.writer(slot).unwrap().request_keyframe(None, KeyframeRequestKind::Pli).unwrap();
        net.settle(4);
    }
    let asked = net.clients[a1].keyframe_requests(camera) - before;
    assert!((1..10).contains(&asked), "asked {asked} times");
}
