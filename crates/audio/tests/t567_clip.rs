//! T567: a voice message as a file. What was said comes back with its length and its sound; a file from the network can
//! claim anything without a panic, and is never heard for longer than the sound that is in it.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::time::Duration;

use crewcraft_audio::{Clip, ClipWriter, EncoderSettings, Error, FRAME_SAMPLES, SAMPLE_RATE, VoiceEncoder};

fn tone(hz: f32, frame: usize) -> Vec<f32> {
    let at = |i: usize| (frame * FRAME_SAMPLES + i) as f32 / SAMPLE_RATE as f32;
    (0..FRAME_SAMPLES).map(|i| 0.3 * (std::f32::consts::TAU * hz * at(i)).sin()).collect()
}

fn recorded(frames: usize) -> Vec<u8> {
    let mut clip = ClipWriter::new().unwrap();
    (0..frames).for_each(|frame| clip.push(&tone(440.0, frame)).unwrap());
    assert_eq!(clip.length(), Duration::from_millis(20 * frames as u64));
    clip.finish().unwrap()
}

fn loudness(sound: &[f32]) -> f32 {
    (sound.iter().map(|sample| sample * sample).sum::<f32>() / sound.len() as f32).sqrt()
}

/// How often the sound goes from below to above nothing, in a second.
fn pitch(sound: &[f32]) -> f32 {
    let rises = sound.windows(2).filter(|pair| pair[0] < 0.0 && pair[1] >= 0.0).count();
    rises as f32 * SAMPLE_RATE as f32 / sound.len() as f32
}

/// A page of the stream `serial`, with its checksum.
fn page(flags: u8, position: u64, serial: u32, number: u32, segments: &[u8], body: &[u8]) -> Vec<u8> {
    let mut page = b"OggS\0".to_vec();
    page.push(flags);
    page.extend(position.to_le_bytes());
    page.extend(serial.to_le_bytes());
    page.extend(number.to_le_bytes());
    page.extend([0; 4]);
    page.push(segments.len() as u8);
    page.extend(segments);
    page.extend(body);
    let mut sum = 0u32;
    for byte in &page {
        for bit in (0..8).rev() {
            let carry = (sum >> 31) ^ (u32::from(*byte) >> bit & 1);
            sum <<= 1;
            if carry == 1 {
                sum ^= 0x04c1_1db7;
            }
        }
    }
    page[22..26].copy_from_slice(&sum.to_le_bytes());
    page
}

fn heads(channels: u8, family: u8) -> Vec<u8> {
    let mut head = b"OpusHead\x01".to_vec();
    head.extend([channels, 0x38, 0x01, 0x80, 0xbb, 0, 0, 0, 0, family]);
    let mut file = page(2, 0, 9, 0, &[head.len() as u8], &head);
    file.extend(page(0, 0, 9, 1, &[16], b"OpusTags\0\0\0\0\0\0\0\0"));
    file
}

#[test]
fn what_was_said_comes_back_as_long_and_as_loud() {
    // Longer than a page, and not a whole number of them.
    let file = recorded(130);
    let mut clip = Clip::open(file.clone()).unwrap();
    assert_eq!(clip.length(), Duration::from_millis(2600));
    let sound: Vec<f32> = clip.by_ref().flatten().collect();
    assert_eq!(sound.len(), 130 * FRAME_SAMPLES);
    assert_eq!(clip.at(), clip.length());
    let middle = &sound[SAMPLE_RATE as usize / 2..2 * SAMPLE_RATE as usize];
    assert!((pitch(middle) - 440.0).abs() < 5.0, "{}", pitch(middle));
    let said = loudness(&tone(440.0, 0));
    assert!((loudness(middle) / said - 1.0).abs() < 0.2, "{} for {said}", loudness(middle));
    // The end is there too, not cut off by what the encoder holds back.
    assert!(loudness(&sound[sound.len() - FRAME_SAMPLES / 2..]) > said / 2.0);
    // Small enough to send, and it says only which program made it.
    assert!(file.len() < 130 * 160, "{}", file.len());
}

