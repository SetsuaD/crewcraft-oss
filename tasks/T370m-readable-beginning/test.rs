//! T370m: a browser finds a keyframe in the encrypted pictures of a call, by looking where it looks in any VP8 frame
//! (RFC 7741 section 4.3), and nothing else of them can be read or changed on the way.
#![allow(clippy::unwrap_used)]

use crewcraft_call_crypto::{Picture, PictureKeys, PictureSender, SUITE, Sealed, Shown};
use crewcraft_sframe::{Key, Sender};

const BASE: &[u8] = &[7; 32];

/// A VP8 frame: a keyframe of 640 by 480, or one that builds on the one before.
fn vp8(key: bool, rest: u8) -> Vec<u8> {
    let begins: &[u8] = if key { &[0x50, 0x42, 0x01, 0x9d, 0x01, 0x2a, 0x80, 0x02, 0xe0, 0x01] } else { &[0x31, 0x02, 0x00] };
    [begins, &[rest; 40]].concat()
}

/// What a browser makes of the start of a frame: the size of a keyframe, or `None` for another frame.
fn browser_reads(frame: &[u8]) -> Option<(u16, u16)> {
    let size = |at: usize| u16::from_le_bytes([frame[at], frame[at + 1]]) & 0x3fff;
    (frame[0] & 1 == 0).then(|| (size(6), size(8)))
}

#[test]
fn a_browser_finds_the_keyframes_whatever_the_count_is() {
    let (mut sender, keys) = (PictureSender::new(Picture::Camera, 1, BASE).unwrap(), PictureKeys::new(1, BASE).unwrap());
    // The count in SFrame's header has another length, and with it another first byte, from 8 and from 256 on.
    for n in 0..300_u32 {
        let frame = vp8(n % 7 == 0, n as u8);
        let sealed = sender.seal(&frame).unwrap();
        assert_eq!(browser_reads(&sealed), (n % 7 == 0).then_some((640, 480)), "frame {n}");
        let read = Sealed::read(&sealed).unwrap();
        assert_eq!((read.kid(), read.count()), (1, u64::from(n)));
        assert_eq!(keys.open(&read), Some((Picture::Camera, Shown::Frame(frame))));
    }
    // A mark is no frame of the picture: nothing is missing without it.
    let mark = sender.mark().unwrap();
    assert_eq!((browser_reads(&mark), keys.open(&Sealed::read(&mark).unwrap())), (None, Some((Picture::Camera, Shown::Mark))));
    let end = sender.seal(&[]).unwrap();
    assert_eq!((browser_reads(&end), Sealed::read(&end).unwrap().count()), (None, 300));
    assert_eq!(keys.open(&Sealed::read(&end).unwrap()), Some((Picture::Camera, Shown::End)));
}

#[test]
fn what_can_be_read_cannot_be_changed() {
    let keys = PictureKeys::new(1, BASE).unwrap();
    let frame = vp8(true, 9);
    let sealed = PictureSender::new(Picture::Screen, 1, BASE).unwrap().seal(&frame).unwrap();
    assert_eq!(keys.open(&Sealed::read(&sealed).unwrap()), Some((Picture::Screen, Shown::Frame(frame.clone()))));
    assert!(!sealed.windows(8).any(|part| part == [9; 8]), "the picture itself is encrypted");
    for at in 0..sealed.len() {
        let mut changed = sealed.clone();
        changed[at] ^= 1;
        assert_eq!(Sealed::read(&changed).and_then(|read| keys.open(&read)), None, "byte {at}");
    }
    for cut in 0..sealed.len() {
        assert_eq!(Sealed::read(&sealed[..cut]).and_then(|read| keys.open(&read)), None, "cut at {cut}");
    }
    assert_eq!(PictureKeys::new(1, &[8; 32]).unwrap().open(&Sealed::read(&sealed).unwrap()), None);
}

#[test]
fn a_voice_is_never_taken_for_a_picture() {
    for kid in [1, 7, 8, 300] {
        let mut voice = Sender::new(Key::new(SUITE, kid, BASE).unwrap());
        assert!((0..300).all(|_| Sealed::read(&voice.encrypt(&[], &[1, 2, 3]).unwrap()).is_none()), "key {kid}");
    }
}
