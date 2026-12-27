//! T449: the app's side of a call's sound. People with a voice of one tone each talk through the real media server over
//! an in-memory network. They hear each other and nothing else; without a sender key a voice stays unheard, also by
//! somebody the server admitted, and a server cannot play one again; muting, a changed key, a lost connection and a bad
//! network do what they should.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crewcraft_audio::{EncoderSettings, FRAME_SAMPLES, SAMPLE_RATE, VoiceEncoder};
use crewcraft_call_media::{CallMedia, Error, SUITE, State};
use crewcraft_media::{Config, Datagram, MediaServer};
use crewcraft_media_auth::Issuer;
use crewcraft_sframe::{Key, Sender};
use str0m::change::SdpOffer;
use str0m::format::Codec;
use str0m::media::Mid;
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, Input, Output, Rtc};

const MEDIA: &str = "media.example.org";
const T0: u64 = 1_800_000_000_000;
const CALL: u64 = 7;
const TICK: Duration = Duration::from_millis(5);

fn server_address() -> SocketAddr {
    (Ipv4Addr::new(203, 0, 113, 10), 3478).into()
}

struct Person {
    name: &'static str,
    address: SocketAddr,
    media: CallMedia,
    /// The tone of this person's voice, and how loud; `None` is muted.
    tone: f32,
    loud: f32,
    muted: bool,
    /// Samples spoken so far, so the tone goes on smoothly.
    spoken: usize,
    /// Datagrams sent.
    sent: usize,
    heard: Vec<f32>,
}

/// What the network does to datagrams on their way to the people.
#[derive(Clone, Copy, PartialEq)]
enum Network {
    Good,
    /// Every 25th is lost, every 10th arrives twice and every 7th a step late.
    Bad,
    /// Everything waits until the network is good again.
    Stalled,
}

struct Net {
    server: MediaServer,
    issuer: Issuer,
    people: Vec<Person>,
    now: Instant,
    step: u64,
    network: Network,
    sent: u64,
    waiting: Vec<Datagram>,
}

/// How much of `sound` is the tone `hertz` (its amplitude).
fn tone(sound: &[f32], hertz: f32) -> f32 {
    let (mut re, mut im) = (0.0_f32, 0.0_f32);
    for (n, sample) in sound.iter().enumerate() {
        let angle = std::f32::consts::TAU * hertz * (n % SAMPLE_RATE as usize) as f32 / SAMPLE_RATE as f32;
        re += sample * angle.cos();
        im += sample * angle.sin();
    }
    2.0 * re.hypot(im) / sound.len() as f32
}

impl Net {
    fn new() -> Net {
        let issuer = Issuer::from_pkcs8(&Issuer::generate().unwrap()).unwrap();
        let server = MediaServer::new(Config { server_name: MEDIA.to_owned(), trusted_key: issuer.public_key(), address: server_address() });
        Net { server, issuer, people: Vec::new(), now: Instant::now(), step: 0, network: Network::Good, sent: 0, waiting: Vec::new() }
    }

    /// `name` joins the call from `198.51.100.host` with a voice of `tone` hertz, sending under key id 1.
    fn join(&mut self, name: &'static str, host: u8, tone: f32) -> usize {
        let mut media = CallMedia::new().unwrap();
        media.set_sender_key(1, &key(name, 1)).unwrap();
        let address = (Ipv4Addr::new(198, 51, 100, host), 5000).into();
        self.people.push(Person { name, address, media, tone, loud: 0.3, muted: false, spoken: 0, sent: 0, heard: Vec::new() });
        let who = self.people.len() - 1;
        self.connect(who);
        who
    }

    /// A session for `who`, in place of the one they have.
    fn connect(&mut self, who: usize) {
        let credential = self.issuer.issue(CALL, "general", self.people[who].name, 1, MEDIA, T0).unwrap();
        let person = &mut self.people[who];
        let offer = person.media.offer(person.address, self.now).unwrap();
        let joined = self.server.join(CALL, &credential, &offer, self.now, T0).unwrap();
        person.media.accept(&joined.answer).unwrap();
        for _ in 0..400 {
            if self.people[who].media.state() == State::Connected {
                break;
            }
            self.step();
        }
        assert_eq!(self.people[who].media.state(), State::Connected);
    }

