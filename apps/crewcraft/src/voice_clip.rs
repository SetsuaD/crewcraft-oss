//! Voice messages (task T567): recorded with the microphone the person chose for calls, and played on the speaker they
//! chose, without a file on this computer.
//!
//! Owns: the threads that record ([`Recorder`]) and play ([`Player`]), because opening a device may take seconds; what the
//! window asks for and is told ([`VoiceDesk`], which `app::Controller` keeps); and the `voice` command of the command-line
//! chat. The file is `crewcraft_audio::clip`'s. It is sent as any other file is.

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Duration;

use crewcraft_audio::{Clip, ClipWriter, FRAME_SAMPLES};
use crewcraft_desktop_ui::voice::{VoiceAsk, VoiceNews, clock_time, file_name, playable};
use crewcraft_ui_model::DeviceTrouble;

use crate::app::Wake;
use crate::call_sound::{CallDesk, CallDevices, CallMicrophone, CallSpeaker};
use crate::signed_in::SignedInSession;
use crate::sound_file::told;

/// The longest voice message. What was said until then is kept.
pub const LONGEST: Duration = Duration::from_secs(300);
/// What is shorter was a slip.
const SHORTEST: Duration = Duration::from_millis(500);
/// Quieter than anybody speaks: a microphone that is switched off.
const SILENCE: f32 = 0.000_5;
const STEP: Duration = Duration::from_millis(5);
/// How long until a microphone is tried again while the phone asks the person whether it may be used.
const ASK_AGAIN: Duration = Duration::from_millis(300);
/// Frames of nothing after the last sound, so that the speaker is not closed on it.
const TAIL: usize = 15;

const TOO_SHORT: &str = "That was too short for a voice message.";

const GOES_ON: u8 = 0;
const KEEP: u8 = 1;
const FORGET: u8 = 2;

/// A recording that is over.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recorded {
    pub file: Vec<u8>,
    pub length: Duration,
    /// What the person should know about it.
    pub note: Option<&'static str>,
}

/// How a recording goes.
pub enum Recording {
    /// It is this many seconds long.
    Going(u32),
    Over(Result<Recorded, String>),
}

/// How the playing of a voice message goes.
pub enum Playing {
    /// This many seconds of `length` were played.
    Going {
        at: u32,
        length: u32,
    },
    Over(Result<(), String>),
}

/// Records until it is told to stop, or for `LONGEST`. Dropping it forgets what was said.
pub struct Recorder(Arc<AtomicU8>);

impl Recorder {
    /// `tell` hears of every second, and of the end when what was said is to be kept.
    pub fn start(devices: Arc<dyn CallDevices>, microphone: Option<String>, tell: impl Fn(Recording) + Send + 'static) -> Self {
        let order = Arc::new(AtomicU8::new(GOES_ON));
        let ordered = order.clone();
        let run = move || {
            devices.recording(true);
            let recorded = record(&*devices, microphone.as_deref(), LONGEST, &ordered, &|seconds| tell(Recording::Going(seconds)));
            devices.recording(false);
            if let Some(recorded) = recorded.transpose() {
                tell(Recording::Over(recorded));
            }
        };
        let _ = thread::Builder::new().name("crewcraft-recorder".into()).spawn(run);
        Self(order)
    }

    /// Stop, and keep what was said or forget it.
    pub fn stop(&self, keep: bool) {
        self.0.store(if keep { KEEP } else { FORGET }, Ordering::Relaxed);
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        let _ = self.0.compare_exchange(GOES_ON, FORGET, Ordering::Relaxed, Ordering::Relaxed);
    }
}

