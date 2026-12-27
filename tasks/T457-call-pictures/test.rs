//! T457: cameras and screen shares in a call. People show numbered pictures through the real media server over an
//! in-memory network. Whatever is handed to a decoder can be decoded: a keyframe, or the frame right after the one
//! before, also over a bad network and for somebody who came later. Nobody sees a picture without its key, a picture
//! that ends is gone for everybody, and the one place for a screen share goes to whoever shares.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crewcraft_audio::FRAME_SAMPLES;
use crewcraft_call_media::{CallMedia, Picture, SUITE, Seen, State};
use crewcraft_media::{Config, Datagram, MediaServer};
use crewcraft_media_auth::Issuer;
use crewcraft_sframe::{Key, Sender};
use str0m::change::SdpOffer;
use str0m::format::Codec;
use str0m::media::{MediaKind, Mid};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, Input, Output, Rtc};

const MEDIA: &str = "media.example.org";
const T0: u64 = 1_800_000_000_000;
const CALL: u64 = 7;
const TICK: Duration = Duration::from_millis(5);
/// Steps between two frames of a picture: 20 a second.
const FRAME_STEPS: u64 = 10;

/// Whose picture, and which.
type Shown = (String, Picture);

struct Person {
    name: &'static str,
    address: SocketAddr,
    media: CallMedia,
    shows: BTreeMap<Picture, u32>,
    talks: bool,
    /// The number of the last frame seen of each picture there is.
    sees: BTreeMap<Shown, u32>,
    /// Frames and keyframes seen, ever.
    frames: usize,
    keyframes: usize,
    sent_keyframes: usize,
}

struct Net {
    server: MediaServer,
    issuer: Issuer,
    people: Vec<Person>,
    now: Instant,
    step: u64,
    bad: bool,
    datagrams: u64,
    late: Vec<Datagram>,
}

/// Frame `number` of somebody's picture, larger than a datagram; VP8 marks a keyframe by its first bit.
fn frame(name: &str, picture: Picture, number: u32, key: bool) -> Vec<u8> {
    let mut frame = vec![u8::from(!key), picture as u8];
    frame.extend(number.to_be_bytes());
    frame.extend(name.as_bytes());
    // A whole screen of small writing is some 300 packets.
    let size = match (key, picture) {
        (true, Picture::Screen) => 300_000,
        (true, Picture::Camera) => 9_000,
        (false, _) => 2_500,
    };
    frame.resize(size, 0xa5);
    frame
}

fn key(name: &str, kid: u64) -> Vec<u8> {
    format!("{name} {kid:032}").into_bytes()
}

/// A large frame is not sent all at once: it would not fit in the buffers on its way (T460).
fn spread(out: impl Iterator<Item = (SocketAddr, usize)>) {
    let mut sent = BTreeMap::new();
    out.for_each(|(to, bytes)| *sent.entry(to).or_insert(0) += bytes);
    assert!(sent.values().all(|bytes| *bytes < 60_000), "{sent:?} bytes at once");
}

fn server_address() -> SocketAddr {
    (Ipv4Addr::new(203, 0, 113, 10), 3478).into()
}

impl Person {
    /// Take in what there is to see, and check that a decoder could.
    fn look(&mut self, now: Instant) {
        for seen in self.media.watch(now) {
            match seen {
                Seen::NoRoom { .. } => panic!("there is room for every picture"),
                Seen::Gone { person, picture } => assert!(self.sees.remove(&(person, picture)).is_some(), "a picture that was not there is gone"),
                Seen::Frame { person, picture, data } => {
                    let key = data[0] == 0;
                    let number = u32::from_be_bytes(data[2..6].try_into().unwrap());
                    assert_eq!(data, frame(&person, picture, number, key), "a frame changed on its way, or is not who they say it is");
                    let before = self.sees.insert((person, picture), number);
                    assert!(key || before == Some(number - 1), "frame {number} after {before:?} cannot be decoded");
                    self.frames += 1;
                    self.keyframes += usize::from(key);
                }
            }
        }
    }

    fn sees(&self, person: &str, picture: Picture) -> bool {
        self.sees.contains_key(&(person.to_owned(), picture))
    }
}

impl Net {
    fn new() -> Net {
        let issuer = Issuer::from_pkcs8(&Issuer::generate().unwrap()).unwrap();
        let server = MediaServer::new(Config { server_name: MEDIA.to_owned(), trusted_key: issuer.public_key(), address: server_address() });
        Net { server, issuer, people: Vec::new(), now: Instant::now(), step: 0, bad: false, datagrams: 0, late: Vec::new() }
    }