    /// Everybody gets everybody else's first key.
    fn exchange_keys(&mut self) {
        let names: Vec<&'static str> = self.people.iter().map(|person| person.name).collect();
        for person in &mut self.people {
            for name in names.iter().filter(|name| **name != person.name) {
                person.media.set_key(name, 1, &key(name, 1)).unwrap();
            }
        }
    }

    fn deliver(&mut self, datagram: &Datagram) {
        if let Some(person) = self.people.iter_mut().find(|person| person.address == datagram.to) {
            person.media.receive(self.now, server_address(), &datagram.bytes);
        }
    }

    fn step(&mut self) {
        let mut late = Vec::new();
        if self.network != Network::Stalled {
            late = std::mem::take(&mut self.waiting);
        }
        let mut out = Vec::new();
        self.server.poll(self.now, &mut out);
        for datagram in out {
            self.sent += 1;
            match self.network {
                Network::Stalled => self.waiting.push(datagram),
                Network::Bad if self.sent.is_multiple_of(25) => {}
                Network::Bad if self.sent.is_multiple_of(7) => self.waiting.push(datagram),
                Network::Bad if self.sent.is_multiple_of(10) => {
                    self.deliver(&datagram);
                    self.deliver(&datagram);
                }
                _ => self.deliver(&datagram),
            }
        }
        for datagram in late {
            self.deliver(&datagram);
        }
        for person in &mut self.people {
            if self.step.is_multiple_of(4) {
                let voice: Vec<f32> = (person.spoken..person.spoken + FRAME_SAMPLES)
                    .map(|n| person.loud * (std::f32::consts::TAU * person.tone * (n % SAMPLE_RATE as usize) as f32 / SAMPLE_RATE as f32).sin())
                    .collect();
                person.spoken += FRAME_SAMPLES;
                person.media.talk(self.now, (!person.muted).then_some(voice.as_slice())).unwrap();
                person.heard.extend(person.media.hear());
            }
            let mut out = Vec::new();
            person.media.poll(self.now, &mut out);
            for datagram in out {
                assert_eq!(datagram.to, server_address());
                person.sent += 1;
                self.server.receive(self.now, person.address, &datagram.bytes);
            }
        }
        self.now += TICK;
        self.step += 1;
    }

    fn run(&mut self, millis: u64) {
        for _ in 0..millis / TICK.as_millis() as u64 {
            self.step();
        }
    }

    /// What everybody hears in the `millis` from now on.
    fn listen(&mut self, millis: u64) {
        self.people.iter_mut().for_each(|person| person.heard.clear());
        self.run(millis);
    }

    fn hears(&self, listener: usize, speaker: usize) -> bool {
        tone(&self.people[listener].heard, self.people[speaker].tone) > self.people[speaker].loud / 3.0
    }

    fn silent(&self, listener: usize) -> bool {
        self.people[listener].heard.iter().all(|sample| sample.abs() < 0.001)
    }
}

fn key(name: &str, kid: u64) -> Vec<u8> {
    format!("{name} {kid:032}").into_bytes()
}

#[test]
fn people_hear_each_other_and_not_themselves() {
    let mut net = Net::new();
    let (ana, ben) = (net.join("ana@example.org", 1, 440.0), net.join("ben@example.org", 2, 1_000.0));
    net.exchange_keys();
    net.run(600);
    net.listen(1_000);
    assert!(net.hears(ana, ben) && net.hears(ben, ana));
    assert!(!net.hears(ana, ana) && !net.hears(ben, ben), "somebody hears themselves");
    assert_eq!(net.people[ana].media.speaking(), ["ben@example.org"]);

    // A third person: each hears the other two at once, and loud voices together stay within the scale.
    let cleo = net.join("cleo@example.org", 3, 1_700.0);
    net.exchange_keys();
    net.people.iter_mut().for_each(|person| person.loud = 0.8);
    net.run(600);
    net.listen(1_000);
    for (listener, a, b) in [(ana, ben, cleo), (ben, ana, cleo), (cleo, ana, ben)] {
        assert!(net.hears(listener, a) && net.hears(listener, b), "{} misses somebody", net.people[listener].name);
        let clipped = net.people[listener].heard.iter().filter(|sample| sample.abs() >= 1.0).count();
        assert!(clipped < net.people[listener].heard.len() / 100, "{clipped} samples clipped");
    }
    assert_eq!(net.people[cleo].media.speaking(), ["ana@example.org", "ben@example.org"]);
}

