//! T461: the cameras of a phone. It has several on a side; one of each side is offered, the one that faces the person
//! first. A camera waits while another app is in front, and a picture that stands upright is as large as one that lies.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::time::{Duration, Instant};

use crewcraft_video::{Camera, Cameras, Error, Size};
use kessel_video::fake::{FakeBackend, FakeConfig};
use kessel_video::{CameraInfo, CaptureMode, Facing, Interruption, PixelFormat, SourceEvent};

const SIZE: Size = Size { width: 640, height: 480, fps: 15 };

fn camera(id: &str, facing: Facing, (width, height): (u32, u32)) -> CameraInfo {
    let mut camera = CameraInfo::new(id, "camera2 0", facing, id == "0");
    camera.modes = vec![CaptureMode::new(width, height, 30, PixelFormat::I420)];
    camera
}

/// As Android lists them: the main one on the back is the system's.
fn phone(change: impl FnOnce(&mut FakeConfig)) -> FakeConfig {
    let mut config = FakeConfig::default();
    let lying = (640, 480);
    config.cameras = vec![camera("0", Facing::Back, lying), camera("1", Facing::Front, lying), camera("2", Facing::Back, lying)];
    change(&mut config);
    config
}

fn until(camera: &mut Camera, what: &str, want: impl Fn(&mut Camera) -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    while !want(camera) {
        assert!(Instant::now() < end, "never: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn one_camera_of_each_side_is_offered() {
    let cameras = Cameras::of_a_phone(FakeBackend::new(phone(|_| {})));
    let list = cameras.list().unwrap();
    assert_eq!(list.iter().map(|camera| camera.id.as_str()).collect::<Vec<_>>(), ["1", "0"]);
    assert_ne!(list[0].name, list[1].name, "the phone calls them all alike");

    assert!(!cameras.open(None, SIZE).unwrap().away(), "a call begins with the person's face");
    assert_eq!(cameras.other(false), Some(list[1].clone()));
    assert!(cameras.open(Some(&list[1].id), SIZE).unwrap().away());
    assert_eq!(cameras.other(true), Some(list[0].clone()));
    assert_eq!(cameras.open(Some("9"), SIZE).err(), Some(Error::NoCamera));

    let one = Cameras::of_a_phone(FakeBackend::new(phone(|config| config.cameras.truncate(1))));
    assert!(one.open(None, SIZE).unwrap().away() && one.other(true).is_none());
    // On a computer all of them are, and none is another's other side.
    let computer = Cameras::of(FakeBackend::new(phone(|_| {})));
    assert!(computer.list().unwrap().len() == 3 && computer.other(false).is_none());
}

#[test]
fn a_camera_waits_while_another_app_is_in_front() {
    let events = vec![
        (Duration::from_millis(200), SourceEvent::Interrupted(Interruption::Background)),
        (Duration::from_millis(600), SourceEvent::Interrupted(Interruption::InUseByAnother)),
        (Duration::from_millis(1_000), SourceEvent::Resumed),
    ];
    let cameras = Cameras::of_a_phone(FakeBackend::new(phone(|config| config.source_events = events)));
    let mut camera = cameras.open(None, SIZE).unwrap();
    let looked = |want: fn(Option<Error>) -> bool| {
        move |camera: &mut Camera| {
            let _ = camera.frame();
            want(camera.waits())
        }
    };
    until(&mut camera, "behind", looked(|why| matches!(why, Some(Error::Other(_)))));
    until(&mut camera, "taken by another app", looked(|why| why == Some(Error::Busy)));
    until(&mut camera, "back", looked(|why| why.is_none()));
    assert!(!camera.lost());
}

#[test]
fn an_upright_picture_is_as_large() {
    assert_eq!(SIZE.fitted(1_280, 960), (640, 480));
    assert_eq!(SIZE.fitted(960, 1_280), (480, 640));
    assert_eq!(SIZE.fitted(320, 200), (320, 200));
    let (width, height) = SIZE.fitted(719, 1_281);
    assert!(width <= 480 && height <= 640 && width % 2 == 0 && height % 2 == 0, "{width} by {height}");
}