    /// `name` joins the call and has everybody's keys, as everybody has theirs.
    fn join(&mut self, name: &'static str) -> usize {
        let mut media = CallMedia::new().unwrap();
        media.set_sender_key(1, &key(name, 1)).unwrap();
        for person in &mut self.people {
            person.media.set_key(name, 1, &key(name, 1)).unwrap();
            media.set_key(person.name, 1, &key(person.name, 1)).unwrap();
        }
        let who = self.people.len();
        let address = (Ipv4Addr::new(198, 51, 100, who as u8 + 1), 5000).into();
        let shows = BTreeMap::new();
        self.people.push(Person { name, address, media, shows, talks: false, sees: BTreeMap::new(), frames: 0, keyframes: 0, sent_keyframes: 0 });
        self.connect(who);
        who
    }

    fn connect(&mut self, who: usize) {
        let person = &mut self.people[who];
        let credential = self.issuer.issue(CALL, "general", person.name, 1, MEDIA, T0).unwrap();
        let offer = person.media.offer(person.address, self.now).unwrap();
        let joined = self.server.join(CALL, &credential, &offer, self.now, T0).unwrap();
        person.media.accept(&joined.answer).unwrap();
        for _ in 0..400 {
            if self.people[who].media.state() == State::Connected {
                return;
            }
            self.step();
        }
        panic!("not connected");
    }

    fn deliver(&mut self, datagram: &Datagram) {
        if let Some(person) = self.people.iter_mut().find(|person| person.address == datagram.to) {
            person.media.receive(self.now, server_address(), &datagram.bytes);
        }
    }

    fn step(&mut self) {
        let mut out = Vec::new();
        self.server.poll(self.now, &mut out);
        spread(out.iter().map(|datagram| (datagram.to, datagram.bytes.len())));
        out.splice(..0, std::mem::take(&mut self.late));
        for datagram in out {
            self.datagrams += 1;
            match self.datagrams {
                n if self.bad && n.is_multiple_of(20) => {}
                n if self.bad && n.is_multiple_of(7) => self.late.push(datagram),
                _ => self.deliver(&datagram),
            }
        }
        let voice: Vec<f32> = (0..FRAME_SAMPLES).map(|n| if n / 60 % 2 == 0 { 0.2 } else { -0.2 }).collect();
        for person in &mut self.people {
            if self.step.is_multiple_of(4) {
                person.media.talk(self.now, person.talks.then_some(voice.as_slice())).unwrap();
                person.media.hear();
            }
            if self.step.is_multiple_of(FRAME_STEPS) {
                for (picture, number) in &mut person.shows {
                    let key = person.media.wants_keyframe(*picture);
                    person.media.show(self.now, *picture, &frame(person.name, *picture, *number, key)).unwrap();
                    *number += 1;
                    person.sent_keyframes += usize::from(key);
                }
            }
            let mut out = Vec::new();
            person.media.poll(self.now, &mut out);
            spread(out.iter().map(|datagram| (datagram.to, datagram.bytes.len())));
            for datagram in out {
                self.datagrams += 1;
                if !(self.bad && self.datagrams.is_multiple_of(20)) {
                    self.server.receive(self.now, person.address, &datagram.bytes);
                }
            }
            person.look(self.now);
        }
        self.now += TICK;
        self.step += 1;
    }

    fn run(&mut self, millis: u64) {
        for _ in 0..millis / TICK.as_millis() as u64 {
            self.step();
        }
    }

    fn show(&mut self, who: usize, picture: Picture) {
        self.people[who].shows.entry(picture).or_insert(0);
    }

    fn hide(&mut self, who: usize, picture: Picture) {
        self.people[who].shows.remove(&picture);
        self.people[who].media.hide(self.now, picture).unwrap();
    }
}

const ANA: &str = "ana@example.org";
const BEN: &str = "ben@example.org";
const CLEO: &str = "cleo@example.org";

#[test]
fn everybody_sees_the_others_and_whose_picture_it_is() {
    let mut net = Net::new();
    let (ana, ben) = (net.join(ANA), net.join(BEN));
    net.people[ana].talks = true;
    net.show(ana, Picture::Camera);
    net.show(ana, Picture::Screen);
    net.show(ben, Picture::Camera);
    net.run(2_000);
    assert!(net.people[ben].sees(ANA, Picture::Camera) && net.people[ben].sees(ANA, Picture::Screen) && net.people[ana].sees(BEN, Picture::Camera));
    assert!(!net.people[ana].sees(ANA, Picture::Camera), "Ana sees herself");
    assert!(net.people[ben].frames >= 70, "only {} of 80 frames came", net.people[ben].frames);
    // Pictures and voice are counted apart: neither looks like a gap in the other.
    assert_eq!(net.people[ben].media.speaking(), [ANA]);
    assert!(net.people[ana].sent_keyframes <= 6, "{} keyframes in two seconds", net.people[ana].sent_keyframes);

    // Cleo comes later: she sees both at once, not at the next chance.
    let cleo = net.join(CLEO);
    net.run(600);
    assert!(
        net.people[cleo].sees(ANA, Picture::Camera) && net.people[cleo].sees(ANA, Picture::Screen) && net.people[cleo].sees(BEN, Picture::Camera)
    );
}

