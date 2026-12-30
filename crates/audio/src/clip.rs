//! A voice message as a file (task T567): Opus in Ogg (RFC 7845 in RFC 3533), which other players open too.
//!
//! [`ClipWriter`] takes 20 ms frames and gives the file's bytes. It says nothing about who recorded it, where or when.
//! [`Clip`] plays any Ogg Opus file with one or two channels back as 48 kHz mono, a packet at a time, so that a small file
//! which claims hours of silence costs nothing. A file is read from the network: what is wrong in it ends it early or is an
//! [`Error`], never a panic.

use std::time::Duration;

use crate::{EncoderSettings, Error, FRAME_SAMPLES, MAX_PACKET_BYTES, SAMPLE_RATE, VoiceDecoder, VoiceEncoder};

/// What the encoder puts before the first sample: Opus' own delay at 48 kHz.
const PRE_SKIP: u16 = 312;
/// Packets in one page: a second of sound.
const PACKETS_A_PAGE: usize = 50;
/// Bit rate of a voice message.
const BITRATE: u32 = 24_000;
/// The bytes of a page before its table of segments.
const HEADER: usize = 27;
const CONTINUES: u8 = 1;
const BEGINS: u8 = 2;
const ENDS: u8 = 4;

/// Codes a voice message as it is spoken.
pub struct ClipWriter {
    encoder: VoiceEncoder,
    file: Vec<u8>,
    pages: u32,
    /// The packets of the page being filled.
    waiting: Vec<Vec<u8>>,
    /// Frames coded, and samples of them that were spoken.
    frames: u64,
}

impl ClipWriter {
    pub fn new() -> Result<Self, Error> {
        let settings = EncoderSettings { bitrate: BITRATE, fec: false, expected_loss_percent: 0, ..EncoderSettings::default() };
        let mut clip = Self { encoder: VoiceEncoder::new(settings)?, file: Vec::new(), pages: 0, waiting: Vec::new(), frames: 0 };
        let mut head = b"OpusHead\x01\x01".to_vec();
        head.extend(PRE_SKIP.to_le_bytes());
        head.extend(SAMPLE_RATE.to_le_bytes());
        // No gain, and the mapping of one channel.
        head.extend([0, 0, 0]);
        clip.page(BEGINS, 0, &[head]);
        let mut tags = b"OpusTags".to_vec();
        tags.extend(9u32.to_le_bytes());
        tags.extend(b"CrewCraft");
        tags.extend(0u32.to_le_bytes());
        clip.page(0, 0, &[tags]);
        Ok(clip)
    }

    /// The next 20 ms.
    pub fn push(&mut self, frame: &[f32]) -> Result<(), Error> {
        let packet = self.encoder.encode_f32(frame)?;
        if self.waiting.len() == PACKETS_A_PAGE {
            self.flush(0, self.frames * FRAME_SAMPLES as u64);
        }
        self.frames += 1;
        self.waiting.push(packet);
        Ok(())
    }

    /// How long it is so far.
    pub fn length(&self) -> Duration {
        played(self.frames * FRAME_SAMPLES as u64)
    }

    /// The file.
    pub fn finish(mut self) -> Result<Vec<u8>, Error> {
        let spoken = self.frames * FRAME_SAMPLES as u64;
        // The last words are still in the encoder.
        self.push(&[0.0; FRAME_SAMPLES])?;
        self.flush(ENDS, spoken + u64::from(PRE_SKIP));
        Ok(self.file)
    }

    fn flush(&mut self, flags: u8, position: u64) {
        let packets = std::mem::take(&mut self.waiting);
        self.page(flags, position, &packets);
    }

    /// Write `packets`, which fit in one page: 50 of a voice have a segment or two each.
    fn page(&mut self, flags: u8, position: u64, packets: &[Vec<u8>]) {
        let mut segments = Vec::new();
        for packet in packets {
            segments.extend(std::iter::repeat_n(255u8, packet.len() / 255));
            segments.push((packet.len() % 255) as u8);
        }
        let at = self.file.len();
        self.file.extend(b"OggS\0");
        self.file.push(flags);
        self.file.extend(position.to_le_bytes());
        self.file.extend(1u32.to_le_bytes());
        self.file.extend(self.pages.to_le_bytes());
        self.file.extend(0u32.to_le_bytes());
        self.file.push(segments.len().min(255) as u8);
        self.file.extend(segments);
        packets.iter().for_each(|packet| self.file.extend(packet));
        let sum = checksum(&self.file[at..]);
        self.file[at + 22..at + 26].copy_from_slice(&sum.to_le_bytes());
        self.pages += 1;
    }
}

/// A voice message being played.
pub struct Clip {
    packets: Packets,
    decoder: VoiceDecoder,
    /// Samples at the start that are not to be heard.
    skip: u64,
    /// Samples still to be heard.
    left: u64,
    length: u64,
    gain: f32,
}

impl Clip {
    pub fn open(file: Vec<u8>) -> Result<Self, Error> {
        let mut packets = Packets { file, at: 0, stream: None, ready: Vec::new().into_iter(), open: None, position: 0, over: false };
        let head = packets.next().ok_or(Error::NotAClip)?;
        let [version, channels, skip_low, skip_high, _, _, _, _, gain_low, gain_high, family, ..] =
            *head.strip_prefix(b"OpusHead").ok_or(Error::NotAClip)?
        else {
            return Err(Error::NotAClip);
        };
        if version > 15 || !(1..=2).contains(&channels) || family != 0 {
            return Err(Error::NotAClip);
        }
        packets.next().filter(|tags| tags.starts_with(b"OpusTags")).ok_or(Error::NotAClip)?;
        // How long it is: what its packets hold, less what the last page takes off the end.
        let (from, skip) = (packets.clone(), u64::from(u16::from_le_bytes([skip_low, skip_high])));
        let held: u64 = packets.by_ref().map(|packet| samples(&packet)).sum();
        let length = held.min(packets.position).saturating_sub(skip);
        if length == 0 {
            return Err(Error::NotAClip);
        }
        let gain = 10f32.powf(f32::from(i16::from_le_bytes([gain_low, gain_high])) / (20.0 * 256.0));
        Ok(Self { packets: from, decoder: VoiceDecoder::new()?, skip, left: length, length, gain })
    }

