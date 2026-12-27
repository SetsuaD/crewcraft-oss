//! T464: packets the network lost, in a call. A page of small writing is one frame of some 300 packets, and is worth
//! nothing without all of them. Whoever receives it asks for a lost one again, and has to get it before the rest of the
//! page went by: WebRTC gives a packet up when a hundred newer ones are here.
//! The real media server, over a network in memory with a delay, that loses packets by chance (the same ones each time).
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::VecDeque;
use std::net::{Ipv4Addr, SocketAddr};
use std::time::{Duration, Instant};

use crewcraft_call_media::{CallMedia, Picture, Seen, State};
use crewcraft_media::{Config, MediaServer};
use crewcraft_media_auth::Issuer;

const MEDIA: &str = "media.example.org";
const T0: u64 = 1_800_000_000_000;
const TICK: Duration = Duration::from_millis(1);
/// From an app to the server, and from there to the next.
const DELAY: Duration = Duration::from_millis(25);
const PEOPLE: [&str; 2] = ["ana@example.org", "bob@example.org"];

struct Net {
    server: MediaServer,
    people: Vec<(SocketAddr, CallMedia)>,
    now: Instant,
    /// What is on its way: when it arrives, from where and to where.
    wire: VecDeque<(Instant, SocketAddr, SocketAddr, Vec<u8>)>,
    /// Lost of a thousand packets, on each part of the way.
    loses: u64,
    chance: u64,
}

fn server_address() -> SocketAddr {
    (Ipv4Addr::new(203, 0, 113, 10), 3478).into()
}

impl Net {
    fn call() -> Self {
        let issuer = Issuer::from_pkcs8(&Issuer::generate().unwrap()).unwrap();
        let server = MediaServer::new(Config { server_name: MEDIA.to_owned(), trusted_key: issuer.public_key(), address: server_address() });
        let mut net = Self { server, people: Vec::new(), now: Instant::now(), wire: VecDeque::new(), loses: 0, chance: 1 };
        for (who, name) in PEOPLE.into_iter().enumerate() {
            let address = (Ipv4Addr::new(198, 51, 100, who as u8 + 1), 5000).into();
            let mut media = CallMedia::new().unwrap();
            for other in PEOPLE {
                let key = format!("{other:032}").into_bytes();
                if other == name { media.set_sender_key(1, &key).unwrap() } else { media.set_key(other, 1, &key).unwrap() }
            }
            let credential = issuer.issue(7, "general", name, 1, MEDIA, T0).unwrap();
            let offer = media.offer(address, net.now).unwrap();
            media.accept(&net.server.join(7, &credential, &offer, net.now, T0).unwrap().answer).unwrap();
            net.people.push((address, media));
        }
        while net.people.iter().any(|(_, media)| media.state() != State::Connected) {
            net.step();
        }
        net
    }

    fn step(&mut self) {
        self.now += TICK;
        while self.wire.front().is_some_and(|(at, ..)| *at <= self.now) {
            let (_, from, to, bytes) = self.wire.pop_front().unwrap();
            match self.people.iter_mut().find(|(address, _)| *address == to) {
                Some((_, media)) => media.receive(self.now, from, &bytes),
                None => self.server.receive(self.now, from, &bytes),
            };
        }
        let mut out = Vec::new();
        self.server.poll(self.now, &mut out);
        let mut sent: Vec<_> = out.into_iter().map(|datagram| (server_address(), datagram.to, datagram.bytes)).collect();
        let mut out = Vec::new();
        for (address, media) in &mut self.people {
            media.poll(self.now, &mut out);
            sent.extend(out.drain(..).map(|datagram| (*address, datagram.to, datagram.bytes)));
        }
        for (from, to, bytes) in sent {
            // xorshift
            self.chance ^= self.chance << 13;
            self.chance ^= self.chance >> 7;
            self.chance ^= self.chance << 17;
            if self.chance % 1_000 >= self.loses {
                self.wire.push_back((self.now + DELAY, from, to, bytes));
            }
        }
    }
}

/// How many of 30 pages that ana shows arrive at bob, one each half second.
fn pages(loses: u64) -> usize {
    let mut net = Net::call();
    net.loses = loses;
    // A keyframe of VP8, as far as anybody looks here.
    let page = vec![0; 240_000];
    let mut arrived = 0;
    for step in 0..16_000 {
        let [(_, ana), (_, bob)] = &mut net.people[..] else { panic!() };
        if step % 500 == 0 && step < 15_000 {
            ana.show(net.now, Picture::Screen, &page).unwrap();
        }
        arrived += bob.watch(net.now).iter().filter(|seen| matches!(seen, Seen::Frame { data, .. } if *data == page)).count();
        net.step();
    }
    arrived
}

#[test]
fn most_pages_arrive_over_a_bad_network() {
    // One packet in twenty is lost on each part of the way: 200 packets and none of them twice would never arrive.
    let arrived = pages(50);
    assert!(arrived >= 21, "{arrived} of 30");
}