#[test]
fn a_picture_that_ends_is_gone_and_can_come_back() {
    let mut net = Net::new();
    let (ana, ben) = (net.join(ANA), net.join(BEN));
    net.show(ana, Picture::Camera);
    net.run(500);
    net.hide(ana, Picture::Camera);
    net.run(200);
    assert!(!net.people[ben].sees(ANA, Picture::Camera));
    net.show(ana, Picture::Camera);
    net.run(500);
    assert!(net.people[ben].sees(ANA, Picture::Camera));

    // Her app is gone without a word; and somebody who is taken out of the call is gone at once.
    net.people[ana].shows.clear();
    net.run(3_000);
    assert!(net.people[ben].sees(ANA, Picture::Camera), "a pause is not the end");
    net.run(3_000);
    assert!(!net.people[ben].sees(ANA, Picture::Camera));
    net.show(ana, Picture::Camera);
    net.run(500);
    net.people[ben].media.forget(ANA);
    net.run(100);
    assert!(!net.people[ben].sees(ANA, Picture::Camera));
}

#[test]
fn a_picture_needs_its_key() {
    let mut net = Net::new();
    let (ana, ben) = (net.join(ANA), net.join(BEN));
    net.people[ben].media.forget(ANA);
    net.show(ana, Picture::Camera);
    net.run(800);
    assert_eq!(net.people[ben].frames, 0);
    net.people[ben].media.set_key(ANA, 1, &key(ANA, 1)).unwrap();
    net.run(1_200);
    assert!(net.people[ben].sees(ANA, Picture::Camera));

    // Ana changes her key: what she sends under the new one begins with a keyframe, and goes on where Ben has it.
    net.people[ben].media.set_key(ANA, 2, &key(ANA, 2)).unwrap();
    net.people[ana].media.set_sender_key(2, &key(ANA, 2)).unwrap();
    let before = net.people[ben].frames;
    net.run(500);
    assert!(net.people[ben].frames >= before + 8);
}

#[test]
fn a_bad_network_is_got_over() {
    let mut net = Net::new();
    let (ana, ben) = (net.join(ANA), net.join(BEN));
    net.show(ana, Picture::Camera);
    net.bad = true;
    net.run(10_000);
    let person = &net.people[ben];
    assert!(person.frames >= 100, "only {} of 200 frames could be used", person.frames);
    net.bad = false;
    net.run(1_000);
    let (before, keyframes) = (net.people[ben].frames, net.people[ben].keyframes);
    net.run(1_000);
    assert!(net.people[ben].frames >= before + 18, "it does not recover");
    assert_eq!(net.people[ben].keyframes, keyframes, "keyframes are still asked for");

    // A frame the decoder cannot use: a keyframe comes, and nothing before it.
    net.people[ben].media.broken(ANA, Picture::Camera);
    net.people[ben].sees.insert((ANA.into(), Picture::Camera), u32::MAX);
    net.run(500);
    assert_eq!(net.people[ben].keyframes, keyframes + 1);

    // The session is lost, and there is another.
    net.server.drop_person(CALL, ANA);
    net.run(200);
    net.connect(ana);
    let before = net.people[ben].frames;
    net.run(1_000);
    assert!(net.people[ben].frames >= before + 15);
}

#[test]
fn the_place_for_a_screen_goes_to_whoever_shares() {
    let mut net = Net::new();
    let (ana, ben, cleo) = (net.join(ANA), net.join(BEN), net.join(CLEO));
    // Ana came first and shares nothing.
    net.show(cleo, Picture::Screen);
    net.run(500);
    assert!(net.people[ana].sees(CLEO, Picture::Screen) && net.people[ben].sees(CLEO, Picture::Screen));
    // One at a time: Ben's waits until hers is over.
    net.show(ben, Picture::Screen);
    net.run(1_000);
    assert!(net.people[ana].sees(CLEO, Picture::Screen) && !net.people[ana].sees(BEN, Picture::Screen));
    net.hide(cleo, Picture::Screen);
    net.run(4_000);
    assert!(net.people[ana].sees(BEN, Picture::Screen) && net.people[cleo].sees(BEN, Picture::Screen));
}

/// A media server that sends what it likes to Ben, in the section for a camera or in the one for a screen share.
struct Forger {
    rtc: Rtc,
    sections: Vec<Mid>,
    now: Instant,
    sent: u64,
}

