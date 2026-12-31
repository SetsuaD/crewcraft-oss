//! T370m: what is said and shown in a browser, encrypted frame by frame. The keys are those the call has; the frames are
//! made up. Whatever goes to a decoder it can decode: a keyframe, or the frame right after the one before.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeMap;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use crewcraft_call_crypto::{Picture, PictureSender};
use crewcraft_guest_web::frames::{Frames, Kind, Opened, Seen};
use crewcraft_guest_web::visit::Keys;

const KEY: &[u8] = &[0; 12];
const NEXT: &[u8] = &[1; 12];

fn key(person: &str, kid: u64) -> String {
    URL_SAFE_NO_PAD.encode(format!("{person} {kid:032}"))
}

/// What `me` has when each of `others` sends under the key id by their name.
fn with(me: (&str, u64), others: &[(&str, u64)]) -> Keys {
    let others = others.iter().map(|(name, kid)| ((*name).to_owned(), BTreeMap::from([(*kid, key(name, *kid))])));
    Keys { mine: Some((me.1, key(me.0, me.1))), others: others.collect() }
}

fn person(me: (&str, u64), others: &[(&str, u64)]) -> Frames {
    let mut frames = Frames::default();
    assert!(frames.set(&with(me, others)), "a key that is new");
    frames
}

fn shows(section: u32, person: &str, kind: Kind) -> Option<Seen> {
    Some(Seen::Shows { section, person: person.into(), kind })
}

#[test]
fn a_voice_is_heard_once_by_whoever_has_its_key() {
    assert_eq!(Frames::default().seal(Kind::Voice, b"hello"), None, "nothing goes out without a key");
    // Everybody counts their keys from 1.
    let mut ana = person(("ana", 1), &[("bo", 1), ("cy", 1)]);
    let mut bo = person(("bo", 1), &[("ana", 1)]);
    let mut stranger = person(("dee", 1), &[]);
    let said: Vec<Vec<u8>> = (0..200_u8).map(|n| bo.seal(Kind::Voice, &[n]).unwrap()).collect();
    assert!(!said[7].windows(2).any(|two| two == [7, 7]));
    assert_eq!(ana.hear(&said[1]), Some(("bo", vec![1])));
    assert_eq!(ana.hear(&said[0]), Some(("bo", vec![0])), "one that comes late is still of use");
    assert_eq!(ana.hear(&said[1]), None, "but none is heard twice");
    assert_eq!(ana.hear(&said[199]), Some(("bo", vec![199])));
    assert_eq!(ana.hear(&said[2]), None, "nor after a long time");
    assert_eq!(stranger.hear(&said[3]), None);
    // The keys again, as each news brings them, change nothing.
    assert!(!ana.set(&with(("ana", 1), &[("bo", 1)])));
    assert_eq!(ana.hear(&said[199]), None);
    assert!(ana.set(&with(("ana", 2), &[])), "a new key of their own");
    assert_eq!(ana.hear(&said[198]), None, "whoever left is not heard");
}

#[test]
fn a_picture_starts_with_a_keyframe_and_again_after_a_gap() {
    let mut ana = person(("ana", 1), &[("bo", 1)]);
    let mut bo = person(("bo", 1), &[]);
    let mut frame = |bytes: &[u8]| bo.seal(Kind::Camera, bytes).unwrap();
    let nothing = |keyframe| Opened { frame: None, seen: None, keyframe };
    assert_eq!(ana.look(3, &frame(NEXT), 0.0), nothing(true));
    assert_eq!(ana.look(3, &frame(NEXT), 100.0), nothing(false), "one request is on its way");
    assert_eq!(ana.look(3, &frame(NEXT), 700.0), nothing(true));
    let first = frame(KEY);
    assert_eq!(ana.look(3, &first, 800.0), Opened { frame: Some(KEY.into()), seen: shows(3, "bo", Kind::Camera), keyframe: false });
    assert_eq!(ana.look(3, &frame(NEXT), 900.0), Opened { frame: Some(NEXT.into()), ..Opened::default() });
    assert_eq!(ana.look(3, &first, 950.0), nothing(false), "repeated");
    let _lost = frame(NEXT);
    assert_eq!(ana.look(3, &frame(NEXT), 2_000.0), nothing(true));
    assert_eq!(ana.look(3, &frame(KEY), 2_100.0).frame.as_deref(), Some(KEY), "it goes on, and was there all the time");
    assert_eq!(ana.look(3, &frame(&[]), 2_200.0).seen, Some(Seen::Gone { section: 3 }));
    assert_eq!(ana.look(3, &frame(KEY), 9_000.0).seen, shows(3, "bo", Kind::Camera), "turned on again");
    assert_eq!(ana.over(13_000.0), []);
    assert_eq!(ana.over(15_000.0), [Seen::Gone { section: 3 }], "nothing came for long");
}

#[test]
fn a_section_shows_whoever_it_carries() {
    let mut ana = person(("ana", 1), &[("bo", 1), ("cy", 1)]);
    let (mut bo, mut cy) = (person(("bo", 1), &[]), person(("cy", 1), &[]));
    let first = bo.seal(Kind::Camera, KEY).unwrap();
    assert_eq!(ana.look(0, &first, 0.0).seen, shows(0, "bo", Kind::Camera));
    assert_eq!(ana.look(0, &cy.seal(Kind::Camera, NEXT).unwrap(), 10.0), Opened { keyframe: true, ..Opened::default() });
    assert_eq!(ana.look(0, &cy.seal(Kind::Camera, KEY).unwrap(), 20.0).seen, shows(0, "cy", Kind::Camera));
    assert_eq!(ana.look(1, &cy.seal(Kind::Screen, KEY).unwrap(), 30.0).seen, shows(1, "cy", Kind::Screen));
    assert_eq!(ana.look(2, &first, 40.0), Opened::default(), "an old frame shows nothing in another section either");
    // Bo has a new key: their picture stays, and goes on with its next keyframe.
    assert_eq!(ana.look(2, &bo.seal(Kind::Camera, KEY).unwrap(), 50.0).seen, shows(2, "bo", Kind::Camera));
    ana.set(&with(("ana", 1), &[("bo", 2), ("cy", 1)]));
    bo.set(&with(("bo", 2), &[]));
    assert!(ana.look(2, &bo.seal(Kind::Camera, NEXT).unwrap(), 60.0).keyframe);
    assert_eq!(ana.look(2, &bo.seal(Kind::Camera, KEY).unwrap(), 70.0), Opened { frame: Some(KEY.into()), ..Opened::default() });
}

/// The apps mark a picture each second, and the media server lets through only the marks where it has no room.
#[test]
fn a_picture_without_room_is_named_after_a_while() {
    let mut ana = person(("ana", 1), &[("bo", 1)]);
    let mut bo = PictureSender::new(Picture::Screen, 1, &URL_SAFE_NO_PAD.decode(key("bo", 1)).unwrap()).unwrap();
    let mut seen = Vec::new();
    for second in 0..5 {
        let marked = ana.look(1, &bo.mark().unwrap(), f64::from(second) * 1_000.0);
        assert!(second > 0 || marked.seen.is_none(), "the picture may be about to come");
        seen.extend(marked.seen);
    }
    assert_eq!(seen, [Seen::NoRoom { section: 1, person: "bo".into(), kind: Kind::Screen }]);
    assert_eq!(ana.look(1, &bo.seal(KEY).unwrap(), 5_000.0).seen, shows(1, "bo", Kind::Screen), "there is room");
}
