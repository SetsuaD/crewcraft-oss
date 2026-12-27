//! T465: an app whose connection has no room for a camera says so, and no longer when the camera is back.
//! The apps' own camera thread, encoder and decoder and the real media server; the way to one of them carries 170 kilobits
//! a second for a while. The clock they are given runs five times as fast.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::VecDeque;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crewcraft::call_pictures::{CallCamera, Pictures};
use crewcraft::call_sound::{CallDesk, CallDevices, CallMicrophone, CallSpeaker};
use crewcraft_call_media::CallMedia;
use crewcraft_media::{Config, MediaServer};
use crewcraft_media_auth::Issuer;
use crewcraft_ui_model::{CallPicture, DeviceChoice, DeviceTrouble, SoundDevices};
use crewcraft_video::Frame;

const T0: u64 = 1_800_000_000_000;
const PEOPLE: [&str; 3] = ["ana@example.org", "bob@example.org", "cleo@example.org"];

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
fn a_camera_there_is_no_room_for() {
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
    let desks = [(); 3].map(|()| Arc::new(CallDesk::new(Arc::new(Desk), DeviceChoice::default())));
    let mut pictures = desks.clone().map(Pictures::new);
    let begun = Instant::now();
    let clock = || begun + begun.elapsed() * 5;
    pictures[0].camera(clock(), &mut sessions[0].1, true);
    let ana = (PEOPLE[0].to_owned(), CallPicture::Camera);
    let (mut wire, mut free) = (VecDeque::new(), clock());

    // The camera is there, then there is no room for it, then there is again.
    for (says, room) in [("it comes", true), ("it is missed", false), ("it comes back", true)] {
        let end = clock() + Duration::from_secs(300);
        loop {
            let now = clock();
            assert!(now < end, "{says}: {:?}", pictures[1].state());
            for (picture, (_, media)) in pictures.iter_mut().zip(&mut sessions) {
                picture.turn(now, media);
            }
            for (from, media) in &mut sessions {
                let mut out = Vec::new();
                media.poll(now, &mut out);
                for datagram in out {
                    server.receive(now, *from, &datagram.bytes);
                }
            }
            let mut out = Vec::new();
            server.poll(now, &mut out);
            for datagram in out {
                let slow = !room && datagram.to == sessions[1].0;
                // What has to wait for more than a second is lost.
                if !slow {
                    wire.push_back((now, datagram));
                } else if free < now + Duration::from_secs(1) {
                    free = free.max(now) + Duration::from_micros(datagram.bytes.len() as u64 * 47);
                    wire.push_back((free, datagram));
                }
            }
            let (come, waits): (VecDeque<_>, VecDeque<_>) = wire.into_iter().partition(|(at, _)| *at <= now);
            wire = waits;
            for (_, datagram) in come {
                sessions.iter_mut().find(|(address, _)| *address == datagram.to).unwrap().1.receive(now, at, &datagram.bytes);
            }
            let state = pictures[1].state();
            let there = desks[1].stage().pictures().contains_key(&(Some(ana.0.clone()), ana.1));
            if state.shown == [ana.clone()] && there == room && state.no_room.is_empty() == room {
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    assert!(pictures.iter().all(|picture| picture.state().no_room.is_empty()));
}
