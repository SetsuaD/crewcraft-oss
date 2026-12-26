//! What the microphone took, without what the speaker played (docs/CALLS.md, task T453): echo cancellation, so that the
//! others do not hear themselves when somebody uses no headset, and suppression of steady noise such as a fan.
//!
//! Owns: the canceller's state for one microphone and one speaker. It finds the time between playing and recording by
//! itself, up to about half a second. [`Cleaner::played`] and [`Cleaner::clean`] are called at the pace of the devices.
//! For other devices make a new one: it learns a new room faster than it unlearns the one before.

use crewcraft_audio::{FRAME_SAMPLES, SAMPLE_RATE};
use sonora::config::{EchoCanceller, HighPassFilter, NoiseSuppression};
use sonora::{AudioProcessing, Config, StreamConfig};

/// The canceller works in steps of 10 ms.
const STEP: usize = FRAME_SAMPLES / 2;

/// Echo cancellation and noise suppression for one microphone and one speaker.
pub struct Cleaner {
    processing: AudioProcessing,
}

impl Default for Cleaner {
    fn default() -> Self {
        let config = Config {
            echo_canceller: Some(EchoCanceller::default()),
            noise_suppression: Some(NoiseSuppression::default()),
            high_pass_filter: Some(HighPassFilter::default()),
            ..Config::default()
        };
        let mono = StreamConfig::new(SAMPLE_RATE, 1);
        Self { processing: AudioProcessing::builder().config(config).capture_config(mono).render_config(mono).build() }
    }
}

/// One step of `frame` as it may be processed: finite, within full scale, and silence where the frame ends early.
fn step(frame: &[f32]) -> [f32; STEP] {
    let mut step = [0.0; STEP];
    for (to, from) in step.iter_mut().zip(frame) {
        *to = if from.is_finite() { from.clamp(-1.0, 1.0) } else { 0.0 };
    }
    step
}

impl Cleaner {
    /// The speaker is given `frame` (20 ms) to play.
    pub fn played(&mut self, frame: &[f32]) {
        for part in frame.chunks(STEP) {
            // Refused only for a wrong length, which `step` rules out.
            let _ = self.processing.process_render_f32(&[&step(part)], &mut [&mut [0.0; STEP]]);
        }
    }

    /// The microphone took `frame` (20 ms): what is left of it without the echo and the noise. Frames of a muted
    /// microphone go through it too, or it would have to learn the room again afterwards.
    pub fn clean(&mut self, frame: &[f32]) -> Vec<f32> {
        let mut cleaned = Vec::with_capacity(frame.len());
        for part in frame.chunks(STEP) {
            let mut out = [0.0; STEP];
            let taken = step(part);
            if self.processing.process_capture_f32(&[&taken], &mut [&mut out]).is_err() {
                out = taken;
            }
            cleaned.extend(out.iter().take(part.len()));
        }
        cleaned
    }
}
