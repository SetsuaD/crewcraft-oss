//! T463: a call over connections that do not carry its pictures. The real media server and the app's sessions, over a
//! network in memory: each way has its width and a buffer in which packets wait, as in a router at home, and what does not
//! fit in it is lost. The pictures get smaller until they fit, and the voice stays quick and whole.
#![allow(clippy::unwrap_used, clippy::panic)]

mod net;

use std::time::Duration;

use crewcraft_call_media::Picture;
use net::{DELAY, Net, WIDE};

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

/// What the connection says of the voices it carried (T580).
#[test]
fn what_is_lost_shows_on_the_side_that_loses_it() {
    let mut net = Net::call(2);
    net.run(5);
    net.people.iter_mut().for_each(|person| {
        person.media.take_carried();
    });
    net.run(10);
    for person in &mut net.people {
        let carried = person.media.take_carried();
        // Ten seconds of one voice.
        assert!(carried.played > 400 && carried.missing <= 5, "{carried:?}");
        assert!(carried.sent_lost.is_some_and(|lost| lost < 0.01), "{carried:?}");
        assert!(carried.round_trip.is_some_and(|took| took >= DELAY && took < DELAY * 10), "{carried:?}");
        let again = person.media.take_carried();
        assert_eq!((again.played, again.missing, again.sent_lost, again.round_trip), (0, 0, None, None), "taken once");
    }

    // A third of what Ana sends does not arrive: she is told, and Bob hears it. What he sends is whole.
    net.people[0].up.loses = 330;
    net.run(3);
    net.people.iter_mut().for_each(|person| {
        person.media.take_carried();
    });
    net.run(10);
    let [ana, bob] = [0, 1].map(|who| net.people[who].media.take_carried());
    assert!(ana.sent_lost.is_some_and(|lost| (0.2..0.5).contains(&lost)) && ana.missing * 20 < ana.played, "{ana:?}");
    assert!(bob.missing * 20 > bob.played && bob.sent_lost.is_some_and(|lost| lost < 0.05), "{bob:?}");
}
