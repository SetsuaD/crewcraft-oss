//! T565: what a participant may not send reaches nobody, whatever their app does. str0m clients join over an in-memory
//! network, as in T363c, and one of them sends its microphone, camera and screen all the time.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crewcraft_media::{Config, Datagram, Limits, MediaServer};
use crewcraft_media_auth::Issuer;
use str0m::change::{SdpAnswer, SdpPendingOffer};
use str0m::format::Codec;
use str0m::media::{Direction, MediaKind, Mid};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, Input, Output, Rtc};

const MEDIA: &str = "media.example.org";
const T0: u64 = 1_800_000_000_000;
const CALL: u64 = 7;
const TICK: Duration = Duration::from_millis(5);
/// Camera slots each client offers to receive; the screen-share slot comes after them.
const CAMERA_SLOTS: usize = 2;

fn server_address() -> SocketAddr {
    (Ipv4Addr::new(203, 0, 113, 10), 3478).into()
}

struct Client {
    address: SocketAddr,
    rtc: Rtc,
    microphone: Mid,
    camera: Mid,
    screen: Mid,
    pending: Option<SdpPendingOffer>,
    events: Vec<Event>,
}

impl Client {
    fn new(n: u8, now: Instant) -> (Client, String) {
        let address: SocketAddr = (Ipv4Addr::new(198, 51, 100, n), 5000).into();
        let mut rtc = Rtc::builder().set_crypto_provider(Arc::new(crewcraft_media_crypto::provider())).build(now);
        rtc.add_local_candidate(Candidate::host(address, "udp").unwrap());
        let mut change = rtc.sdp_api();
        let microphone = change.add_media(MediaKind::Audio, Direction::SendOnly, None, None, None);
        for _ in 0..CAMERA_SLOTS {
            change.add_media(MediaKind::Audio, Direction::RecvOnly, None, None, None);
        }
        let camera = change.add_media(MediaKind::Video, Direction::SendOnly, None, None, None);
        let screen = change.add_media(MediaKind::Video, Direction::SendOnly, None, None, None);
        (0..=CAMERA_SLOTS).for_each(|_| {
            change.add_media(MediaKind::Video, Direction::RecvOnly, None, None, None);
        });
        let (offer, pending) = change.apply().unwrap();
        let client = Client { address, rtc, microphone, camera, screen, pending: Some(pending), events: Vec::new() };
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

    fn section(&self, what: &str) -> Mid {
        match what {
            "microphone" => self.microphone,
            "camera" => self.camera,
            _ => self.screen,
        }
    }

    /// Send one frame of `what`, 30 a second.
    fn send(&mut self, what: &str, n: u32, frame: &[u8], now: Instant) {
        let codec = if what == "microphone" { Codec::Opus } else { Codec::Vp8 };
        let pt = self.rtc.codec_config().find(|params| params.spec().codec == codec).unwrap().pt();
        let time = Duration::from_micros(33_333 * u64::from(n)).into();
        self.rtc.writer(self.section(what)).unwrap().write(pt, now, time, frame.to_vec()).unwrap();
    }

    fn received(&self) -> Vec<Vec<u8>> {
        self.events.iter().filter_map(|event| if let Event::MediaData(data) = event { Some(data.data.to_vec()) } else { None }).collect()
    }
}

struct Net {
    server: MediaServer,
    issuer: Issuer,
    clients: Vec<Client>,
    now: Instant,
    /// The number of the last frame sent.
    sent: u32,
}

impl Net {
    fn new() -> Net {
        let issuer = Issuer::from_pkcs8(&Issuer::generate().unwrap()).unwrap();
        let server = MediaServer::new(Config { server_name: MEDIA.to_owned(), trusted_key: issuer.public_key(), address: server_address() });
        Net { server, issuer, clients: Vec::new(), now: Instant::now(), sent: 0 }
    }

