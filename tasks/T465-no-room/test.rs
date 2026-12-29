//! T465: somebody whose connection has no room for a picture is told so, instead of seeing nothing.
#![allow(clippy::unwrap_used, clippy::panic)]

mod net;

use std::time::Duration;

use crewcraft_call_media::Picture;
use net::{Net, PEOPLE, WIDE};

#[test]
fn who_cannot_take_a_picture_is_told() {
    let mut net = Net::call(3);
    net.people[1].down.bits = 250_000;
    let ana = |picture| (PEOPLE[0].to_owned(), picture);
    // The screen is there before anything is known of the connection, and the camera comes later.
    net.show(0, Picture::Screen);
    net.run(12);
    assert!(net.people[1].no_room.contains(&ana(Picture::Screen)));
    net.show(0, Picture::Camera);
    net.run(8);
    assert!(net.people[1].no_room.contains(&ana(Picture::Screen)), "{:?}", net.people[1].no_room);
    assert!(net.people[2].no_room.is_empty(), "only those it is true of");
    let down = &net.people[1].down;
    assert!(down.voices_lost <= 5 && down.waited < Duration::from_millis(500), "{} lost, waited {:?}", down.voices_lost, down.waited);

    // What is not shown any more is not missing either.
    net.people[0].shows.clear();
    net.run(6);
    assert!(net.people[1].no_room.is_empty(), "{:?}", net.people[1].no_room);
}

#[test]
fn it_is_over_when_there_is_room() {
    let mut net = Net::call(3);
    net.people[1].down.bits = 250_000;
    net.show(0, Picture::Screen);
    net.run(12);
    assert!(!net.people[1].no_room.is_empty());
    net.people[1].down.bits = WIDE;
    net.run(45);
    net.run(5);
    assert!(net.people[1].no_room.is_empty() && net.saw(1, 0, Picture::Screen, 5).1 > 30);
}

#[test]
fn a_wide_connection_never_hears_of_it() {
    let mut net = Net::call(2);
    net.people[1].down.loses = 30;
    net.show(0, Picture::Screen);
    net.run(15);
    // One whose decoder fails all the time sees nothing either, but frames come.
    for _ in 0..60 {
        net.people[1].media.broken(PEOPLE[0], Picture::Screen);
        (0..40).for_each(|_| net.step());
    }
    assert_eq!(net.people[1].told, 0);
}