#[test]
fn a_file_from_another_program_plays_too() {
    let mut encoder = VoiceEncoder::new(EncoderSettings { bitrate: 128_000, ..EncoderSettings::default() }).unwrap();
    let packets: Vec<Vec<u8>> = (0..40).map(|frame| encoder.encode_f32(&tone(440.0, frame)).unwrap()).collect();
    assert!(packets.iter().any(|packet| packet.len() > 255), "one goes over the end of a page");
    let mut file = heads(1, 0);
    let mut number = 2;
    for (at, packet) in packets.iter().enumerate() {
        // Another stream in the same file is passed over, and its end is not the end of the sound.
        file.extend(page(6, 0, 77, 0, &[3], b"vid"));
        // Every packet begins in one page and ends in the next.
        if packet.len() > 255 {
            file.extend(page(0, u64::MAX, 9, number, &[255], &packet[..255]));
            let rest = &packet[255..];
            let mut segments = vec![255u8; rest.len() / 255];
            segments.push((rest.len() % 255) as u8);
            file.extend(page(1, (at as u64 + 1) * 960, 9, number + 1, &segments, rest));
            number += 2;
        } else {
            file.extend(page(0, (at as u64 + 1) * 960, 9, number, &[packet.len() as u8], packet));
            number += 1;
        }
    }
    // What comes after its end does not belong to it.
    file.extend(page(4, 40 * 960, 9, number, &[0], b""));
    file.extend(page(0, 80 * 960, 9, number + 1, &[3], &[0xf8, 0xff, 0xfe]));
    let sound: Vec<f32> = Clip::open(file).unwrap().flatten().collect();
    assert_eq!(sound.len(), 40 * 960 - 312);
    assert!((pitch(&sound[9600..]) - 440.0).abs() < 5.0);
}

#[test]
fn what_is_no_such_file_is_refused() {
    let sound = page(4, 9600, 9, 2, &[3], &[0xf8, 0xff, 0xfe]);
    let made = |head: Vec<u8>| [head, sound.clone()].concat();
    assert!(Clip::open(made(heads(2, 0))).is_ok());
    let mut untitled = heads(1, 0);
    untitled.truncate(28 + 19);
    let bad = [
        // Its second packet is sound already.
        [untitled, sound.clone(), sound.clone()].concat(),
        Vec::new(),
        b"RIFF of something else".to_vec(),
        // No sound in it, more channels than two, and an order of channels that is not known.
        heads(1, 0),
        made(heads(0, 0)),
        made(heads(6, 1)),
        made(heads(2, 255)),
        // Only sound, without its beginning.
        sound.clone(),
    ];
    for file in bad {
        assert_eq!(Clip::open(file).err(), Some(Error::NotAClip));
    }
}

#[test]
fn a_file_is_never_heard_for_longer_than_it_has_sound() {
    // It claims to be as long as a number can say, with one packet of 20 ms in it.
    for position in [u64::MAX - 1, u64::MAX / 2, 1 << 40] {
        let file = [heads(1, 0), page(4, position, 9, 2, &[3], &[0xf8, 0xff, 0xfe])].concat();
        let clip = Clip::open(file).unwrap();
        assert!(clip.length() <= Duration::from_millis(20));
        assert!(clip.flatten().count() <= FRAME_SAMPLES);
    }
    // Packets that claim 48 frames of 60 ms, and packets without a byte.
    let file = [heads(1, 0), page(4, 1 << 40, 9, 2, &[2, 0, 2, 0], &[0x1b, 0x30, 0x1b, 0x30])].concat();
    if let Ok(clip) = Clip::open(file) {
        assert!(clip.length() <= Duration::from_millis(240));
        assert!(clip.flatten().count() <= SAMPLE_RATE as usize / 4);
    }
}

#[test]
fn a_damaged_file_does_not_stop_the_app() {
    let file = recorded(60);
    let whole = Clip::open(file.clone()).unwrap().length();
    let hear = |file: Vec<u8>| {
        if let Ok(clip) = Clip::open(file) {
            assert!(clip.length() <= whole);
            clip.for_each(drop);
        }
    };
    (0..file.len()).step_by(7).for_each(|end| hear(file[..end].to_vec()));
    for at in (0..file.len()).step_by(3) {
        let mut file = file.clone();
        file[at] ^= 0x41;
        hear(file);
    }
    // Damaged before the checksum was made: every kind of nonsense gets as far as the decoder.
    let mut seed = 7u32;
    let mut random = || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed
    };
    for _ in 0..400 {
        let body: Vec<u8> = (0..random() % 400).map(|_| random() as u8).collect();
        let mut segments: Vec<u8> = Vec::new();
        let mut left = body.len();
        while left > 0 {
            let segment = (random() as usize % 256).min(left);
            segments.push(segment as u8);
            left -= segment;
            if segments.len() == 255 {
                break;
            }
        }
        let used: usize = segments.iter().map(|segment| usize::from(*segment)).sum();
        let file = [heads(1 + (random() % 2) as u8, 0), page(random() as u8 & 5, u64::from(random()), 9, 2, &segments, &body[..used])].concat();
        if let Ok(clip) = Clip::open(file) {
            let length = clip.length();
            let heard = clip.flatten().count() as u64;
            assert!(heard * 1000 / u64::from(SAMPLE_RATE) <= length.as_millis() as u64 + 1);
        }
    }
}
