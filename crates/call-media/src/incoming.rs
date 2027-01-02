//! What arrives from the others in a call: whose frame it is, in which order it is played, and the mix.
//!
//! Every frame says only which key id it was encrypted under, and everybody counts their key ids from 1, so a frame is
//! tried with each person's key of that id; the one that opens it says who sent it. Frames are put in order by the
//! counter inside the encryption, not by the sequence numbers around it: those are the media server's to write, and a
//! frame it repeats, holds back or moves to another section is still played once, in its place, or not at all.

use std::collections::BTreeMap;

use crewcraft_audio::{FRAME_SAMPLES, MAX_PACKET_BYTES, Receiver};
use crewcraft_sframe::{Header, Key};
use str0m::media::Mid;
use zeroize::Zeroizing;

use crate::{Error, SUITE};

/// Keys held for one person: the one they send under, and the one before while its last frames arrive.
const KEYS: usize = 2;
/// Frames waiting beyond the usual delay before it is caught up on, and for how many ticks they must have waited.
const BEHIND: usize = 3;
const BEHIND_TICKS: u32 = 25;
/// How loud (root mean square, 1.0 is full scale) counts as speaking, and what is left of a level a tick later.
const SPEAKING: f32 = 0.01;
const DECAY: f32 = 0.85;

struct PersonKey {
    kid: u64,
    base: Zeroizing<Vec<u8>>,
    key: Key,
}

/// One person's voice.
struct Stream {
    kid: u64,
    /// The key it is under: with the same one it goes on after [`Incoming::forget`], so nothing is played twice.
    base: Zeroizing<Vec<u8>>,
    /// The newest frame's counter, and which of the 128 up to it were here (bit 0 is the newest): each is taken once.
    newest: u64,
    taken: u128,
    receiver: Receiver,
    behind: u32,
    level: f32,
    /// What `counts` gave last.
    counted: (u64, u64),
}

impl Stream {
    fn new(kid: u64, base: Zeroizing<Vec<u8>>) -> Option<Self> {
        Some(Self { kid, base, newest: 0, taken: 0, receiver: Receiver::with_defaults().ok()?, behind: 0, level: 0.0, counted: (0, 0) })
    }

    fn take(&mut self, counter: u64, packet: &[u8]) {
        // The buffer cannot tell a repeated frame from a late one: it forgets what it played, counts in 16 bits, and lets
        // earlier frames in while it fills up.
        if counter > self.newest {
            self.taken = u32::try_from(counter - self.newest).ok().and_then(|ahead| self.taken.checked_shl(ahead)).unwrap_or(0);
            self.newest = counter;
        }
        let bit = u32::try_from(self.newest - counter).ok().and_then(|behind| 1_u128.checked_shl(behind)).unwrap_or(0);
        if bit == 0 || self.taken & bit != 0 || packet.len() > MAX_PACKET_BYTES {
            return;
        }
        self.taken |= bit;
        let timestamp = counter.wrapping_mul(FRAME_SAMPLES as u64) as u32;
        self.receiver.push(counter as u16, timestamp, packet);
    }

    /// How many frames were played, and how many were missing, since this was last asked.
    fn counts(&mut self) -> (u64, u64) {
        let stats = self.receiver.stats();
        let now = (stats.jitter.played, stats.jitter.lost.saturating_sub(stats.recovered));
        let before = std::mem::replace(&mut self.counted, now);
        (now.0.saturating_sub(before.0), now.1.saturating_sub(before.1))
    }

    fn play(&mut self) -> Option<Vec<f32>> {
        let mut pcm = self.receiver.next_frame()?.pcm;
        // After a stall everything arrives at once and would be heard late for the rest of the call, and a sender's clock
        // can run faster than ours. Two frames blended into one catch up 20 ms at a time.
        self.behind = if self.receiver.held() > Receiver::DEFAULT_DEPTH + BEHIND { self.behind + 1 } else { 0 };
        if self.behind >= BEHIND_TICKS
            && let Some(next) = self.receiver.next_frame()
        {
            let step = 1.0 / FRAME_SAMPLES as f32;
            for (at, (sample, next)) in pcm.iter_mut().zip(&next.pcm).enumerate() {
                let part = at as f32 * step;
                *sample = *sample * (1.0 - part) + next * part;
            }
        }
        Some(pcm)
    }
}

