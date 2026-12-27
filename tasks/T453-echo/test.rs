//! T453: what a person hears in a call does not go back to the others through the microphone (docs/CALLS.md).
#![allow(clippy::unwrap_used, clippy::panic)]

use std::f32::consts::{PI, TAU};
use std::ops::Range;

use crewcraft_audio::FRAME_SAMPLES;
use crewcraft_call_media::Cleaner;

const SECOND: usize = 48_000;

/// Random numbers from -1 to 1, the same in every run.
struct Random(u32);

impl Random {
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        (f64::from(self.0) / f64::from(u32::MAX) * 2.0 - 1.0) as f32
    }
}

/// A sound like speech: syllables of a pitch through two resonances, with pauses.
fn voice(seed: u32, pitch: f32, seconds: usize) -> Vec<f32> {
    let (mut random, mut out, mut phase) = (Random(seed), Vec::new(), 0.0);
    let mut memory = [[0.0_f32; 2]; 2];
    while out.len() < seconds * SECOND {
        let length = 6_000 + ((random.next() + 1.0) * 5_000.0) as usize;
        let pitch = pitch * (1.0 + 0.15 * random.next());
        let resonances = [500.0 + 250.0 * random.next(), 1_600.0 + 700.0 * random.next()];
        for at in 0..length {
            phase += pitch / SECOND as f32;
            let pulse = if phase >= 1.0 { 1.0 } else { 0.0 };
            phase -= pulse;
            let mut sum = 0.0;
            for (memory, resonance) in memory.iter_mut().zip(resonances) {
                let next = pulse + 0.05 * random.next() + 1.97 * (TAU * resonance / SECOND as f32).cos() * memory[0] - 0.970_225 * memory[1];
                *memory = [next, memory[0]];
                sum += next;
            }
            out.push(0.03 * sum * (PI * at as f32 / length as f32).sin());
        }
        out.resize(out.len() + if random.next() > 0.3 { 9_000 } else { 1_500 }, 0.0);
    }
    out.truncate(seconds * SECOND);
    out
}

/// What the microphone takes of `played`, `delay` later, in a room that answers for a tenth of a second.
fn echo(played: &[f32], delay: usize) -> Vec<f32> {
    let mut random = Random(5);
    let mut room = vec![(0, 0.5)];
    room.extend((1..160).map(|at| (at * 30, 0.35 * random.next() * (-(at as f32) / 30.0).exp())));
    (0..played.len()).map(|at| room.iter().filter_map(|(late, part)| Some(part * played.get(at.checked_sub(delay + late)?)?)).sum()).collect()
}

fn mix(one: &[f32], other: &[f32]) -> Vec<f32> {
    one.iter().zip(other).map(|(one, other)| one + other).collect()
}

/// Both through a [`Cleaner`] as in a call, `burst` frames of the speaker and then of the microphone at a time.
fn cleaned(cleaner: &mut Cleaner, played: &[f32], taken: &[f32], burst: usize) -> Vec<f32> {
    let mut out = Vec::new();
    for (played, taken) in played.chunks(FRAME_SAMPLES * burst).zip(taken.chunks(FRAME_SAMPLES * burst)) {
        played.chunks(FRAME_SAMPLES).for_each(|frame| cleaner.played(frame));
        taken.chunks(FRAME_SAMPLES).for_each(|frame| out.extend(cleaner.clean(frame)));
    }
    out
}

/// How loud `sound` is in these seconds, in decibels.
fn loud(sound: &[f32], seconds: Range<usize>) -> f32 {
    let part = &sound[seconds.start * SECOND..seconds.end * SECOND];
    10.0 * (part.iter().map(|sample| sample * sample).sum::<f32>() / part.len() as f32 + 1e-12).log10()
}

/// How loud each of 14 bands from 200 Hz to 4 kHz is in every 20 ms, in decibels: what an ear goes by.
fn pattern(sound: &[f32]) -> Vec<f32> {
    let mut pattern = Vec::new();
    for frame in sound.as_chunks::<FRAME_SAMPLES>().0 {
        for band in 0..14 {
            let mut energy = 1e-6;
            for line in 0..4 {
                let turn = 2.0 * (TAU * 200.0 * 1.25_f32.powf(band as f32 + line as f32 / 4.0) / SECOND as f32).cos();
                let (mut last, mut before) = (0.0, 0.0);
                for (at, sample) in frame.iter().enumerate() {
                    let window = 0.5 - 0.5 * (TAU * at as f32 / FRAME_SAMPLES as f32).cos();
                    (last, before) = (sample * window + turn * last - before, last);
                }
                energy += (last * last + before * before - turn * last * before) / (FRAME_SAMPLES * FRAME_SAMPLES / 4) as f32;
            }
            pattern.push(10.0 * energy.log10());
        }
    }
    pattern
}

