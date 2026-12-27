//! T464: a new page on a shared screen. The old one was there for a while and got as fine as it can; the new one starts
//! anew, and so is a good deal smaller. Somebody who writes, or a film on the screen, is no new page.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::time::Duration;

use crewcraft_video::{Encoded, Encoder, Frame};

const WIDTH: usize = 640;
const HEIGHT: usize = 480;

/// Lines of something like small writing, of which the first `written` are there.
fn page(number: usize, written: usize) -> Frame {
    let mut i420 = vec![235; WIDTH * HEIGHT];
    let mut random = 0x1405_7b7e_f767_814f_u64 ^ number as u64;
    for (y, x) in (0..HEIGHT / 2).flat_map(|y| (0..WIDTH / 2).map(move |x| (y, x))) {
        random ^= random << 13;
        random ^= random >> 7;
        random ^= random << 17;
        if y % 12 < 8 && x % 5 < 4 && random % 5 < 2 && y / 12 < written {
            i420[y * 2 * WIDTH + x * 2] = 30;
            i420[y * 2 * WIDTH + x * 2 + 1] = 30;
        }
    }
    i420.resize(WIDTH * HEIGHT * 3 / 2, 128);
    Frame::new(WIDTH as u32, HEIGHT as u32, i420).unwrap()
}

/// `frame` as it is sent: what the encoder leaves out at first comes later.
fn sent(encoder: &mut Encoder, frame: &Frame) -> Encoded {
    (0..100).find_map(|_| encoder.encode(frame, false)).unwrap()
}

/// The first page, and then it stays for longer than a second.
fn stayed(mut encoder: Encoder) -> Encoder {
    assert!(sent(&mut encoder, &page(1, 20)).keyframe);
    for _ in 0..40 {
        encoder.encode(&page(1, 20), false);
        std::thread::sleep(Duration::from_millis(30));
    }
    encoder
}

#[test]
fn a_new_page_starts_anew() {
    let (mut screen, mut plain) = (stayed(Encoder::of_a_screen(8, 400_000)), stayed(Encoder::new(8, 400_000)));
    let (new, fine) = (sent(&mut screen, &page(2, 20)), sent(&mut plain, &page(2, 20)));
    assert!(new.keyframe && !fine.keyframe);
    assert!(new.data.len() * 3 < fine.data.len() * 2, "{} and {} bytes", new.data.len(), fine.data.len());
    // A film: every picture is another, and none before it stayed.
    assert!((3..10).all(|number| !sent(&mut screen, &page(number, 20)).keyframe));
}

#[test]
fn writing_a_line_is_no_new_page() {
    let mut screen = stayed(Encoder::of_a_screen(8, 400_000));
    assert!(!sent(&mut screen, &page(1, 19)).keyframe);
}
