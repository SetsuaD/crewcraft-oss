//! T463: the camera of an app whose connection gets slow in a call. It is made smaller until it fits, and still comes to
//! the others.
//! The app's own camera thread and encoder, the real media server and a session that watches; the connection between
//! them is made up, and carries 250 kilobits a second after a while.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::VecDeque;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crewcraft::call_pictures::{CallCamera, Pictures};
use crewcraft::call_sound::{CallDesk, CallDevices, CallMicrophone, CallSpeaker};
use crewcraft_call_media::{CallMedia, Seen};
use crewcraft_media::{Config, MediaServer};
use crewcraft_media_auth::Issuer;
use crewcraft_ui_model::{DeviceChoice, DeviceTrouble, SoundDevices};
use crewcraft_video::{Decoder, Frame};

const T0: u64 = 1_800_000_000_000;
const PEOPLE: [&str; 2] = ["ana@example.org", "bob@example.org"];

struct Desk;

struct Lens(u64);

impl CallCamera for Lens {
    /// Something that moves, and has much to it.
    fn frame(&mut self) -> Option<Frame> {
        std::thread::sleep(Duration::from_millis(60));
        self.0 += 1;
        let mut random = 0x1405_7b7e_f767_814f_u64;
        let mut i420: Vec<u8> = (0..640 * 480_u64)
            .map(|n| {
                random ^= random << 13;
                random ^= random >> 7;
                random ^= random << 17;
                ((n % 640 + n / 640 + self.0 * 5) % 160 + random % 40) as u8 + 20
            })
            .collect();
        i420.resize(640 * 480 * 3 / 2, 128);
        Frame::new(640, 480, i420)
    }

    fn lost(&self) -> bool {
        false
    }
}

impl CallDevices for Desk {
    fn list(&self) -> Result<SoundDevices, DeviceTrouble> {
        Ok(SoundDevices::default())
    }

    fn microphone(&self, _: Option<&str>) -> Result<Box<dyn CallMicrophone>, DeviceTrouble> {
        Err(DeviceTrouble::Missing)
    }

    fn speaker(&self, _: Option<&str>) -> Result<Box<dyn CallSpeaker>, DeviceTrouble> {
        Err(DeviceTrouble::Missing)
    }

    fn camera(&self, _: Option<&str>) -> Result<Box<dyn CallCamera>, DeviceTrouble> {
        Ok(Box::new(Lens(0)))
    }
}

#[test]
fn a_camera_fits_a_slow_connection() {
    let issuer = Issuer::from_pkcs8(&Issuer::generate().unwrap()).unwrap();
    let at: SocketAddr = (Ipv4Addr::new(203, 0, 113, 10), 3478).into();
    let mut server = MediaServer::new(Config { server_name: "media.example.org".into(), trusted_key: issuer.public_key(), address: at });
    let mut sessions: Vec<(SocketAddr, CallMedia)> = Vec::new();
    for (who, name) in PEOPLE.into_iter().enumerate() {
        let address = (Ipv4Addr::new(198, 51, 100, who as u8 + 1), 5000).into();
        let mut media = CallMedia::new().unwrap();
        for other in PEOPLE {
            let key = format!("{other:032}").into_bytes();
            if other == name { media.set_sender_key(1, &key).unwrap() } else { media.set_key(other, 1, &key).unwrap() }
        }
        let credential = issuer.issue(7, "general", name, 1, "media.example.org", T0).unwrap();
        let offer = media.offer(address, Instant::now()).unwrap();
        media.accept(&server.join(7, &credential, &offer, Instant::now(), T0).unwrap().answer).unwrap();
        sessions.push((address, media));
    }
    let mut ana = Pictures::new(Arc::new(CallDesk::new(Arc::new(Desk), DeviceChoice::default())));
    ana.camera(Instant::now(), &mut sessions[0].1, true);

    let (mut decoder, mut wire, mut free) = (Decoder::default(), VecDeque::new(), Instant::now());
    let (mut large, mut small) = (0, 0);
    let end = Instant::now() + Duration::from_secs(90);
    while small < 40 {
        let now = Instant::now();
        assert!(now < end, "{large} large pictures and {small} small ones");
        ana.turn(now, &mut sessions[0].1);
        while wire.front().is_some_and(|(at, _): &(Instant, Vec<u8>)| *at <= now) {
            server.receive(now, sessions[0].0, &wire.pop_front().unwrap().1);
        }
        let mut out = Vec::new();
        server.poll(now, &mut out);
        for datagram in out {
            sessions.iter_mut().find(|(address, _)| *address == datagram.to).unwrap().1.receive(now, at, &datagram.bytes);
        }
        let mut out = Vec::new();
        sessions[0].1.poll(now, &mut out);
        for datagram in out {
            // What has to wait for more than a second is lost.
            if free < now + Duration::from_secs(1) {
                free = free.max(now) + Duration::from_micros(datagram.bytes.len() as u64 * if large < 10 { 1 } else { 32 });
                wire.push_back((free, datagram.bytes));
            }
        }
        let mut out = Vec::new();
        sessions[1].1.poll(now, &mut out);
        for datagram in out {
            server.receive(now, sessions[1].0, &datagram.bytes);
        }
        for seen in sessions[1].1.watch(now) {
            if let Seen::Frame { data, .. } = seen {
                let image = decoder.decode(&data).unwrap().unwrap();
                *(if image.width == 640 { &mut large } else { &mut small }) += 1;
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}
