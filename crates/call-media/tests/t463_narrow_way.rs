//! T463: a call over connections that do not carry its pictures. The real media server and the app's sessions, over a
//! network in memory: each way has its width and a buffer in which packets wait, as in a router at home, and what does not
//! fit in it is lost. The pictures get smaller until they fit, and the voice stays quick and whole.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::{BTreeMap, VecDeque};
use std::net::{Ipv4Addr, SocketAddr};
use std::time::{Duration, Instant};

use crewcraft_audio::FRAME_SAMPLES;
use crewcraft_call_media::{CallMedia, Picture, Seen, State};
use crewcraft_media::{Config, MediaServer};
use crewcraft_media_auth::Issuer;

const MEDIA: &str = "media.example.org";
const T0: u64 = 1_800_000_000_000;
const TICK: Duration = Duration::from_millis(5);
const DELAY: Duration = Duration::from_millis(20);
const PEOPLE: [&str; 3] = ["ana@example.org", "bob@example.org", "cleo@example.org"];
const WIDE: u32 = 50_000_000;

/// One direction of somebody's connection.
struct Way {
    bits: u32,
    /// Lost of a thousand packets, whatever the width.
    loses: u64,
    /// When what is in the buffer is through, and what is on its way.
    free: Instant,
    wire: VecDeque<(Instant, Vec<u8>)>,
    /// The longest that a packet waited, and voices that were lost, since somebody last looked.
    waited: Duration,
    voices_lost: usize,
}

impl Way {
    fn send(&mut self, now: Instant, chance: u64, bytes: Vec<u8>) {
        let waits = self.free.saturating_duration_since(now);
        self.waited = self.waited.max(waits);
        if waits > Duration::from_secs(1) || chance % 1_000 < self.loses {
            self.voices_lost += usize::from(bytes.len() < 200);
            return;
        }
        self.free = self.free.max(now) + Duration::from_micros(bytes.len() as u64 * 8_000_000 / u64::from(self.bits));
        self.wire.push_back((self.free + DELAY, bytes));
    }

    fn arrived(&mut self, now: Instant) -> Vec<Vec<u8>> {
        let here = self.wire.iter().take_while(|(at, _)| *at <= now).count();
        self.wire.drain(..here).map(|(_, bytes)| bytes).collect()
    }
}

struct Person {
    address: SocketAddr,
    media: CallMedia,
    up: Way,
    down: Way,
    /// What they show: the bits a second it would like, and when the next frame is due.
    shows: BTreeMap<Picture, (u32, Instant)>,
    /// The bytes of each picture that arrived, and of how many frames.
    saw: BTreeMap<(String, Picture), (usize, usize)>,
}

struct Net {
    server: MediaServer,
    people: Vec<Person>,
    now: Instant,
    steps: u64,
    chance: u64,
}

fn server_address() -> SocketAddr {
    (Ipv4Addr::new(203, 0, 113, 10), 3478).into()
}

impl Net {
    fn call(size: usize) -> Self {
        let issuer = Issuer::from_pkcs8(&Issuer::generate().unwrap()).unwrap();
        let server = MediaServer::new(Config { server_name: MEDIA.to_owned(), trusted_key: issuer.public_key(), address: server_address() });
        let mut net = Self { server, people: Vec::new(), now: Instant::now(), steps: 0, chance: 1 };
        for (who, name) in PEOPLE[..size].iter().enumerate() {
            let address = (Ipv4Addr::new(198, 51, 100, who as u8 + 1), 5000).into();
            let mut media = CallMedia::new().unwrap();
            for other in &PEOPLE[..size] {
                let key = format!("{other:032}").into_bytes();
                if other == name { media.set_sender_key(1, &key).unwrap() } else { media.set_key(other, 1, &key).unwrap() }
            }
            let credential = issuer.issue(7, "general", name, 1, MEDIA, T0).unwrap();
            let offer = media.offer(address, net.now).unwrap();
            media.accept(&net.server.join(7, &credential, &offer, net.now, T0).unwrap().answer).unwrap();
            let way = || Way { bits: WIDE, loses: 0, free: net.now, wire: VecDeque::new(), waited: Duration::ZERO, voices_lost: 0 };
            net.people.push(Person { address, media, up: way(), down: way(), shows: BTreeMap::new(), saw: BTreeMap::new() });
        }
        while net.people.iter().any(|person| person.media.state() != State::Connected) {
            net.step();
        }
        net
    }