    fn join(&mut self, n: u8, person: &str) -> usize {
        let (mut client, offer) = Client::new(n, self.now);
        let credential = self.issuer.issue(CALL, "general", person, u64::from(n), MEDIA, T0).unwrap();
        let joined = self.server.join(CALL, &credential, &offer, self.now, T0 + 1_000).unwrap();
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

    /// What of Bo's three sections reaches Ana now.
    fn reaches(&mut self, from: usize, to: usize) -> Vec<&'static str> {
        const ALL: [&str; 3] = ["microphone", "camera", "screen"];
        self.clients[to].events.clear();
        for _ in 0..20 {
            self.sent += 1;
            for what in ALL {
                let (n, now) = (self.sent, self.now);
                self.clients[from].send(what, n, format!("P{from} {what} ciphertext {n:05}").as_bytes(), now);
            }
            self.settle(6);
        }
        self.settle(40);
        let got = self.clients[to].received();
        ALL.into_iter().filter(|what| got.iter().filter(|frame| String::from_utf8_lossy(frame).contains(what)).count() >= 10).collect()
    }
}

fn limits(microphone: bool, camera: bool, screen: bool, people: &[&str]) -> Limits {
    Limits { microphone, camera, screen, people: people.iter().map(|person| (*person).to_owned()).collect() }
}

#[test]
fn only_what_somebody_may_send_reaches_the_others() {
    let mut net = Net::new();
    // Told before anybody is there.
    net.server.limit(CALL, limits(true, false, false, &["ana@example.org"]));
    let ana = net.join(1, "ana@example.org");
    let bo = net.join(2, "bo@example.org");
    net.connect();
    assert_eq!(net.reaches(bo, ana), ["camera", "screen"]);
    assert_eq!(net.reaches(ana, bo), ["microphone", "camera", "screen"], "she may speak");

    // While he sends.
    net.server.limit(CALL, limits(false, true, true, &["ana@example.org"]));
    net.reaches(bo, ana);
    assert_eq!(net.reaches(bo, ana), ["microphone"]);
    net.server.limit(CALL, limits(true, true, true, &["bo@example.org"]));
    net.reaches(bo, ana);
    assert_eq!(net.reaches(bo, ana), ["microphone", "camera", "screen"], "he presents");
    net.server.limit(CALL, limits(false, false, true, &[]));
    net.reaches(bo, ana);
    assert_eq!(net.reaches(bo, ana), ["microphone", "camera"]);
    net.server.limit(CALL + 1, limits(true, true, true, &[]));
    net.server.limit(CALL, Limits::default());
    net.reaches(bo, ana);
    assert_eq!(net.reaches(bo, ana), ["microphone", "camera", "screen"], "another call's limits are not this one's");
}

/// Task T652.
#[test]
fn a_small_group_hears_and_sees_only_itself() {
    const ALL: [&str; 3] = ["microphone", "camera", "screen"];
    let places = |places: &[(&str, u8)]| places.iter().map(|(person, group)| ((*person).to_owned(), *group)).collect();
    let mut net = Net::new();
    net.server.set_groups(CALL, places(&[("ana@example.org", 1), ("bo@example.org", 2)]));
    let [ana, bo, cy] = [(1, "ana@example.org"), (2, "bo@example.org"), (3, "cy@example.org")].map(|(n, who)| net.join(n, who));
    net.connect();
    for (from, to) in [(ana, bo), (bo, ana), (ana, cy), (cy, bo)] {
        assert!(net.reaches(from, to).is_empty(), "{from} {to}");
    }

    // While they send. What only presenters may send where everybody is, goes on in a group.
    net.server.limit(CALL, limits(true, false, false, &[]));
    net.server.set_groups(CALL, places(&[("ana@example.org", 1), ("bo@example.org", 1)]));
    net.reaches(bo, ana);
    assert_eq!((net.reaches(bo, ana), net.reaches(ana, bo)), (ALL.to_vec(), ALL.to_vec()));
    assert!(net.reaches(bo, cy).is_empty());
    net.server.set_groups(CALL, places(&[("bo@example.org", 1)]));
    assert!(net.reaches(bo, ana).is_empty(), "he is alone in it now");
    net.reaches(cy, ana);
    assert_eq!(net.reaches(cy, ana), ["camera", "screen"], "the two outside the groups");

    net.server.limit(CALL, Limits::default());
    net.server.set_groups(CALL, places(&[]));
    net.reaches(bo, ana);
    // All that three people send is more than these connections carry, in a call that was never split too.
    for (from, to) in [(bo, ana), (ana, cy), (cy, bo)] {
        assert!(net.reaches(from, to).starts_with(&["microphone", "camera"]), "together again: {from} {to}");
    }
}
