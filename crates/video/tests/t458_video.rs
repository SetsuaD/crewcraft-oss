//! T458: cameras and the codec. What is encoded comes out looking the same, at any size and from any keyframe on;
//! whatever arrives instead of a frame is refused, and the next keyframe works; a camera gives pictures no larger than
//! asked for, and says why there is none. The cameras are kessel-video's scripted ones.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::time::{Duration, Instant};

use crewcraft_video::{Broken, Camera, Cameras, Decoder, Encoder, Error, Frame, Image, Size};
use kessel_video::fake::{FakeBackend, FakeConfig, FakePermission};
use kessel_video::{EndReason, SourceEvent};

const SIZE: Size = Size { width: 640, height: 480, fps: 15 };

/// Picture `n` of a bright square that wanders over a slope, in colour.
fn picture(width: u32, height: u32, n: u32) -> Frame {
    let mut i420 = Vec::new();
    for y in 0..height {
        i420.extend((0..width).map(|x| {
            let square = (x + width - n * 4 % width) % width < 32 && y < 64;
            if square { 220 } else { (60 + x * 90 / width) as u8 }
        }));
    }
    i420.resize(i420.len() + (width * height / 4) as usize, 90);
    i420.resize(i420.len() + (width * height / 4) as usize, 180);
    Frame::new(width, height, i420).unwrap()
}

/// How far two pictures are apart, on average, of 255.
fn apart(one: &Image, other: &Image) -> f64 {
    assert_eq!((one.width, one.height, one.rgba.len()), (other.width, other.height, other.rgba.len()));
    let sum: u64 = one.rgba.iter().zip(&other.rgba).map(|(a, b)| u64::from(a.abs_diff(*b))).sum();
    sum as f64 / one.rgba.len() as f64
}

#[test]
fn what_is_encoded_looks_the_same() {
    let (mut encoder, mut early, mut late) = (Encoder::new(15, 500_000), Decoder::default(), Decoder::default());
    let mut bytes = 0;
    for n in 0..60 {
        // The camera is turned on its side in between.
        let frame = if (20..40).contains(&n) { picture(360, 480, n) } else { picture(640, 360, n) };
        let encoded = encoder.encode(&frame, n == 50).unwrap();
        assert_eq!(encoded.keyframe, [0, 20, 40, 50].contains(&n), "frame {n}");
        bytes += encoded.data.len();
        let seen = early.decode(&encoded.data).unwrap().unwrap();
        assert!(apart(&seen, &frame.image().unwrap()) < 6.0, "frame {n}");
        // Somebody who comes later sees nothing until a keyframe, and then the same.
        if n >= 45 {
            match late.decode(&encoded.data) {
                Ok(Some(image)) => assert!(n >= 50 && image == seen),
                other => assert!(n < 50 && other == Err(Broken)),
            }
        }
    }
    assert!(bytes * 8 < 4 * 500_000 * 3 / 2, "four seconds took {bytes} bytes");
    let colour = picture(64, 64, 0).image().unwrap().rgba;
    let last = &colour[colour.len() - 4..];
    assert!(last[0] > last[1] && last[0] > last[2] && last[3] == 255, "not red: {last:?}");
}

#[test]
fn whatever_arrives_is_refused_and_the_next_keyframe_works() {
    let mut encoder = Encoder::new(15, 500_000);
    let key = encoder.encode(&picture(320, 240, 0), true).unwrap().data;
    let next = encoder.encode(&picture(320, 240, 1), false).unwrap().data;
    let mut huge = key.clone();
    huge[6..10].copy_from_slice(&[0xff, 0x3f, 0xff, 0x3f]);
    let mut hostile = vec![Vec::new(), vec![0], vec![0xff; 40], huge, key[..11].to_vec()];
    for at in 0..key.len().min(400) {
        let mut changed = key.clone();
        changed[at] ^= 0x5a;
        hostile.push(changed);
    }
    let mut decoder = Decoder::default();
    let refused = hostile.iter().filter(|bytes| decoder.decode(bytes).is_err()).count();
    assert!(refused >= 5);
    assert_eq!(Decoder::default().decode(&hostile[3]), Err(Broken), "a picture of 16383 by 16383");
    let large = Encoder::new(15, 50_000_000).encode(&picture(2_576, 1_600, 0), true).unwrap().data;
    assert_eq!(Decoder::default().decode(&large), Err(Broken), "a whole picture above the limit");
    assert_eq!(decoder.decode(&[0xff; 40]), Err(Broken));
    assert_eq!(decoder.decode(&next), Err(Broken));
    assert!(decoder.decode(&key).unwrap().is_some() && decoder.decode(&next).unwrap().is_some());

    assert!(Frame::new(3, 2, vec![0; 9]).is_none() && Frame::new(0, 0, Vec::new()).is_none() && Frame::new(4, 4, vec![0; 23]).is_none());
}

fn take(camera: &mut Camera) -> Option<Frame> {
    let end = Instant::now() + Duration::from_secs(5);
    while Instant::now() < end && !camera.lost() {
        if let Some(frame) = camera.frame() {
            return Some(frame);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    None
}

#[test]
fn a_camera_gives_pictures_and_says_why_there_is_none() {
    let mut config = FakeConfig::default();
    config.source_events = vec![(Duration::from_millis(700), SourceEvent::Ended(EndReason::DeviceLost))];
    let cameras = Cameras::of(FakeBackend::new(config));
    let list = cameras.list().unwrap();
    assert_eq!(list.len(), 1);
    let mut camera = cameras.open(Some(&list[0].id), SIZE).unwrap();
    let frame = take(&mut camera).unwrap();
    let (width, height) = frame.size();
    assert!(width <= SIZE.width && height <= SIZE.height && width * height > 100_000, "{width} by {height}");
    assert!(Encoder::new(SIZE.fps, 500_000).encode(&frame, false).is_some());
    while take(&mut camera).is_some() {}
    assert!(camera.lost(), "it was unplugged");

    assert_eq!(cameras.open(Some("another"), SIZE).err(), Some(Error::NoCamera));
    let mut none = FakeConfig::default();
    none.cameras = Vec::new();
    assert_eq!(Cameras::of(FakeBackend::new(none)).open(None, SIZE).err(), Some(Error::NoCamera));
    let mut denied = FakeConfig::default();
    denied.camera_permission = FakePermission::Denied;
    assert_eq!(Cameras::of(FakeBackend::new(denied)).open(None, SIZE).err(), Some(Error::Denied));

    // Asked on the first try; once the person said yes it opens.
    let mut asks = FakeConfig::default();
    asks.camera_permission = FakePermission::Prompt { answer: kessel_video::Permission::Granted, after: Duration::from_millis(50) };
    let cameras = Cameras::of(FakeBackend::new(asks));
    assert_eq!(cameras.open(None, SIZE).err(), Some(Error::Denied));
    let end = Instant::now() + Duration::from_secs(5);
    while cameras.open(None, SIZE).is_err() {
        assert!(Instant::now() < end, "the answer does not count");
        std::thread::sleep(Duration::from_millis(20));
    }
}
