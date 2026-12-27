//! T463: with fewer bits a picture gets smaller, and large again when there are enough; whoever sees it can go on at
//! each change.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_video::{Decoder, Encoder, Frame};

/// Something that moves, 320 by 240.
fn picture(number: usize) -> Frame {
    let mut i420: Vec<u8> = (0..320 * 240).map(|n| ((n % 320 * 3 + n / 320 * 2 + number * 7) % 200) as u8 + 20).collect();
    i420.resize(320 * 240 * 3 / 2, 128);
    Frame::new(320, 240, i420).unwrap()
}

struct Shown {
    encoder: Encoder,
    decoder: Decoder,
    number: usize,
}

impl Shown {
    /// Four seconds with so many bits. Returns the width it is seen at, the bits a second it took and the keyframes.
    fn with(&mut self, bits: u32) -> (u32, usize, usize) {
        self.encoder.set_bits(bits);
        let (mut width, mut bytes, mut keyframes) = (0, 0, 0);
        for n in 0..60 {
            self.number += 1;
            let Some(encoded) = self.encoder.encode(&picture(self.number), false) else { continue };
            keyframes += usize::from(encoded.keyframe);
            // The first second makes up for what the size costs.
            bytes += if n < 15 { 0 } else { encoded.data.len() };
            let seen = self.decoder.decode(&encoded.data).unwrap().unwrap();
            assert!((seen.width * 3).abs_diff(seen.height * 4) < 10, "{} by {}", seen.width, seen.height);
            width = seen.width;
        }
        (width, bytes * 8 / 3, keyframes)
    }
}

#[test]
fn a_picture_fits_the_bits_there_are() {
    let mut shown = Shown { encoder: Encoder::new(15, 150_000), decoder: Decoder::default(), number: 0 };
    let (full, _, _) = shown.with(150_000);
    assert_eq!(full, 320);
    let (same, bits, _) = shown.with(75_000);
    assert!(same == full && bits < 105_000, "{same} {bits}");
    let (small, bits, keyframes) = shown.with(30_000);
    assert!(small < full && keyframes == 1, "{small} {keyframes}");
    assert!(bits < 45_000, "{bits}");
    let (smallest, bits, _) = shown.with(10_000);
    assert!(smallest < small && smallest > 75, "{smallest}");
    assert!(bits < 25_000, "{bits}");
    assert_eq!(shown.with(150_000).0, full);
}

#[test]
fn it_does_not_change_all_the_time() {
    let mut shown = Shown { encoder: Encoder::new(15, 150_000), decoder: Decoder::default(), number: 0 };
    // As many as are just enough for the full size, and just not.
    let mut just = 150_000;
    while shown.with(just).0 == 320 {
        just -= 10_000;
    }
    let keyframes: usize = (0..6).map(|n| shown.with(just + n % 2 * 10_000).2).sum();
    assert_eq!(keyframes, 0);
}
