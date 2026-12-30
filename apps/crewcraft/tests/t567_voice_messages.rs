//! Acceptance test for T567: a voice message is recorded with the microphone chosen for calls, becomes a file for the room it
//! was begun in, and plays on the chosen speaker. The microphone closes when the person stops, and when nobody holds it.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crewcraft::call_sound::{CallDesk, CallDevices, CallMicrophone, CallSpeaker};
use crewcraft::phone_sound::{PhoneDevices, PhoneSound, Wanted};
use crewcraft::voice_clip::{Recorder, Recording, Step, VoiceDesk};
use crewcraft_audio::{Clip, FRAME_SAMPLES};
use crewcraft_desktop_ui::voice::{VoiceAsk, VoiceNews};
use crewcraft_ui_model::{DeviceChoice, DeviceTrouble, SoundDevice, SoundDevices};

const ROOM: &str = "general";

/// What the fake devices do and heard.
#[derive(Default)]
struct Room {
    opened: Mutex<Vec<String>>,
    microphones: AtomicUsize,
    speakers: AtomicUsize,
    /// How many frames are ready to be read.
    ready: AtomicUsize,
    quiet: AtomicBool,
    lost: AtomicBool,
    asking: AtomicBool,
    missing: AtomicBool,
    heard: Mutex<Vec<f32>>,
    /// How many samples the speaker takes before it is full; 0 for all.
    room_for: AtomicUsize,
    recording: Mutex<Vec<bool>>,
}

#[derive(Clone, Default)]
struct Desk(Arc<Room>);

struct Microphone(Arc<Room>);

struct Speaker(Arc<Room>);

impl Drop for Microphone {
    fn drop(&mut self) {
        self.0.microphones.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Drop for Speaker {
    fn drop(&mut self) {
        self.0.speakers.fetch_sub(1, Ordering::SeqCst);
    }
}

impl CallMicrophone for Microphone {
    fn frame(&mut self) -> Option<Vec<f32>> {
        self.0.ready.try_update(Ordering::SeqCst, Ordering::SeqCst, |ready| ready.checked_sub(1)).ok()?;
        let level = if self.0.quiet.load(Ordering::SeqCst) { 0.0 } else { 0.25 };
        Some((0..FRAME_SAMPLES).map(|i| if i / 48 % 2 == 0 { level } else { -level }).collect())
    }

    fn lost(&self) -> bool {
        self.0.lost.load(Ordering::SeqCst)
    }
}

impl CallSpeaker for Speaker {
    fn wants(&self) -> bool {
        let most = self.0.room_for.load(Ordering::SeqCst);
        most == 0 || self.0.heard.lock().unwrap().len() < most
    }

    fn play(&mut self, frame: &[f32]) {
        assert_eq!(frame.len(), FRAME_SAMPLES);
        self.0.heard.lock().unwrap().extend(frame);
    }

    fn lost(&self) -> bool {
        false
    }
}

impl CallDevices for Desk {
    fn list(&self) -> Result<SoundDevices, DeviceTrouble> {
        Err(DeviceTrouble::NoSoundSystem)
    }

    fn microphone(&self, id: Option<&str>) -> Result<Box<dyn CallMicrophone>, DeviceTrouble> {
        if self.0.asking.load(Ordering::SeqCst) {
            return Err(DeviceTrouble::Asking);
        }
        if id == Some("gone") || self.0.missing.load(Ordering::SeqCst) {
            return Err(DeviceTrouble::Missing);
        }
        self.0.opened.lock().unwrap().push(id.unwrap_or("system").to_owned());
        self.0.microphones.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(Microphone(self.0.clone())))
    }

    fn speaker(&self, id: Option<&str>) -> Result<Box<dyn CallSpeaker>, DeviceTrouble> {
        if self.0.missing.load(Ordering::SeqCst) {
            return Err(DeviceTrouble::Missing);
        }
        self.0.opened.lock().unwrap().push(id.unwrap_or("system").to_owned());
        self.0.speakers.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(Speaker(self.0.clone())))
    }

    fn recording(&self, on: bool) {
        self.0.recording.lock().unwrap().push(on);
    }
}

struct App {
    room: Arc<Room>,
    calls: CallDesk,
    voice: VoiceDesk,
    steps: Vec<Step>,
}

fn device(id: &str) -> Option<SoundDevice> {
    Some(SoundDevice { id: id.into(), name: id.into() })
}