/// `None` when it is to be forgotten.
fn record(
    devices: &dyn CallDevices,
    chosen: Option<&str>,
    longest: Duration,
    order: &AtomicU8,
    tell: &dyn Fn(u32),
) -> Result<Option<Recorded>, String> {
    let order = || order.load(Ordering::Relaxed);
    let Some(mut microphone) = open(devices, chosen, &order)? else { return Ok(None) };
    let failed = |error| format!("The voice message could not be recorded ({error}).");
    let mut clip = ClipWriter::new().map_err(failed)?;
    let (mut seconds, mut loudest, mut note) = (None, 0f32, None);
    while order() == GOES_ON {
        let now = clip.length().as_secs() as u32;
        if seconds.replace(now) != Some(now) {
            tell(now);
        }
        if clip.length() >= longest {
            note = (longest == LONGEST).then_some("A voice message can be 5 minutes long. What you said until then was kept.");
            break;
        }
        if crate::phone_sound::behind() {
            note = Some("The recording stopped when you left the app.");
            break;
        }
        match microphone.frame() {
            Some(frame) => {
                loudest = frame.iter().fold(loudest, |loudest, sample| loudest.max(sample.abs()));
                clip.push(&frame).map_err(failed)?;
            }
            None if microphone.lost() => {
                note = Some("The microphone went away. What you said until then was kept.");
                break;
            }
            None => thread::sleep(STEP),
        }
    }
    if order() == FORGET {
        return Ok(None);
    }
    let length = clip.length();
    if length < SHORTEST {
        return Err(TOO_SHORT.into());
    }
    if loudest < SILENCE {
        note = Some("Nothing was heard. The microphone may be switched off, or be another one than you speak into.");
    }
    Ok(Some(Recorded { file: clip.finish().map_err(failed)?, length, note }))
}

/// The microphone, the system's where the chosen one does not open. While the phone asks the person, this waits; `None`
/// when they gave up.
fn open(devices: &dyn CallDevices, chosen: Option<&str>, order: &dyn Fn() -> u8) -> Result<Option<Box<dyn CallMicrophone>>, String> {
    loop {
        let opened = match devices.microphone(chosen) {
            Err(trouble) if chosen.is_some() && trouble != DeviceTrouble::Asking => devices.microphone(None),
            opened => opened,
        };
        match opened {
            Ok(microphone) => return Ok(Some(microphone)),
            Err(DeviceTrouble::Asking) if order() == GOES_ON => thread::sleep(ASK_AGAIN),
            Err(DeviceTrouble::Asking) if order() == KEEP => return Err(TOO_SHORT.into()),
            Err(DeviceTrouble::Asking) => return Ok(None),
            Err(trouble) => return Err(format!("The microphone cannot be used: {}.", told(trouble))),
        }
    }
}

/// Plays a voice message until it is over or dropped.
pub struct Player(Arc<AtomicU8>);

impl Player {
    /// `tell` hears of every second, as how many were played and how many there are, and of the end.
    pub fn start(devices: Arc<dyn CallDevices>, speaker: Option<String>, file: Vec<u8>, tell: impl Fn(Playing) + Send + 'static) -> Self {
        let order = Arc::new(AtomicU8::new(GOES_ON));
        let ordered = order.clone();
        let run = move || {
            let over = play(&*devices, speaker.as_deref(), file, &ordered, &|at, length| tell(Playing::Going { at, length }));
            tell(Playing::Over(over));
        };
        let _ = thread::Builder::new().name("crewcraft-player".into()).spawn(run);
        Self(order)
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.0.store(FORGET, Ordering::Relaxed);
    }
}

