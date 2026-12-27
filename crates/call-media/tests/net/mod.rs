//! A call in memory for the tests of slow connections (T463, T465): the real media server and the app's sessions. Each way
//! has its width and a buffer in which packets wait, as in a router at home, and what does not fit in it is lost.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::net::{Ipv4Addr, SocketAddr};
use std::time::{Duration, Instant};

use crewcraft_audio::FRAME_SAMPLES;
use crewcraft_call_media::{CallMedia, Picture, Seen, State};
use crewcraft_media::{Config, MediaServer};
use crewcraft_media_auth::Issuer;

pub const MEDIA: &str = "media.example.org";
pub const T0: u64 = 1_800_000_000_000;
pub const TICK: Duration = Duration::from_millis(5);
pub const DELAY: Duration = Duration::from_millis(20);
pub const PEOPLE: [&str; 3] = ["ana@example.org", "bob@example.org", "cleo@example.org"];
pub const WIDE: u32 = 50_000_000;

/// One direction of somebody's connection.
pub struct Way {
    pub bits: u32,
    /// Lost of a thousand packets, whatever the width.
    pub loses: u64,
    /// When what is in the buffer is through, and what is on its way.
    free: Instant,
    wire: VecDeque<(Instant, Vec<u8>)>,
    /// The longest that a packet waited, and voices that were lost, since somebody last looked.
    pub waited: Duration,
    pub voices_lost: usize,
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

pub struct Person {
    address: SocketAddr,
    pub media: CallMedia,
    pub up: Way,
    pub down: Way,
    /// What they show: the bits a second it would like, and when the next frame is due.
    pub shows: BTreeMap<Picture, (u32, Instant)>,
    /// The bytes of each picture that arrived, and of how many frames.
    saw: BTreeMap<(String, Picture), (usize, usize)>,
    /// The pictures their connection is said to be too slow for.
    pub no_room: BTreeSet<(String, Picture)>,
    /// How often that was said.
    pub told: usize,
}

pub struct Net {
    server: MediaServer,
    pub people: Vec<Person>,
    now: Instant,
    steps: u64,
    chance: u64,
}

pub fn server_address() -> SocketAddr {
    (Ipv4Addr::new(203, 0, 113, 10), 3478).into()
}

impl Net {
    pub fn call(size: usize) -> Self {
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
            net.people.push(Person {
                address,
                media,
                up: way(),
                down: way(),
                shows: BTreeMap::new(),
                saw: BTreeMap::new(),
                no_room: BTreeSet::new(),
                told: 0,
            });
        }
        while net.people.iter().any(|person| person.media.state() != State::Connected) {
            net.step();
        }
        net
    }

    pub fn step(&mut self) {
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
                match seen {
                    Seen::Frame { person: from, picture, data } => {
                        assert!(data.len() > 1, "a mark is no picture");
                        person.no_room.remove(&(from.clone(), picture));
                        let (bytes, frames) = person.saw.entry((from, picture)).or_default();
                        (*bytes, *frames) = (*bytes + data.len(), *frames + 1);
                    }
                    Seen::NoRoom { person: from, picture } => {
                        person.no_room.insert((from, picture));
                        person.told += 1;
                    }
                    Seen::Gone { person: from, picture } => {
                        person.no_room.remove(&(from, picture));
                    }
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

    pub fn show(&mut self, who: usize, picture: Picture) {
        let likes = if picture == Picture::Screen { 2_500_000 } else { 500_000 };
        self.people[who].shows.insert(picture, (likes, self.now));
    }

    /// Run for so long, and forget what was before.
    pub fn run(&mut self, seconds: u64) {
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
    pub fn saw(&self, who: usize, whose: usize, picture: Picture, seconds: usize) -> (usize, usize) {
        let (bytes, frames) = self.people[who].saw.get(&(PEOPLE[whose].to_owned(), picture)).copied().unwrap_or_default();
        (bytes / 125 / seconds, frames)
    }
}