impl App {
    fn new(microphone: &str, speaker: &str) -> Self {
        let desk = Desk::default();
        let choice = DeviceChoice { microphone: device(microphone), speaker: device(speaker), ..DeviceChoice::default() };
        Self { room: desk.0.clone(), calls: CallDesk::new(Arc::new(desk), choice), voice: VoiceDesk::new(Arc::new(|| {})), steps: Vec::new() }
    }

    fn ask(&mut self, ask: VoiceAsk) -> Option<Step> {
        self.voice.ask(&self.calls, ask)
    }

    fn record(&mut self) {
        assert_eq!(self.ask(VoiceAsk::Record { room: ROOM.into() }), None);
    }

    /// Look for news until `done` finds what it wants among all of them.
    fn until<T>(&mut self, what: &str, mut done: impl FnMut(&Room, &[Step]) -> Option<T>) -> T {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            self.steps.extend(self.voice.news());
            if let Some(found) = done(&self.room, &self.steps) {
                return found;
            }
            assert!(
                Instant::now() < end,
                "never: {what}, only {:?}",
                self.steps.iter().filter(|step| !matches!(step, Step::Attach { .. })).collect::<Vec<_>>()
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Say `frames` frames, and wait until they were read.
    fn say(&mut self, frames: usize) {
        self.room.ready.store(frames, Ordering::SeqCst);
        self.until("the microphone is read", |room, _| (room.ready.load(Ordering::SeqCst) == 0).then_some(()));
    }

    /// The file for the room, and what the person is told about it.
    fn attached(&mut self) -> (Vec<u8>, u32, Option<String>) {
        self.until("the recording is attached", |_, steps| {
            let [.., Step::Tell(VoiceNews::Recorded { room, seconds, note }), Step::Attach { room: to, name, file }] = steps else { return None };
            assert_eq!((room.as_str(), to.as_str()), (ROOM, ROOM));
            assert!(name.starts_with("voice-message") && name.ends_with(".ogg"), "{name}");
            Some((file.clone(), *seconds, note.clone()))
        })
    }

    fn told(&mut self) -> VoiceNews {
        self.until("something is said", |_, steps| match steps.last() {
            Some(Step::Tell(news @ (VoiceNews::NotRecorded(_) | VoiceNews::Played { .. }))) => Some(news.clone()),
            _ => None,
        })
    }

    fn closed(&mut self) {
        self.until("the devices are closed", |room, _| {
            (room.microphones.load(Ordering::SeqCst) + room.speakers.load(Ordering::SeqCst) == 0).then_some(())
        });
    }
}

#[test]
fn what_was_said_becomes_a_file_and_is_heard_again() {
    let mut app = App::new("headset", "headphones");
    app.record();
    app.say(125);
    app.until("the time is told", |_, steps| steps.contains(&Step::Tell(VoiceNews::Recording { seconds: 2 })).then_some(()));
    app.ask(VoiceAsk::Stop { keep: true });
    let (file, seconds, note) = app.attached();
    assert_eq!((seconds, note), (2, None));
    app.closed();
    let heard: Vec<f32> = Clip::open(file.clone()).unwrap().flatten().collect();
    assert_eq!(heard.len(), 125 * FRAME_SAMPLES);
    assert_eq!(*app.room.recording.lock().unwrap(), [true, false], "the phone knows of it before and after");

    // The app fetches the file, and plays it to its end on the chosen speaker.
    let (id, size) = ([4; 16], file.len() as u64);
    assert_eq!(app.ask(VoiceAsk::Play { file: id, size }), Some(Step::Fetch { file: id, size }));
    assert_eq!(app.voice.fetched(&app.calls, [5; 16], &mut vec![1]), None, "a picture's bytes are the picture's");
    assert_eq!(app.voice.fetched(&app.calls, id, &mut file.clone()), Some(Vec::new()));
    assert_eq!(app.told(), VoiceNews::Played { file: id, failed: None });
    assert!(app.steps.contains(&Step::Tell(VoiceNews::Playing { file: id, at: 1, length: 3 })));
    app.closed();
    let played = app.room.heard.lock().unwrap().clone();
    assert_eq!(played[..heard.len()], heard);
    assert!(played.len() >= heard.len() + 5 * FRAME_SAMPLES, "the speaker gets to say the last words before it closes");
    assert!(played[heard.len()..].iter().all(|sample| *sample == 0.0));
    assert_eq!(*app.room.opened.lock().unwrap(), ["headset", "headphones"]);
}

#[test]
fn nothing_is_kept_of_what_is_discarded_and_the_microphone_closes() {
    let mut app = App::new("headset", "headphones");
    app.record();
    app.say(60);
    app.ask(VoiceAsk::Stop { keep: false });
    app.closed();
    // The person signs out in the middle of the next one.
    app.record();
    app.say(60);
    app.voice.clear();
    app.closed();
    std::thread::sleep(Duration::from_millis(50));
    app.steps.extend(app.voice.news());
    assert!(!app.steps.iter().any(|step| matches!(step, Step::Attach { .. } | Step::Tell(VoiceNews::Recorded { .. }))));
    // So does one whose app is gone.
    app.record();
    app.say(60);
    let App { room, voice, .. } = app;
    drop(voice);
    let end = Instant::now() + Duration::from_secs(20);
    while room.microphones.load(Ordering::SeqCst) > 0 {
        assert!(Instant::now() < end, "the microphone stays open");
        std::thread::sleep(Duration::from_millis(5));
    }
    // Nothing is made of it at all.
    room.ready.store(60, Ordering::SeqCst);
    let (tell, told) = std::sync::mpsc::channel();
    let recorder = Recorder::start(Arc::new(Desk(room.clone())), None, move |news| {
        let _ = tell.send(news);
    });
    while !matches!(told.recv_timeout(Duration::from_secs(20)).unwrap(), Recording::Going(1)) {}
    recorder.stop(false);
    assert!(told.iter().all(|news| matches!(news, Recording::Going(_))));
}

#[test]
fn it_ends_by_itself_and_keeps_what_was_said() {
    // After five minutes.
    let mut app = App::new("headset", "headphones");
    app.record();
    app.room.ready.store(20_000, Ordering::SeqCst);
    let (_, seconds, note) = app.attached();
    assert_eq!(seconds, 300);
    assert!(note.unwrap().contains("5 minutes"));
    app.closed();
    // When the microphone is pulled out.
    let mut app = App::new("headset", "headphones");
    app.record();
    app.say(60);
    app.room.lost.store(true, Ordering::SeqCst);
    let (_, seconds, note) = app.attached();
    assert_eq!(seconds, 1);
    assert!(note.unwrap().contains("went away"));
    app.closed();
}

#[test]
fn the_person_is_told_why_there_is_nothing_to_send() {
    let mut app = App::new("headset", "headphones");
    app.record();
    app.say(10);
    app.ask(VoiceAsk::Stop { keep: true });
    assert_eq!(app.told(), VoiceNews::NotRecorded("That was too short for a voice message.".into()));
    // A microphone that is switched off gives silence: it is kept, and the person hears of it.
    app.room.quiet.store(true, Ordering::SeqCst);
    app.record();
    app.say(60);
    app.ask(VoiceAsk::Stop { keep: true });
    assert!(app.attached().2.unwrap().starts_with("Nothing was heard."));
    app.room.missing.store(true, Ordering::SeqCst);
    app.record();
    let VoiceNews::NotRecorded(why) = app.told() else { panic!() };
    assert!(why.contains("there are no devices"), "{why}");
}

#[test]
fn another_microphone_or_speaker_is_taken_when_the_chosen_one_is_gone() {
    let mut app = App::new("gone", "headphones");
    app.record();
    app.say(60);
    app.ask(VoiceAsk::Stop { keep: true });
    app.attached();
    assert_eq!(*app.room.opened.lock().unwrap(), ["system"]);
}

#[test]
fn what_cannot_be_played_says_so() {
    let mut app = App::new("headset", "headphones");
    let id = [4; 16];
    app.ask(VoiceAsk::Play { file: id, size: 9 });
    app.voice.fetched(&app.calls, id, &mut b"no sound".to_vec());
    let VoiceNews::Played { failed: Some(why), .. } = app.told() else { panic!() };
    assert!(why.contains("cannot be played"), "{why}");
    // It could not be fetched.
    app.ask(VoiceAsk::Play { file: id, size: 9 });
    let told = app.voice.fetched(&app.calls, id, &mut Vec::new()).unwrap();
    assert!(matches!(&told[..], [VoiceNews::Played { file, failed: Some(_) }] if *file == id), "{told:?}");
    // The person stopped waiting: the bytes that come late are not played.
    app.ask(VoiceAsk::Play { file: id, size: 9 });
    app.ask(VoiceAsk::Silence);
    assert_eq!(app.voice.fetched(&app.calls, id, &mut vec![1]), None);
}

#[test]
fn stopping_or_playing_another_ends_the_first() {
    let mut app = App::new("headset", "headphones");
    app.record();
    app.room.ready.store(14_000, Ordering::SeqCst);
    app.until("it is long", |_, steps| steps.contains(&Step::Tell(VoiceNews::Recording { seconds: 200 })).then_some(()));
    app.ask(VoiceAsk::Stop { keep: true });
    let (file, ..) = app.attached();
    for ask in [VoiceAsk::Silence, VoiceAsk::Record { room: ROOM.into() }, VoiceAsk::Play { file: [5; 16], size: 9 }] {
        app.steps.clear();
        app.room.heard.lock().unwrap().clear();
        app.room.room_for.store(100 * FRAME_SAMPLES, Ordering::SeqCst);
        app.ask(VoiceAsk::Play { file: [4; 16], size: file.len() as u64 });
        app.voice.fetched(&app.calls, [4; 16], &mut file.clone());
        app.until("it plays", |_, steps| steps.iter().any(|step| matches!(step, Step::Tell(VoiceNews::Playing { .. }))).then_some(()));
        app.ask(ask);
        app.steps.clear();
        app.ask(VoiceAsk::Stop { keep: false });
        app.closed();
        assert!(!app.steps.iter().any(|step| matches!(step, Step::Tell(VoiceNews::Playing { .. } | VoiceNews::Played { .. }))));
    }
}

/// A phone that asks the person for the microphone.
#[derive(Clone, Default)]
struct Phone {
    log: Arc<Mutex<Vec<&'static str>>>,
    allowed: Arc<AtomicBool>,
    asking: Arc<AtomicBool>,
}

impl PhoneSound for Phone {
    fn in_call(&self, on: bool) {
        self.log.lock().unwrap().push(if on { "call" } else { "no call" });
    }

    fn recording(&self, on: bool) {
        self.log.lock().unwrap().push(if on { "recording" } else { "no recording" });
    }

    fn may_listen(&self, ask: bool) -> bool {
        let allowed = self.allowed.load(Ordering::SeqCst);
        if ask && !allowed {
            self.asking.store(true, Ordering::SeqCst);
            self.log.lock().unwrap().push("ask");
        }
        allowed
    }

    fn unanswered(&self, what: Wanted) -> bool {
        what == Wanted::Microphone && self.asking.load(Ordering::SeqCst)
    }
}

#[test]
fn a_phone_asks_for_the_microphone_and_the_recording_waits_for_the_answer() {
    let phone = Phone::default();
    let desk = Desk::default();
    let room = desk.0.clone();
    let devices = PhoneDevices::new(Arc::new(phone.clone()), Arc::new(desk));
    let calls = CallDesk::new(Arc::new(devices), DeviceChoice::default());
    let mut app = App { room, calls, voice: VoiceDesk::new(Arc::new(|| {})), steps: Vec::new() };
    app.record();
    app.until("the person is asked", |_, _| phone.asking.load(Ordering::SeqCst).then_some(()));
    // They think about it, and are not asked again meanwhile.
    std::thread::sleep(Duration::from_millis(700));
    phone.allowed.store(true, Ordering::SeqCst);
    phone.asking.store(false, Ordering::SeqCst);
    app.say(60);
    app.ask(VoiceAsk::Stop { keep: true });
    app.attached();
    app.closed();
    app.until("the phone knows it is over", |_, _| (phone.log.lock().unwrap().last() == Some(&"no recording")).then_some(()));
    assert_eq!(*phone.log.lock().unwrap(), ["recording", "ask", "no recording"]);

    // They say no, and are asked again when they record the next time.
    phone.allowed.store(false, Ordering::SeqCst);
    for _ in 0..2 {
        phone.log.lock().unwrap().clear();
        app.steps.clear();
        app.record();
        app.until("the person is asked", |_, _| phone.asking.load(Ordering::SeqCst).then_some(()));
        phone.asking.store(false, Ordering::SeqCst);
        assert!(matches!(app.told(), VoiceNews::NotRecorded(_)));
        assert_eq!(phone.log.lock().unwrap()[..2], ["recording", "ask"]);
    }
}