#[test]
fn nobody_hears_a_voice_without_its_key() {
    let mut net = Net::new();
    let (ana, ben) = (net.join("ana@example.org", 1, 440.0), net.join("ben@example.org", 2, 1_000.0));
    // Admitted by the server and connected, with no key and with a wrong one: silence, and nobody is speaking.
    net.people[ben].media.set_key("ana@example.org", 1, &key("ana@example.org", 9)).unwrap();
    net.run(600);
    net.listen(500);
    assert!(net.silent(ana) && net.silent(ben));
    assert!(net.people[ben].media.speaking().is_empty());

    // The key arrives in the middle of the call.
    net.people[ben].media.set_key("ana@example.org", 1, &key("ana@example.org", 1)).unwrap();
    net.run(400);
    net.listen(500);
    assert!(net.hears(ben, ana));

    // Ana changes her key: Ben hears her again once he has the new one, and her old one no longer opens anything.
    net.people[ana].media.set_sender_key(2, &key("ana@example.org", 2)).unwrap();
    net.run(400);
    net.listen(500);
    assert!(net.silent(ben));
    net.people[ben].media.set_key("ana@example.org", 2, &key("ana@example.org", 2)).unwrap();
    net.run(400);
    net.listen(500);
    assert!(net.hears(ben, ana));

    // She is out of the call for Ben: what still comes under her keys is not played.
    net.people[ben].media.forget("ana@example.org");
    net.listen(500);
    assert!(net.silent(ben) && net.people[ben].media.speaking().is_empty());
    // And in it again, under the same key.
    net.people[ben].media.set_key("ana@example.org", 2, &key("ana@example.org", 2)).unwrap();
    net.run(400);
    net.listen(500);
    assert!(net.hears(ben, ana));
}

#[test]
fn muting_sends_nothing() {
    let mut net = Net::new();
    let (ana, ben) = (net.join("ana@example.org", 1, 440.0), net.join("ben@example.org", 2, 1_000.0));
    net.exchange_keys();
    net.people[ben].muted = true;
    net.run(600);
    assert_eq!(net.people[ben].media.speaking(), ["ana@example.org"]);
    net.people[ana].muted = true;
    net.run(1_000);
    // Nothing, not silence: only the connection's own datagrams go out.
    let before = net.people[ana].sent;
    net.listen(500);
    let sent = net.people[ana].sent - before;
    assert!(sent < 10, "{sent} datagrams while muted");
    assert!(net.silent(ben));
    assert!(net.people[ben].media.speaking().is_empty());
    net.people[ana].muted = false;
    net.run(400);
    net.listen(500);
    assert!(net.hears(ben, ana));
}

#[test]
fn a_new_session_goes_on_with_the_call() {
    let mut net = Net::new();
    let (ana, ben) = (net.join("ana@example.org", 1, 440.0), net.join("ben@example.org", 2, 1_000.0));
    net.exchange_keys();
    net.run(1_000);
    // The server ends Ana's session; she is told, and joins again with the same keys. Were her frame counter to start
    // again, Ben would take her frames for late copies.
    net.server.drop_person(CALL, "ana@example.org");
    net.run(200);
    assert_eq!(net.people[ana].media.state(), State::Lost);
    net.connect(ana);
    net.run(600);
    net.listen(500);
    assert!(net.hears(ben, ana) && net.hears(ana, ben));

    // Leaving tells the server at once.
    let mut out = Vec::new();
    net.people[ana].media.close(&mut out);
    assert!(!out.is_empty());
    for datagram in out {
        net.server.receive(net.now, net.people[ana].address, &datagram.bytes);
    }
    net.run(100);
    assert_eq!(net.server.participants(CALL).len(), 1);
}

#[test]
fn a_bad_network_is_bridged_and_a_stall_is_caught_up_on() {
    let mut net = Net::new();
    let (ana, ben) = (net.join("ana@example.org", 1, 440.0), net.join("ben@example.org", 2, 1_000.0));
    net.exchange_keys();
    net.network = Network::Bad;
    net.run(1_000);
    net.listen(2_000);
    assert!(net.hears(ben, ana));
    let gaps = net.people[ben].heard.chunks(FRAME_SAMPLES).filter(|frame| tone(frame, 440.0) < 0.05).count();
    assert!(gaps <= 5, "{gaps} of 100 frames are gaps");

    // Everything stops for most of a second and then comes at once. Two seconds later Ben is not behind any more: Ana
    // falls silent, and so does he a moment after.
    net.network = Network::Stalled;
    net.run(700);
    net.network = Network::Good;
    net.run(2_000);
    net.listen(300);
    assert!(net.hears(ben, ana));
    net.people[ana].muted = true;
    net.run(400);
    net.listen(200);
    assert!(net.silent(ben), "Ben still hears what was said before");
}