    pub fn length(&self) -> Duration {
        played(self.length)
    }

    /// How much of it was given out.
    pub fn at(&self) -> Duration {
        played(self.length - self.left)
    }
}

/// The sound, piece by piece.
impl Iterator for Clip {
    type Item = Vec<f32>;

    fn next(&mut self) -> Option<Vec<f32>> {
        while self.left > 0 {
            let packet = self.packets.next()?;
            // A packet that is broken is heard as a lost one.
            let mut sound = self.decoder.decode_f32(&packet).or_else(|_| self.decoder.conceal_f32()).ok()?;
            let skipped = self.skip.min(sound.len() as u64);
            self.skip -= skipped;
            sound.drain(..skipped as usize);
            sound.truncate(usize::try_from(self.left).unwrap_or(usize::MAX));
            self.left -= sound.len() as u64;
            if !sound.is_empty() {
                sound.iter_mut().for_each(|sample| *sample = (*sample * self.gain).clamp(-1.0, 1.0));
                return Some(sound);
            }
        }
        None
    }
}

/// The packets of the first stream in an Ogg file.
#[derive(Clone)]
struct Packets {
    file: Vec<u8>,
    at: usize,
    stream: Option<[u8; 4]>,
    ready: std::vec::IntoIter<Vec<u8>>,
    /// A packet that goes on in the next page.
    open: Option<Vec<u8>>,
    /// Where the last page read says the sound is.
    position: u64,
    over: bool,
}

impl Iterator for Packets {
    type Item = Vec<u8>;

    fn next(&mut self) -> Option<Vec<u8>> {
        loop {
            if let Some(packet) = self.ready.next() {
                return Some(packet);
            }
            if self.over {
                return None;
            }
            // A file that was cut off or damaged ends where it is.
            if self.page().is_none() {
                self.over = true;
            }
        }
    }
}

impl Packets {
    fn page(&mut self) -> Option<()> {
        let page = self.file.get(self.at..)?;
        let (header, rest) = page.split_at_checked(HEADER)?;
        let segments = rest.get(..usize::from(header[26]))?;
        let body: usize = segments.iter().map(|segment| usize::from(*segment)).sum();
        let whole = page.get(..HEADER + segments.len() + body)?;
        let mut unsigned = whole.to_vec();
        unsigned[22..26].fill(0);
        if !whole.starts_with(b"OggS\0") || checksum(&unsigned).to_le_bytes() != whole[22..26] {
            return None;
        }
        self.at += whole.len();
        let flags = header[5];
        let serial: [u8; 4] = header[14..18].try_into().ok()?;
        if *self.stream.get_or_insert(serial) != serial {
            return Some(());
        }
        // The rest of a packet whose beginning is not here, or the beginning of one whose rest is not.
        let mut open = self.open.take().filter(|_| flags & CONTINUES != 0);
        let mut lost = flags & CONTINUES != 0 && open.is_none();
        let mut body = &whole[HEADER + segments.len()..];
        let mut packets = Vec::new();
        for segment in segments {
            let (part, after) = body.split_at_checked(usize::from(*segment))?;
            body = after;
            let packet = open.get_or_insert_default();
            // Two channels of 120 ms are the most a packet holds.
            if packet.len() <= 12 * MAX_PACKET_BYTES {
                packet.extend(part);
            }
            if *segment < 255 {
                packets.extend(open.take().filter(|_| !std::mem::take(&mut lost)));
            }
        }
        self.open = open.filter(|_| !lost);
        // Where no packet ends in a page this is the largest number, so that the packets alone say how long it is.
        self.position = u64::from_le_bytes(header[6..14].try_into().ok()?);
        self.ready = packets.into_iter();
        self.over = flags & ENDS != 0;
        Some(())
    }
}

/// How many samples a packet holds at 48 kHz (RFC 6716 section 3.1), at most 120 ms.
fn samples(packet: &[u8]) -> u64 {
    let Some(&first) = packet.first() else { return 0 };
    let config = first >> 3;
    let frame = match config {
        0..12 => [480, 960, 1920, 2880][usize::from(config % 4)],
        12..16 => [480, 960][usize::from(config % 2)],
        _ => [120, 240, 480, 960][usize::from(config % 4)],
    };
    let frames = match first & 3 {
        0 => 1,
        1 | 2 => 2,
        _ => packet.get(1).map_or(0, |count| u64::from(count & 0x3f)),
    };
    (frame * frames).min(5760)
}

fn played(samples: u64) -> Duration {
    Duration::from_millis(samples * 1000 / u64::from(SAMPLE_RATE))
}

/// Ogg's CRC-32: polynomial 0x04c11db7, nothing turned round.
fn checksum(bytes: &[u8]) -> u32 {
    bytes.iter().fold(0u32, |sum, byte| {
        (0..8).fold(sum ^ (u32::from(*byte) << 24), |sum, _| if sum >> 31 == 1 { (sum << 1) ^ 0x04c1_1db7 } else { sum << 1 })
    })
}
