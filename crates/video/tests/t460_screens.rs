//! T460: screens and windows to share. They are listed, or the system asks the person; one that is opened gives pictures
//! no larger than asked for, in their own shape; and it says why it is over. The screens are kessel-video's scripted ones.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use crewcraft_video::{Cameras, End, Error, Frame, Offer, Screen, Size};
use kessel_video::fake::{FakeBackend, FakeConfig, FakePermission, FakePick};
use kessel_video::{EndReason, SourceEvent};

const SIZE: Size = Size { width: 640, height: 360, fps: 30 };

fn cameras(change: impl FnOnce(&mut FakeConfig)) -> Cameras {
    let mut config = FakeConfig::default();
    change(&mut config);
    Cameras::of(FakeBackend::new(config))
}

fn take(screen: &mut Screen) -> Option<Frame> {
    let end = Instant::now() + Duration::from_secs(5);
    while Instant::now() < end && screen.ended().is_none() {
        if let Some(frame) = screen.frame() {
            return Some(frame);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    None
}

#[test]
fn a_screen_and_a_window_are_listed_and_open() {
    let cameras = cameras(|_| {});
    let list = cameras.list_screens().unwrap();
    assert_eq!(list.iter().map(|source| source.window).collect::<Vec<_>>(), [false, true], "{list:?}");
    assert!(list.iter().all(|source| !source.name.is_empty()));
    for source in &list {
        let mut screen = cameras.open_screen(Some(&source.id), SIZE, &|| false).unwrap().unwrap();
        let (width, height) = take(&mut screen).unwrap().size();
        assert!(width <= SIZE.width && height <= SIZE.height && (width == SIZE.width || height == SIZE.height), "{width} by {height}");
        // The scripted window is 800 by 600, the screen wide.
        assert_eq!(width * 3 == height * 4, source.window, "{width} by {height}");
        assert_eq!(screen.ended(), None);
    }
    assert!(cameras.open_screen(Some("another"), SIZE, &|| false).is_err());
}

#[test]
fn the_system_asks_the_person() {
    let cameras_with = |pick| cameras(|config| config.pick = pick);
    let chosen = cameras_with(FakePick::Choose("fake:window:1".into()));
    assert!(take(&mut chosen.open_screen(None, SIZE, &|| false).unwrap().unwrap()).is_some());
    assert!(cameras_with(FakePick::Cancel).open_screen(None, SIZE, &|| false).unwrap().is_none(), "nothing was chosen");
}

#[test]
fn what_ends_a_share_is_told_apart() {
    let ends = [
        (EndReason::UserStopped, End::Stopped),
        (EndReason::SourceClosed, End::Gone),
        (EndReason::DeviceLost, End::Gone),
        (EndReason::Revoked, End::Denied),
    ];
    for (why, end) in ends {
        let cameras = cameras(|config| config.source_events = vec![(Duration::from_millis(200), SourceEvent::Ended(why))]);
        let id = cameras.list_screens().unwrap().remove(0).id;
        let mut screen = cameras.open_screen(Some(&id), SIZE, &|| false).unwrap().unwrap();
        while take(&mut screen).is_some() {}
        assert_eq!(screen.ended(), Some(end), "{why:?}");
    }
}

#[test]
fn a_person_who_said_no_is_not_shown() {
    let denied = cameras(|config| config.screen_permission = FakePermission::Denied);
    assert_eq!(denied.list_screens().err(), Some(Error::Denied));
    assert_eq!(denied.open_screen(Some("fake:display:0"), SIZE, &|| false).err(), Some(Error::Denied));
    // A system with a dialog of its own is not asked for the list.
    let offer = cameras(|_| {}).screens(true).unwrap();
    assert!(cfg!(windows) || offer == Offer::SystemPicks, "{offer:?}");
    let tries = AtomicU32::new(0);
    let given_up = || tries.fetch_add(1, Ordering::SeqCst) > 0;
    let _ = denied.open_screen(None, SIZE, &given_up);
}
