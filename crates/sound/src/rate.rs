//! Sample rates: many devices run at 44.1 kHz, a Bluetooth headset's microphone at 16 or 24, and calls at 48. [`Rate`]
//! turns a stream of one rate into one of another, piece by piece, by band-limited interpolation (a windowed sinc), so
//! nothing above what the lower rate can carry folds back as noise.

use std::f64::consts::PI;

/// Zero crossings of the sinc on each side: how sharp the filter is, and how long a sound waits in it (16 samples of the
/// lower rate, a third of a millisecond at 48 kHz).
const CROSSINGS: f64 = 16.0;
/// Kernels between two input samples; the nearest one is used, which puts the error 50 dB and more below the sound.
const PHASES: usize = 512;

/// One stream from one sample rate to another; see the module documentation.
pub struct Rate {
    /// Input samples per output sample.
    step: f64,
    /// Input samples on each side of a position that count for it.
    half: usize,
    /// `PHASES + 1` kernels (the last is the first of the next sample) of `2 * half` weights.
    kernels: Vec<Vec<f32>>,
    /// Input not used up yet, and the next output's place in it.
    waiting: Vec<f32>,
    at: f64,
}

impl Rate {
    /// From `from` to `to` samples a second; both at least 1.
    pub fn new(from: u32, to: u32) -> Self {
        let step = f64::from(from.max(1)) / f64::from(to.max(1));
        // Going down, the filter passes only what the lower rate can carry.
        let pass = (1.0 / step).min(1.0) * 0.95;
        let reach = CROSSINGS / pass;
        let half = reach.ceil() as usize;
        let kernel = |phase: usize| {
            let offset = phase as f64 / PHASES as f64;
            let weights: Vec<f64> = (0..2 * half)
                .map(|tap| {
                    let x = tap as f64 - (half - 1) as f64 - offset;
                    if x.abs() >= reach { 0.0 } else { sinc(pass * x) * (0.5 + 0.5 * (PI * x / reach).cos()) }
                })
                .collect();
            // Weights that add up to one keep a constant level constant.
            let sum: f64 = weights.iter().sum();
            weights.iter().map(|weight| (weight / sum) as f32).collect()
        };
        Self { step, half, kernels: (0..=PHASES).map(kernel).collect(), waiting: vec![0.0; half - 1], at: (half - 1) as f64 }
    }

    /// Take in `samples` and put what can be made of them so far onto `out`.
    pub fn convert(&mut self, samples: impl IntoIterator<Item = f32>, out: &mut Vec<f32>) {
        self.waiting.extend(samples);
        while self.at as usize + self.half < self.waiting.len() {
            let whole = self.at as usize;
            let kernel = &self.kernels[((self.at - whole as f64) * PHASES as f64).round() as usize];
            let input = &self.waiting[whole + 1 - self.half..];
            out.push(kernel.iter().zip(input).map(|(weight, sample)| weight * sample).sum());
            self.at += self.step;
        }
        let done = (self.at as usize + 1 - self.half).min(self.waiting.len());
        self.waiting.drain(..done);
        self.at -= done as f64;
    }
}

fn sinc(x: f64) -> f64 {
    if x == 0.0 { 1.0 } else { (PI * x).sin() / (PI * x) }
}