    fn step(&mut self) {
        self.now += TICK;
        self.steps += 1;
        let now = self.now;
        let voice: Vec<f32> = (0..FRAME_SAMPLES).map(|n| if n / 60 % 2 == 0 { 0.2 } else { -0.2 }).collect();
        for person in &mut self.people {
            for bytes in person.up.arrived(now) {
                self.server.receive(now, person.address, &bytes);
            }
            for bytes in person.down.arrived(now) {
                person.media.receive(now, server_address(), &bytes);
            }
            if self.steps.is_multiple_of(4) {
                person.media.talk(now, Some(&voice)).unwrap();
                person.media.hear();
            }
            for (picture, (likes, due)) in &mut person.shows {
                let bits = person.media.bits(*picture).min(*likes);
                if now < *due || bits == 0 {
                    continue;
                }
                // Eight a second. A keyframe takes more, as an encoder makes it.
                *due = now + Duration::from_millis(125);
                let key = person.media.wants_keyframe(*picture);
                let mut frame = vec![u8::from(!key)];
                frame.resize((bits / 64) as usize * if key { 4 } else { 1 }, 0xa5);
                person.media.show(now, *picture, &frame).unwrap();
            }
            for seen in person.media.watch(now) {
                if let Seen::Frame { person: from, picture, data } = seen {
                    let (bytes, frames) = person.saw.entry((from, picture)).or_default();
                    (*bytes, *frames) = (*bytes + data.len(), *frames + 1);
                }
            }
        }
        let mut chance = || {
            // xorshift
            self.chance ^= self.chance << 13;
            self.chance ^= self.chance >> 7;
            self.chance ^= self.chance << 17;
            self.chance
        };
        let mut out = Vec::new();
        self.server.poll(now, &mut out);
        for datagram in out {
            let person = self.people.iter_mut().find(|person| person.address == datagram.to).unwrap();
            person.down.send(now, chance(), datagram.bytes);
        }
        for person in &mut self.people {
            let mut out = Vec::new();
            person.media.poll(now, &mut out);
            out.into_iter().for_each(|datagram| person.up.send(now, chance(), datagram.bytes));
        }
    }

    fn show(&mut self, who: usize, picture: Picture) {
        let likes = if picture == Picture::Screen { 2_500_000 } else { 500_000 };
        self.people[who].shows.insert(picture, (likes, self.now));
    }

    /// Run for so long, and forget what was before.
    fn run(&mut self, seconds: u64) {
        for person in &mut self.people {
            person.saw.clear();
            for way in [&mut person.up, &mut person.down] {
                (way.waited, way.voices_lost) = (Duration::ZERO, 0);
            }
        }
        for _ in 0..seconds * 200 {
            self.step();
        }
    }

    /// Kilobits a second of `whose` picture that `who` saw in the last `seconds`, and frames of it.
    fn saw(&self, who: usize, whose: usize, picture: Picture, seconds: usize) -> (usize, usize) {
        let (bytes, frames) = self.people[who].saw.get(&(PEOPLE[whose].to_owned(), picture)).copied().unwrap_or_default();
        (bytes / 125 / seconds, frames)
    }
}

#[test]
fn pictures_get_smaller_until_they_fit() {
    let mut net = Net::call(2);
    net.people[0].up.bits = 600_000;
    net.show(0, Picture::Camera);
    net.show(0, Picture::Screen);
    net.run(20);
    net.run(20);
    let up = &net.people[0].up;
    assert!(up.voices_lost <= 5, "{} of 1000 voices lost", up.voices_lost);
    assert!(up.waited < Duration::from_millis(900), "{:?}", up.waited);
    let (camera, screen) = (net.saw(1, 0, Picture::Camera, 20), net.saw(1, 0, Picture::Screen, 20));
    assert!(camera.1 > 80 && screen.1 > 80, "{camera:?} {screen:?} of 160 frames");
    assert!(camera.0 + screen.0 > 150, "{camera:?} {screen:?}: most of the way is not used");

    // The connection is good again, and so are the pictures.
    net.people[0].up.bits = WIDE;
    net.run(40);
    net.run(5);
    assert!(net.saw(1, 0, Picture::Screen, 5).0 > 1_500 && net.saw(1, 0, Picture::Camera, 5).0 > 300);
}

#[test]
fn who_cannot_take_a_picture_spoils_it_for_nobody() {
    let mut net = Net::call(3);
    net.people[1].down.bits = 250_000;
    net.show(0, Picture::Screen);
    net.run(15);
    net.run(10);
    let down = &net.people[1].down;
    assert!(down.voices_lost <= 5 && down.waited < Duration::from_millis(500), "{} lost, waited {:?}", down.voices_lost, down.waited);
    assert!(net.saw(1, 0, Picture::Screen, 10).1 < 20);
    assert!(net.saw(2, 0, Picture::Screen, 10).0 > 2_000, "{:?}", net.saw(2, 0, Picture::Screen, 10));

    // There is room again.
    net.people[1].down.bits = WIDE;
    net.run(35);
    net.run(5);
    assert!(net.saw(1, 0, Picture::Screen, 5).1 > 30, "{:?}", net.saw(1, 0, Picture::Screen, 5));
}

#[test]
fn others_send_what_the_slowest_can_take() {
    let mut net = Net::call(3);
    net.people[1].down.bits = 1_200_000;
    net.show(0, Picture::Screen);
    net.run(6);
    net.run(24);
    let lost = net.people[1].down.voices_lost;
    assert!(lost <= 5, "{lost} of 2400 voices lost");
    net.run(10);
    let (bob, cleo) = (net.saw(1, 0, Picture::Screen, 10), net.saw(2, 0, Picture::Screen, 10));
    assert!(bob.1 > 40, "{bob:?}");
    assert!((350..1_800).contains(&cleo.0), "{cleo:?}");
}

#[test]
fn a_network_that_loses_a_few_is_not_a_narrow_one() {
    let mut net = Net::call(2);
    net.people[0].up.loses = 30;
    net.show(0, Picture::Screen);
    net.run(15);
    net.run(5);
    assert!(net.saw(1, 0, Picture::Screen, 5).0 > 2_000, "{:?}", net.saw(1, 0, Picture::Screen, 5));
}