/// Everybody else's keys and voices; see the module documentation.
#[derive(Default)]
pub(crate) struct Incoming {
    keys: BTreeMap<String, Vec<PersonKey>>,
    streams: BTreeMap<String, Stream>,
    /// Who a section carried last: tried first.
    carried: BTreeMap<Mid, String>,
    /// What the last mix was turned down by.
    gain: Option<f32>,
}

impl Incoming {
    pub(crate) fn new_session(&mut self) {
        self.carried.clear();
    }

    pub(crate) fn set_key(&mut self, person: &str, kid: u64, base: &[u8]) -> Result<(), Error> {
        let keys = self.keys.entry(person.to_owned()).or_default();
        if keys.iter().any(|key| key.kid == kid && key.base[..] == *base) {
            return Ok(());
        }
        let key = Key::new(SUITE, kid, base).map_err(|_| Error::Key)?;
        // Another key under an id there was: they left and came back, and count from the start again.
        if keys.iter().any(|key| key.kid == kid) {
            keys.clear();
        }
        keys.push(PersonKey { kid, base: Zeroizing::new(base.to_vec()), key });
        keys.sort_by_key(|key| std::cmp::Reverse(key.kid));
        keys.truncate(KEYS);
        Ok(())
    }

    pub(crate) fn forget(&mut self, person: &str) {
        self.keys.remove(person);
        // What waits to be played goes; what was taken is remembered.
        let receiver = Receiver::with_defaults().ok();
        match (self.streams.get_mut(person), receiver) {
            (Some(stream), Some(receiver)) => {
                (stream.receiver, stream.behind, stream.level, stream.counted) = (receiver, 0, 0.0, (0, 0));
            }
            _ => drop(self.streams.remove(person)),
        }
    }

    /// A frame that came in section `mid`. One that nobody's key opens is dropped: its key may still be on its way.
    pub(crate) fn take(&mut self, mid: Mid, frame: &[u8]) {
        let Ok((header, _)) = Header::decode(frame) else { return };
        let open = |keys: &[PersonKey]| {
            let key = keys.iter().find(|key| key.kid == header.kid)?;
            Some((key.base.clone(), key.key.decrypt(&[], frame).ok()?))
        };
        let last = self.carried.get(&mid).and_then(|person| Some((person.clone(), open(self.keys.get(person)?)?)));
        let Some((person, (base, packet))) = last.or_else(|| self.keys.iter().find_map(|(person, keys)| Some((person.clone(), open(keys)?)))) else {
            return;
        };
        self.carried.insert(mid, person.clone());
        match self.streams.get_mut(&person) {
            Some(stream) if stream.base == base => stream.take(header.ctr, &packet),
            // A straggler under the key before.
            Some(stream) if stream.kid > header.kid && self.keys.get(&person).is_some_and(|keys| keys.iter().any(|key| key.base == stream.base)) => {}
            _ => {
                let Some(mut stream) = Stream::new(header.kid, base) else { return };
                stream.take(header.ctr, &packet);
                self.streams.insert(person, stream);
            }
        }
    }

    pub(crate) fn play(&mut self) -> Vec<f32> {
        let mut mix = vec![0.0_f32; FRAME_SAMPLES];
        for stream in self.streams.values_mut() {
            let pcm = stream.play().unwrap_or_default();
            let power = pcm.iter().map(|sample| sample * sample).sum::<f32>() / FRAME_SAMPLES as f32;
            stream.level = power.sqrt().max(stream.level * DECAY);
            mix.iter_mut().zip(&pcm).for_each(|(sum, sample)| *sum += sample);
        }
        // Several voices at once can be louder than the scale holds: turned down as a whole, and up again over the frame,
        // so nothing is clipped and no step is heard.
        let peak = mix.iter().fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
        let before = self.gain.unwrap_or(1.0);
        let gain = (before + 0.05).min(1.0).min(1.0 / peak.max(1.0));
        let step = (gain - before) / FRAME_SAMPLES as f32;
        for (at, sample) in mix.iter_mut().enumerate() {
            *sample = (*sample * (before + step * (at + 1) as f32)).clamp(-1.0, 1.0);
        }
        self.gain = Some(gain);
        mix
    }

    /// How many frames of everybody were played, and how many were missing, since this was last asked.
    pub(crate) fn take_counts(&mut self) -> (u64, u64) {
        let each = self.streams.values_mut().map(Stream::counts);
        each.fold((0, 0), |(played, missing), (more, lost)| (played + more, missing + lost))
    }

    pub(crate) fn speaking(&self) -> Vec<String> {
        self.streams.iter().filter(|(_, stream)| stream.level > SPEAKING).map(|(person, _)| person.clone()).collect()
    }
}
