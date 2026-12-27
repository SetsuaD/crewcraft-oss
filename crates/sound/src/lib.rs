//! Microphones and speakers for calls (docs/CALLS.md "Audio devices", task T450). Whatever the device does, the app sees
//! 48 kHz mono in frames of 20 ms (`FRAME_SAMPLES`), which is what `crewcraft-call-media` takes and gives.
//!
//! Owns: the list of devices, an open [`Microphone`] and an open [`Speaker`], each with a short queue between the
//! system's audio thread and the caller's. [`linux`] speaks to the sound server (PipeWire or PulseAudio) over its socket;
//! [`system`] is Windows, macOS, iOS and Android through `cpal`. Neither compiles C, and neither needs `unsafe` here.
//!
//! A device can go away at any time (unplugged, sound server restarted). Nothing here reopens it: [`Microphone::lost`] and
//! [`Speaker::lost`] say so, and the caller opens another.

mod queue;
pub mod rate;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux as backend;
#[cfg(any(windows, target_vendor = "apple", target_os = "android"))]
mod system;
#[cfg(any(windows, target_vendor = "apple", target_os = "android"))]
use system as backend;

use crewcraft_audio::FRAME_SAMPLES;
use queue::Queue;

/// Frames kept from the microphone when nobody takes them (200 ms); older ones are dropped.
const MICROPHONE_FRAMES: usize = 10;
/// The speaker asks for more while fewer frames than this wait (40 ms), and never holds more than [`SPEAKER_MOST`].
const SPEAKER_FRAMES: usize = 2;
const SPEAKER_MOST: usize = 10;

/// One microphone or speaker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    /// What to open it by; the same for this device the next time the app runs.
    pub id: String,
    /// What the system calls it, for people.
    pub name: String,
}

/// What is there to be used. The system's own choice (its default) is used by opening `None`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Devices {
    pub microphones: Vec<Device>,
    pub speakers: Vec<Device>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The computer has no sound system this app can reach (on Linux, neither PipeWire nor PulseAudio runs).
    NoSoundSystem,
    /// There is no such device, or none at all.
    NoDevice,
    /// The system does not let this app use it (a privacy setting).
    Denied,
    Other(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoSoundSystem => f.write_str("no sound system answers"),
            Self::NoDevice => f.write_str("the sound device is not there"),
            Self::Denied => f.write_str("the system does not let this app use the sound device"),
            Self::Other(why) => write!(f, "sound device: {why}"),
        }
    }
}

impl std::error::Error for Error {}

/// The computer's sound system.
#[derive(Debug, Clone)]
pub struct Sound(backend::Backend);

impl Sound {
    /// `app` is the name the system shows for this app's sound, where it shows one.
    pub fn new(app: &str) -> Self {
        Self(backend::Backend::new(app))
    }

    /// The sound server at `socket`, not the one of this person's session.
    #[cfg(target_os = "linux")]
    pub fn at(app: &str, socket: &std::path::Path) -> Self {
        Self(backend::Backend::at(app, socket))
    }

    pub fn devices(&self) -> Result<Devices, Error> {
        self.0.devices()
    }

    /// Start to listen on microphone `id`, or the system's default one.
    pub fn microphone(&self, id: Option<&str>) -> Result<Microphone, Error> {
        let queue = Queue::new(MICROPHONE_FRAMES * FRAME_SAMPLES);
        Ok(Microphone { _stream: self.0.microphone(id, queue.clone())?, queue })
    }

    /// Start to play on speaker `id`, or the system's default one. It plays silence until it is given something.
    pub fn speaker(&self, id: Option<&str>) -> Result<Speaker, Error> {
        let queue = Queue::new(SPEAKER_MOST * FRAME_SAMPLES);
        Ok(Speaker { _stream: self.0.speaker(id, queue.clone())?, queue })
    }
}

/// An open microphone; dropping it closes it.
pub struct Microphone {
    _stream: backend::Stream,
    queue: Queue,
}

impl Microphone {
    /// The next 20 ms, when they are here.
    pub fn frame(&self) -> Option<Vec<f32>> {
        self.queue.take(FRAME_SAMPLES)
    }

    /// Whether the device is gone: it said so, or it has been still for too long.
    pub fn lost(&self) -> bool {
        self.queue.lost()
    }
}

/// An open speaker; dropping it closes it.
pub struct Speaker {
    _stream: backend::Stream,
    queue: Queue,
}

impl Speaker {
    /// Whether it is time for the next frame. Asking for frames only then lets the speaker's own clock set the pace.
    pub fn wants(&self) -> bool {
        self.queue.len() < SPEAKER_FRAMES * FRAME_SAMPLES
    }

    /// Play `frame` after what waits already.
    pub fn play(&self, frame: &[f32]) {
        self.queue.push(frame.iter().copied());
    }

    /// Whether the device is gone: it said so, or it has been still for too long.
    pub fn lost(&self) -> bool {
        self.queue.lost()
    }
}