/// How alike two sounds are in these seconds, from 0 to 1, when the second may be up to 25 ms late.
fn alike(one: &[f32], other: &[f32], seconds: Range<usize>) -> f32 {
    let range = seconds.start * SECOND..seconds.end * SECOND;
    let one = pattern(&one[range.clone()]);
    let late = |late: usize| {
        let other = pattern(&other[range.start + late..range.end + late]);
        let middle = |of: &[f32]| of.iter().sum::<f32>() / of.len() as f32;
        let (mine, theirs) = (middle(&one), middle(&other));
        let sum = |part: &dyn Fn(f32, f32) -> f32| one.iter().zip(&other).map(|(one, other)| part(one - mine, other - theirs)).sum::<f32>();
        sum(&|one, other| one * other) / (sum(&|one, _| one * one) * sum(&|_, other| other * other)).sqrt()
    };
    (0..6).map(|step| late(step * 240)).fold(0.0, f32::max)
}

#[test]
fn the_echo_is_taken_out() {
    let far = voice(7, 120.0, 6);
    // From a laptop to a television: frames come one by one, or in bursts.
    for (milliseconds, burst) in [(30, 1), (120, 3), (350, 2)] {
        let taken = echo(&far, milliseconds * SECOND / 1_000);
        let out = cleaned(&mut Cleaner::default(), &far, &taken, burst);
        for seconds in [0..1, 1..3, 3..6] {
            let less = loud(&taken, seconds.clone()) - loud(&out, seconds.clone());
            assert!(less > 25.0, "{milliseconds} ms, {seconds:?} s: {less} dB less");
        }
    }
}

#[test]
fn who_speaks_at_the_same_time_is_heard() {
    let (far, near) = (voice(7, 120.0, 8), voice(99, 210.0, 8));
    // The speaker is a little quieter in the microphone than the person beside it.
    let quieter: Vec<f32> = far.iter().map(|sample| sample * 0.4).collect();
    let echo = echo(&quieter, 40 * SECOND / 1_000);
    let taken = mix(&echo, &near);
    let out = cleaned(&mut Cleaner::default(), &quieter, &taken, 1);
    // What is sent is like the person and not like the one from the speaker.
    let (person, speaker) = (alike(&near, &out, 3..7), alike(&far, &out, 3..7));
    assert!(person > 0.75 && speaker < 0.5, "sent: {person} of the person, {speaker} of the speaker");
    assert!((loud(&out, 3..7) - loud(&near, 3..7)).abs() < 6.0);
    // Where the person pauses the echo is not heard.
    let pauses = |sound: &[f32]| -> f32 {
        let quiet = |frame: usize| near[frame * FRAME_SAMPLES - 2_000..][..FRAME_SAMPLES + 2_000].iter().all(|sample| *sample == 0.0);
        (150..350)
            .filter(|frame| quiet(*frame))
            .flat_map(|frame| &sound[frame * FRAME_SAMPLES..][..FRAME_SAMPLES])
            .map(|sample| sample * sample)
            .sum()
    };
    let less = 10.0 * (pauses(&taken) / pauses(&out)).log10();
    assert!(less > 20.0, "in the pauses: {less} dB less");
}

#[test]
fn a_voice_alone_stays_and_noise_goes() {
    let near = voice(99, 210.0, 8);
    let mut random = Random(3);
    let noise: Vec<f32> = (0..near.len()).map(|_| 0.01 * random.next()).collect();
    let nothing = vec![0.0; near.len()];
    // Nobody else speaks: the voice is as it was.
    let out = cleaned(&mut Cleaner::default(), &nothing, &near, 1);
    assert!((loud(&out, 2..7) - loud(&near, 2..7)).abs() < 3.0 && alike(&near, &out, 2..7) > 0.9);
    // A fan alone is hardly there, and beside it the voice is.
    let out = cleaned(&mut Cleaner::default(), &nothing, &noise, 1);
    assert!(loud(&noise, 3..8) - loud(&out, 3..8) > 8.0);
    let out = cleaned(&mut Cleaner::default(), &nothing, &mix(&near, &noise), 1);
    assert!(alike(&near, &out, 3..7) > 0.9);
}

/// What the others send is played, and so goes into the canceller: no sound may break it.
#[test]
fn no_sound_breaks_it() {
    let far = voice(7, 120.0, 5);
    let taken = echo(&far, 40 * SECOND / 1_000);
    let mut random = Random(11);
    let mut frames: Vec<Vec<f32>> =
        [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, f32::MAX, f32::MIN, 1.0, -1.0, 1e-40, 0.0].map(|value| vec![value; FRAME_SAMPLES]).to_vec();
    frames.push((0..FRAME_SAMPLES).map(|at| if at % 2 == 0 { f32::MAX } else { f32::MIN }).collect());
    frames.push((0..FRAME_SAMPLES).map(|_| f32::from_bits((random.next() * i32::MAX as f32) as i32 as u32)).collect());
    frames.extend([0, 1, 479, 480, 481, 2_000].map(|length| vec![0.5; length]));
    let mut cleaner = Cleaner::default();
    for (at, one) in frames.iter().enumerate() {
        for other in frames.iter().cycle().skip(at).step_by(3).take(frames.len()) {
            cleaner.played(one);
            let out = cleaner.clean(other);
            assert!(out.len() == other.len() && out.iter().all(|sample| sample.is_finite() && sample.abs() <= 2.0));
        }
    }
    // Afterwards it does its work again.
    let out = cleaned(&mut cleaner, &far, &taken, 1);
    assert!(loud(&taken, 3..5) - loud(&out, 3..5) > 25.0);
}
