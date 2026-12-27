//! The tone of a call that rings (task T476): made here, with no sound file, and played on the speaker the person chose
//! for calls.
//!
//! `app::Controller::ring` starts and stops it as the window says. It plays on a thread of its own, because opening a
//! speaker may take seconds.

use std::f32::consts::TAU;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use crewcraft_audio::FRAME_SAMPLES;
use crewcraft_ui_model::DeviceTrouble;

use crate::call_sound::{CallDevices, CallSpeaker};

/// Samples in a second.
const RATE: usize = 48_000;
/// The tone in seconds from one ring to the next.
const EVERY: usize = 3;
/// The longest it goes on. The window stops it before; a window that is not drawn cannot.
const LONGEST: Duration = Duration::from_secs(30);
const STEP: Duration = Duration::from_millis(5);
/// The notes of one ring: when each begins, in seconds, and its pitch in hertz.
const NOTES: [(f32, f32); 4] = [(0.0, 660.0), (0.18, 880.0), (0.7, 660.0), (0.88, 880.0)];

/// Plays until it is dropped, or for `LONGEST`.
pub struct Ringer {
    call: u64,
    stop: Arc<AtomicBool>,
}

impl Ringer {
    /// Ring for `call` on the `speaker` of `devices`, or the system's when that one does not open. `failed` is told, on
    /// the ringer's thread, when there is nothing to play on.
    pub fn start(devices: Arc<dyn CallDevices>, speaker: Option<String>, call: u64, failed: impl FnOnce(DeviceTrouble) + Send + 'static) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let run = move || {
            if let Err(trouble) = play(&*devices, speaker.as_deref(), &stopped) {
                failed(trouble);
            }
        };
        // Without a thread there is no tone; the bar and the notification still say who calls.
        let _ = thread::Builder::new().name("crewcraft-ringer".into()).spawn(run);
        Self { call, stop }
    }

    pub fn call(&self) -> u64 {
        self.call
    }
}

impl Drop for Ringer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn play(devices: &dyn CallDevices, chosen: Option<&str>, stop: &AtomicBool) -> Result<(), DeviceTrouble> {
    let system = || devices.speaker(None);
    let mut speaker: Box<dyn CallSpeaker> = if chosen.is_some() { devices.speaker(chosen).or_else(|_| system())? } else { system()? };
    let end = Instant::now() + LONGEST;
    let mut at = 0;
    while !stop.load(Ordering::Relaxed) && Instant::now() < end {
        if speaker.lost() {
            speaker = system()?;
        }
        if speaker.wants() {
            speaker.play(&frame(at));
            at += 1;
        } else {
            thread::sleep(STEP);
        }
    }
    Ok(())
}

/// The frame `at` of the tone.
pub fn frame(at: usize) -> Vec<f32> {
    let first = at * FRAME_SAMPLES % (EVERY * RATE);
    (first..first + FRAME_SAMPLES).map(|sample| level(sample as f32 / RATE as f32)).collect()
}

/// The tone `time` seconds into a ring: soft bells. Each begins at nothing, as a sine does, and fades, so there is no click.
fn level(time: f32) -> f32 {
    let bell = |(begins, pitch): (f32, f32)| {
        let since = time - begins;
        if since < 0.0 {
            return 0.0;
        }
        (-6.0 * since).exp() * ((TAU * pitch * since).sin() + 0.25 * (TAU * 2.0 * pitch * since).sin())
    };
    0.18 * NOTES.into_iter().map(bell).sum::<f32>()
}