fn play(devices: &dyn CallDevices, chosen: Option<&str>, file: Vec<u8>, order: &AtomicU8, tell: &dyn Fn(u32, u32)) -> Result<(), String> {
    let mut clip = Clip::open(file).map_err(|_| "This file cannot be played here. Save it to open it with another program.")?;
    let no_speaker = |trouble| format!("The voice message could not be played: {}.", told(trouble));
    let system = || devices.speaker(None).map_err(no_speaker);
    let mut speaker: Box<dyn CallSpeaker> = if chosen.is_some() { devices.speaker(chosen).or_else(|_| system())? } else { system()? };
    let (mut ready, mut tail, mut seconds) = (Vec::new(), 0, None);
    // A second that has begun counts for the length, so that it is never less than what was played.
    let length = clip.length().as_millis().div_ceil(1000) as u32;
    while tail < TAIL && order.load(Ordering::Relaxed) == GOES_ON {
        if speaker.lost() {
            speaker = system()?;
        }
        if !speaker.wants() {
            thread::sleep(STEP);
            continue;
        }
        while ready.len() < FRAME_SAMPLES {
            let Some(more) = clip.next() else { break };
            ready.extend(more);
        }
        if ready.is_empty() {
            tail += 1;
        }
        ready.resize(ready.len().max(FRAME_SAMPLES), 0.0);
        let rest = ready.split_off(FRAME_SAMPLES);
        speaker.play(&std::mem::replace(&mut ready, rest));
        let now = clip.at().as_secs() as u32;
        if seconds.replace(now) != Some(now) {
            tell(now, length);
        }
    }
    Ok(())
}

/// What a thread told, and which of the desk's it was.
type Told = (u64, VoiceNews, Option<Vec<u8>>);

/// The one voice message that is recorded, and the one that is played.
pub struct VoiceDesk {
    wake: Wake,
    last: u64,
    recorder: Option<(u64, Recorder)>,
    player: Option<(u64, Player)>,
    /// The file that is fetched to be played.
    wanted: Option<[u8; 16]>,
    told: (Sender<Told>, Receiver<Told>),
}

/// What the app has to do for the desk.
#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    Tell(VoiceNews),
    /// Fetch the bytes of this file for [`VoiceDesk::fetched`].
    Fetch {
        file: [u8; 16],
        size: u64,
    },
    /// Send this file to the room, for the next message there.
    Attach {
        room: String,
        name: String,
        file: Vec<u8>,
    },
}

impl VoiceDesk {
    pub fn new(wake: Wake) -> Self {
        Self { wake, last: 0, recorder: None, player: None, wanted: None, told: mpsc::channel() }
    }

    pub fn ask(&mut self, desk: &CallDesk, ask: VoiceAsk) -> Option<Step> {
        match ask {
            VoiceAsk::Record { room } => {
                self.silence();
                self.last += 1;
                let (id, done, wake) = (self.last, self.told.0.clone(), self.wake.clone());
                let tell = move |news| {
                    let (news, file) = match news {
                        Recording::Going(seconds) => (VoiceNews::Recording { seconds }, None),
                        Recording::Over(Ok(Recorded { file, length, note })) => {
                            let note = note.map(str::to_owned);
                            (VoiceNews::Recorded { room: room.clone(), seconds: length.as_secs() as u32, note }, Some(file))
                        }
                        Recording::Over(Err(why)) => (VoiceNews::NotRecorded(why), None),
                    };
                    let _ = done.send((id, news, file));
                    wake();
                };
                self.recorder = Some((id, Recorder::start(desk.devices(), desk.choice().microphone.map(|chosen| chosen.id), tell)));
                None
            }
            VoiceAsk::Stop { keep } => {
                self.recorder.iter().for_each(|(_, recorder)| recorder.stop(keep));
                if !keep {
                    self.recorder = None;
                }
                None
            }
            VoiceAsk::Play { file, size } => {
                self.silence();
                self.wanted = Some(file);
                Some(Step::Fetch { file, size })
            }
            VoiceAsk::Silence => {
                self.silence();
                None
            }
        }
    }

    fn silence(&mut self) {
        (self.player, self.wanted) = (None, None);
    }

    /// The person signed out: nothing is recorded or played any more.
    pub fn clear(&mut self) {
        self.silence();
        self.recorder = None;
    }