impl Forger {
    fn send(&mut self, ben: &mut CallMedia, section: usize, frame: Option<&[u8]>) -> Vec<Seen> {
        if let Some(frame) = frame {
            let pt = self.rtc.codec_config().find(|params| params.spec().codec == Codec::Vp8).unwrap().pt();
            self.sent += 1;
            let at = Duration::from_millis(20 * self.sent);
            self.rtc.writer(self.sections[section]).unwrap().write(pt, self.now, at.into(), frame).unwrap();
        }
        for _ in 0..4 {
            loop {
                match self.rtc.poll_output().unwrap() {
                    Output::Timeout(_) => break,
                    Output::Transmit(sent) => drop(ben.receive(self.now, server_address(), &sent.contents)),
                    Output::Event(Event::MediaAdded(added)) if added.direction.is_sending() && added.kind == MediaKind::Video => {
                        self.sections.push(added.mid)
                    }
                    Output::Event(_) => {}
                }
            }
            let mut out = Vec::new();
            ben.poll(self.now, &mut out);
            for datagram in out {
                let (source, destination) = ((Ipv4Addr::new(198, 51, 100, 2), 5000).into(), server_address());
                let contents = datagram.bytes.as_slice().try_into().unwrap();
                self.rtc.handle_input(Input::Receive(self.now, Receive { proto: Protocol::Udp, source, destination, contents })).unwrap();
            }
            self.now += TICK;
            self.rtc.handle_input(Input::Timeout(self.now)).unwrap();
        }
        ben.watch(self.now)
    }
}

#[test]
fn a_server_cannot_show_a_picture_again_or_as_another() {
    let mut now = Instant::now();
    let mut ben = CallMedia::new().unwrap();
    ben.set_key(ANA, 1, &key(ANA, 1)).unwrap();
    let offer = SdpOffer::from_sdp_string(&ben.offer((Ipv4Addr::new(198, 51, 100, 2), 5000).into(), now).unwrap()).unwrap();
    let rtc = Rtc::builder().set_crypto_provider(Arc::new(crewcraft_media_crypto::provider())).set_ice_lite(true);
    let mut rtc = rtc.clear_codecs().enable_opus(true, false).enable_vp8(true).build(now);
    rtc.add_local_candidate(Candidate::host(server_address(), "udp").unwrap());
    ben.accept(&rtc.sdp_api().accept_offer(offer).unwrap().to_sdp_string()).unwrap();
    now += TICK;
    let mut forger = Forger { rtc, sections: Vec::new(), now, sent: 0 };
    while forger.sections.is_empty() || ben.state() != State::Connected {
        forger.send(&mut ben, 0, None);
    }

    // Ana's own camera.
    let camera = |name: &str, kid: u64| Sender::new(Key::new(SUITE, kid | 1 << 32, &key(name, 1)).unwrap());
    let mut ana = camera(ANA, 1);
    let frames: Vec<Vec<u8>> = (0..10).map(|n| ana.encrypt(&[], &frame(ANA, Picture::Camera, n, n == 0)).unwrap()).collect();
    let last = forger.sections.len() - 1;
    let mut seen = Vec::new();
    for sealed in &frames {
        // In the section for a screen share: it stays her camera.
        seen.extend(forger.send(&mut ben, last, Some(sealed)));
    }
    assert_eq!(seen.len(), 10);
    assert!(seen.iter().all(|seen| matches!(seen, Seen::Frame { person, picture: Picture::Camera, .. } if person == ANA)));

    // Again, from the keyframe on; under a key nobody has; changed; and in the clear.
    let mut made_up = frames.clone();
    made_up.push(camera("eve@example.org", 1).encrypt(&[], &frame(ANA, Picture::Camera, 10, true)).unwrap());
    made_up.push(frames[0].iter().enumerate().map(|(at, byte)| if at == 100 { byte ^ 1 } else { *byte }).collect());
    made_up.push(frame(ANA, Picture::Camera, 10, true));
    for sealed in &made_up {
        assert_eq!(forger.send(&mut ben, 0, Some(sealed)), []);
    }
    // And Ana goes on where she was.
    let next = ana.encrypt(&[], &frame(ANA, Picture::Camera, 10, false)).unwrap();
    assert_eq!(forger.send(&mut ben, 0, Some(&next)).len(), 1);

    // One that never comes: those after it are of no use, until a keyframe.
    let mut next = |n, key| ana.encrypt(&[], &frame(ANA, Picture::Camera, n, key)).unwrap();
    next(11, false);
    for n in 12..15 {
        assert_eq!(forger.send(&mut ben, 0, Some(&next(n, false))), []);
    }
    assert_eq!(forger.send(&mut ben, 0, Some(&next(15, true))).len(), 1);
    assert_eq!(forger.send(&mut ben, 0, Some(&next(16, false))).len(), 1);
}