#[test]
fn what_does_not_fit_is_refused() {
    let mut net = Net::new();
    let (ana, ben) = (net.join("ana@example.org", 1, 440.0), net.join("ben@example.org", 2, 1_000.0));
    net.exchange_keys();
    let now = net.now;
    let media = &mut net.people[ana].media;
    assert_eq!(media.accept("v=0"), Err(Error::Answer));
    // A key id never goes back, and never means another key: its counter would start again.
    media.set_sender_key(1, &key("ana@example.org", 1)).unwrap();
    assert_eq!(media.set_sender_key(1, &key("ana@example.org", 7)), Err(Error::Key));
    media.set_sender_key(2, &key("ana@example.org", 2)).unwrap();
    assert_eq!(media.set_sender_key(1, &key("ana@example.org", 1)), Err(Error::Key));
    assert!(matches!(media.talk(now, Some(&[0.0; 3])), Err(Error::Audio(_))));
    // Datagrams from anywhere, of any content.
    for length in [0, 1, 12, 20, 200, 1_400] {
        for first in [0, 20, 63, 128, 200, 255] {
            let bytes: Vec<u8> = (0..length).map(|n| if n == 0 { first } else { (n * 31) as u8 }).collect();
            net.people[ben].media.receive(now, server_address(), &bytes);
            net.people[ben].media.receive(now, (Ipv4Addr::new(192, 0, 2, 9), 9).into(), &bytes);
        }
    }
    net.people[ben].media.set_key("ana@example.org", 2, &key("ana@example.org", 2)).unwrap();
    net.run(600);
    net.listen(500);
    assert!(net.hears(ben, ana));
    assert!(CallMedia::new().unwrap().accept("v=0").is_err());
}

/// A media server that sends what it likes: one session, straight to the person.
struct Forger {
    rtc: Rtc,
    sections: Vec<Mid>,
    ticks: u64,
}

impl Forger {
    fn new(media: &mut CallMedia, address: SocketAddr, now: Instant) -> Forger {
        let offer = SdpOffer::from_sdp_string(&media.offer(address, now).unwrap()).unwrap();
        let provider = Arc::new(crewcraft_media_crypto::provider());
        let mut rtc = Rtc::builder().set_crypto_provider(provider).set_ice_lite(true).clear_codecs().enable_opus(true, false).build(now);
        rtc.add_local_candidate(Candidate::host(server_address(), "udp").unwrap());
        let answer = rtc.sdp_api().accept_offer(offer).unwrap();
        media.accept(&answer.to_sdp_string()).unwrap();
        Forger { rtc, sections: Vec::new(), ticks: 0 }
    }

    /// 20 ms: `frame` goes out in `section`, and the person plays theirs.
    fn tick(&mut self, media: &mut CallMedia, address: SocketAddr, now: &mut Instant, section: usize, frame: Option<Vec<u8>>) -> Vec<f32> {
        self.ticks += 1;
        if let (Some(frame), Some(mid)) = (frame, self.sections.get(section).copied()) {
            let pt = self.rtc.codec_config().find(|params| params.spec().codec == Codec::Opus).unwrap().pt();
            self.rtc.writer(mid).unwrap().write(pt, *now, Duration::from_millis(20 * self.ticks).into(), frame).unwrap();
        }
        for _ in 0..4 {
            loop {
                match self.rtc.poll_output().unwrap() {
                    Output::Timeout(_) => break,
                    Output::Transmit(sent) => {
                        media.receive(*now, server_address(), &sent.contents);
                    }
                    Output::Event(Event::MediaAdded(added)) if added.direction.is_sending() => self.sections.push(added.mid),
                    Output::Event(_) => {}
                }
            }
            let mut out = Vec::new();
            media.poll(*now, &mut out);
            for datagram in out {
                let receive = Receive {
                    proto: Protocol::Udp,
                    source: address,
                    destination: server_address(),
                    contents: datagram.bytes.as_slice().try_into().unwrap(),
                };
                self.rtc.handle_input(Input::Receive(*now, receive)).unwrap();
            }
            *now += TICK;
            self.rtc.handle_input(Input::Timeout(*now)).unwrap();
        }
        media.hear()
    }
}