    /// Play `bytes` if they were fetched for that. Otherwise they are somebody else's.
    pub fn fetched(&mut self, desk: &CallDesk, file: [u8; 16], bytes: &mut Vec<u8>) -> Option<Vec<VoiceNews>> {
        self.wanted.take_if(|wanted| *wanted == file)?;
        let bytes = std::mem::take(bytes);
        if bytes.is_empty() {
            return Some(vec![VoiceNews::Played { file, failed: Some("The voice message could not be fetched.".into()) }]);
        }
        self.last += 1;
        let (id, done, wake) = (self.last, self.told.0.clone(), self.wake.clone());
        let tell = move |news| {
            let news = match news {
                Playing::Going { at, length } => VoiceNews::Playing { file, at, length },
                Playing::Over(over) => VoiceNews::Played { file, failed: over.err() },
            };
            let _ = done.send((id, news, None));
            wake();
        };
        self.player = Some((id, Player::start(desk.devices(), desk.choice().speaker.map(|chosen| chosen.id), bytes, tell)));
        Some(Vec::new())
    }

    /// What happened since the last time.
    pub fn news(&mut self) -> Vec<Step> {
        let mut steps = Vec::new();
        while let Ok((id, news, file)) = self.told.1.try_recv() {
            // What was stopped or replaced has nothing more to say.
            let recorder = self.recorder.as_ref().is_some_and(|(now, _)| *now == id);
            if !recorder && self.player.as_ref().is_none_or(|(now, _)| *now != id) {
                continue;
            }
            match &news {
                VoiceNews::Recorded { .. } | VoiceNews::NotRecorded(_) => self.recorder = None,
                VoiceNews::Played { .. } => self.player = None,
                VoiceNews::Recording { .. } | VoiceNews::Playing { .. } => {}
            }
            let attach = match (&news, file) {
                (VoiceNews::Recorded { room, .. }, Some(file)) => {
                    Some(Step::Attach { room: room.clone(), name: file_name(Some(crate::local_clock::clock())), file })
                }
                _ => None,
            };
            steps.push(Step::Tell(news));
            steps.extend(attach);
        }
        steps
    }
}

/// `voice <seconds>`: record a voice message that long and post it. `voice play <cursor>`: play the ones a message has.
pub fn command(session: &mut SignedInSession, devices: &dyn CallDevices, room: &str, rest: &str) -> Result<String, String> {
    if let Some(cursor) = rest.strip_prefix("play ") {
        let cursor = cursor.trim().parse::<u64>().map_err(|_| USE)?;
        session.sync(room).map_err(|error| format!("Sync failed ({error:?})."))?;
        let mut clips = session.attachments(room).remove(&cursor).unwrap_or_default();
        clips.retain(|clip| playable(&clip.name, clip.size, clip.file));
        if clips.is_empty() {
            return Err(format!("No voice message at {cursor}."));
        }
        let mut lines = Vec::new();
        for clip in clips {
            let file = session.download_bytes(clip.file, clip.size, crewcraft_ui_model::MAX_PREVIEW_BYTES);
            let file = file.map_err(|error| crate::room_commands::file_failed("Fetching the voice message", error))?;
            play(devices, None, file, &AtomicU8::new(GOES_ON), &|_, _| {})?;
            lines.push(format!("Played {}.", crate::room_commands::printable(&clip.name)));
        }
        return Ok(lines.join("\n"));
    }
    let seconds = rest.parse::<u64>().ok().filter(|seconds| (1..=LONGEST.as_secs()).contains(seconds)).ok_or(USE)?;
    devices.recording(true);
    let recorded = record(devices, None, Duration::from_secs(seconds), &AtomicU8::new(GOES_ON), &|_| {});
    devices.recording(false);
    let recorded = recorded?.ok_or("Nothing was recorded.")?;
    let name = file_name(Some(crate::local_clock::clock()));
    let sent = session.upload_bytes(room, &name, &recorded.file).map_err(|error| crate::room_commands::file_failed("Sending", error))?;
    let cursor = session.post_files(room, "", vec![sent.file]).map_err(|error| format!("Sending failed ({error:?})."))?;
    let note = recorded.note.map_or(String::new(), |note| format!(" {note}"));
    Ok(format!("Sent a voice message of {} as {cursor}.{note}", clock_time(recorded.length.as_secs() as u32)))
}

const USE: &str = "Use voice <seconds>, up to 300, or voice play <cursor>.";