#[test]
fn a_server_cannot_play_a_voice_again_or_make_one_up() {
    let mut now = Instant::now();
    let address = (Ipv4Addr::new(198, 51, 100, 2), 5000).into();
    let mut ben = CallMedia::new().unwrap();
    ben.set_key("ana@example.org", 1, &key("ana@example.org", 1)).unwrap();
    let mut forger = Forger::new(&mut ben, address, now);
    while forger.sections.is_empty() || ben.state() != State::Connected {
        forger.tick(&mut ben, address, &mut now, 0, None);
    }

    // Ana's own frames, once.
    let mut encoder = VoiceEncoder::new(EncoderSettings::default()).unwrap();
    let mut ana = Sender::new(Key::new(SUITE, 1, &key("ana@example.org", 1)).unwrap());
    let mut frame = |ana: &mut Sender, n: usize| {
        let voice: Vec<f32> =
            (0..FRAME_SAMPLES).map(|at| 0.3 * (std::f32::consts::TAU * 440.0 * (n * FRAME_SAMPLES + at) as f32 / 48_000.0).sin()).collect();
        ana.encrypt(&[], &encoder.encode_f32(&voice).unwrap()).unwrap()
    };
    let frames: Vec<Vec<u8>> = (0..200).map(|n| frame(&mut ana, n)).collect();
    let mut heard = Vec::new();
    for frame in &frames {
        heard.extend(forger.tick(&mut ben, address, &mut now, 0, Some(frame.clone())));
    }
    assert!(tone(&heard, 440.0) > 0.1);
    for _ in 0..20 {
        forger.tick(&mut ben, address, &mut now, 0, None);
    }

    // The same frames again, in the same section and in another; frames under a key nobody has, changed ones, plain Opus:
    // Ben hears nothing of it.
    let mut stranger = Sender::new(Key::new(SUITE, 1, &key("eve@example.org", 1)).unwrap());
    let mut made_up: Vec<Vec<u8>> = frames.clone();
    made_up.extend((0..50).map(|n| frame(&mut stranger, n)));
    made_up.extend(frames.iter().map(|frame| {
        let mut changed = frame.clone();
        changed.last_mut().into_iter().for_each(|byte| *byte ^= 1);
        changed
    }));
    made_up.extend((0..20).map(|_| VoiceEncoder::new(EncoderSettings::default()).unwrap().encode_f32(&[0.5; FRAME_SAMPLES]).unwrap()));
    for section in [0, 1] {
        for frame in &made_up {
            let heard = forger.tick(&mut ben, address, &mut now, section, Some(frame.clone()));
            assert!(heard.iter().all(|sample| sample.abs() < 0.001), "Ben heard what the server made up");
        }
    }

    // Ana goes on: what was thrown at Ben did not lose her place. A frame of hers that is no Opus is a gap, not an end.
    let mut heard = Vec::new();
    for n in 200..300 {
        let next = if n % 50 == 0 { ana.encrypt(&[], &[0xff; 9]).unwrap() } else { frame(&mut ana, n) };
        heard.extend(forger.tick(&mut ben, address, &mut now, 1, Some(next)));
    }
    assert!(tone(&heard, 440.0) > 0.1);

    // Twenty minutes on, when 16 bits have counted round, frames from the start would be next in line.
    for n in 300..65_536 + 120 {
        let next = if n >= 65_536 + 100 { frame(&mut ana, n) } else { ana.encrypt(&[], &[]).unwrap() };
        if n % 10_000 == 0 || n >= 65_536 + 100 {
            forger.tick(&mut ben, address, &mut now, 0, Some(next));
        }
    }
    for _ in 0..20 {
        forger.tick(&mut ben, address, &mut now, 0, None);
    }
    for old in &frames[120..] {
        let heard = forger.tick(&mut ben, address, &mut now, 0, Some(old.clone()));
        assert!(heard.iter().all(|sample| sample.abs() < 0.001), "Ben heard the start of the call again");
    }
}
