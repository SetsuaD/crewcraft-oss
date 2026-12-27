//! The pictures of the call this app is in (docs/CALLS.md, tasks T458 and T460), beside its sound (`call_sound`, whose thread calls
//! [`Pictures::turn`] all the time).
//!
//! A picture takes milliseconds to encode or decode, and a voice waits for none of them: so one thread has the camera
//! and the encoder while the camera is on, one has the screen while it is shared, and another decodes what the others show and puts it on the window's
//! [`CallStage`](crewcraft_ui_model::CallStage). The call's own thread only carries encoded frames between them and the
//! media session.
//!
//! The person's own screen is not put on the stage: showing it would change it, and so make the next picture of it.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use crewcraft_call_media::{CallMedia, Picture, Seen};
use crewcraft_ui_model::{
    CallPicture, CallPicturesState, DeviceChoice, DeviceTrouble, PictureImage, ScreenChoice, ScreenSource, ScreensOffered, SoundDevice, StageOfCall,
};
use crewcraft_video::{Cameras, Decoder, Encoder, End, Frame, Image, Offer, Screen, Size};

use crate::call_sound::{CallDesk, Device};

/// What a camera is asked for: large enough for a quarter of a window, and small enough for eight at a time.
pub const CAMERA_SIZE: Size = Size { width: 640, height: 480, fps: 15 };
/// The bits a second a camera is encoded to at most: fewer on a slow connection.
const CAMERA_BITS: u32 = 500_000;
/// What a screen is asked for: small writing stays readable, and most of the time little changes.
pub const SCREEN_SIZE: Size = Size { width: 1_920, height: 1_080, fps: 8 };
const SCREEN_BITS: u32 = 2_500_000;
/// A screen on which nothing changes is sent again after so long, because one that sends nothing counts as gone.
const STILL_THERE: Duration = Duration::from_secs(1);
/// Until so long after a change every picture is encoded again: a page of small writing is a large picture, which the
/// encoder has to make up for with the small ones after it, and they make it clearer.
const SETTLED: Duration = Duration::from_secs(2);
/// How long the camera's thread sleeps between two looks at it.
const LOOK: Duration = Duration::from_millis(10);
/// Frames that wait to be decoded, at most: more, and the picture starts again with a keyframe.
const MAX_WAITING: usize = 60;

/// An open camera. Dropping it closes it.
pub trait CallCamera: Send {
    /// The newest picture, when there is a new one.
    fn frame(&mut self) -> Option<Frame>;
    fn lost(&self) -> bool;
    /// Why it gives no pictures for now; they come again by themselves.
    fn waits(&self) -> Option<DeviceTrouble> {
        None
    }
    /// Whether it looks away from the person.
    fn away(&self) -> bool {
        false
    }
}

/// An open screen or window. Dropping it closes it.
pub trait CallScreen: Send {
    /// The newest picture, when there is a new one.
    fn frame(&mut self) -> Option<Frame>;
    /// Whether it is over, and if the person did not end it, why.
    fn ended(&self) -> Option<Option<DeviceTrouble>>;
}

fn plain(image: Image) -> PictureImage {
    PictureImage { width: image.width, height: image.height, rgba: image.rgba }
}

fn named(picture: Picture) -> CallPicture {
    match picture {
        Picture::Camera => CallPicture::Camera,
        Picture::Screen => CallPicture::Screen,
    }
}

/// What the thread of a camera or screen made.
enum Made {
    /// What the person sees of themselves, and what is sent: whether it is a keyframe, and the frame.
    Picture(Option<PictureImage>, Option<(bool, Vec<u8>)>),
    Trouble(Option<DeviceTrouble>),
    /// Whether the camera that is open looks away from the person, and the one to change to.
    Looks(bool, Option<SoundDevice>),
    /// Nothing more comes, and if the person did not end it, why.
    Over(Option<DeviceTrouble>),
}

/// The camera while it is on, or the screen while it is shared. Dropping it closes that soon after.
struct Showing {
    stop: Arc<AtomicBool>,
    keyframe: Arc<AtomicBool>,
    bits: Arc<AtomicU32>,
    /// A keyframe was asked for and none came yet.
    asked: bool,
    made: Receiver<Made>,
}

/// What such a thread works with.
struct Maker {
    stopped: Arc<AtomicBool>,
    wanted: Arc<AtomicBool>,
    /// The bits a second there are for it; 0 while the pictures before it are still on their way out.
    bits: Arc<AtomicU32>,
    to_call: Sender<Made>,
    encoder: Encoder,
}

impl Maker {
    fn stopped(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }

    fn tell(&self, made: Made) {
        // The call that is over does not listen, and stops this thread.
        let _ = self.to_call.send(made);
    }

    /// Whether something was made of `frame`: after a large picture the encoder leaves some out.
    fn encode(&mut self, frame: &Frame, own: Option<PictureImage>) -> bool {
        let bits = self.bits.load(Ordering::Acquire);
        if bits == 0 {
            self.tell(Made::Picture(own, None));
            return false;
        }
        self.encoder.set_bits(bits);
        let encoded = self.encoder.encode(frame, self.wanted.load(Ordering::Acquire));
        if encoded.as_ref().is_some_and(|encoded| encoded.keyframe) {
            self.wanted.store(false, Ordering::Release);
        }
        let made = encoded.is_some();
        self.tell(Made::Picture(own, encoded.map(|encoded| (encoded.keyframe, encoded.data))));
        made
    }

    fn camera(mut self, desk: &CallDesk) {
        let mut camera: Device<dyn CallCamera> = Device::new(Instant::now());
        let (mut told, mut looks) = (None, None);
        while !self.stopped() {
            let devices = desk.devices();
            camera.turn(Instant::now(), desk.choice().camera, |camera| camera.lost(), move |id| devices.camera(id));
            let trouble = camera.open.as_ref().and_then(|camera| camera.waits()).or_else(|| camera.trouble.clone());
            if trouble != told {
                told.clone_from(&trouble);
                self.tell(Made::Trouble(trouble));
            }
            let away = camera.open.as_ref().map(|camera| camera.away());
            if away.is_some() && away != looks {
                looks = away;
                self.tell(Made::Looks(away == Some(true), desk.devices().other_camera(away == Some(true))));
            }
            if let Some(frame) = camera.open.as_mut().and_then(|camera| camera.frame()) {
                self.encode(&frame, frame.image().map(plain));
            }
            thread::sleep(LOOK);
        }
    }

    fn screen(mut self, desk: &CallDesk, choice: &ScreenChoice) {
        let stopped = self.stopped.clone();
        let mut screen = match desk.devices().screen(choice, &move || stopped.load(Ordering::Acquire)) {
            Ok(Some(screen)) => screen,
            Ok(None) => return self.tell(Made::Over(None)),
            Err(trouble) => return self.tell(Made::Over(Some(trouble))),
        };
        let (mut last, mut changed, mut sent, mut next) = (None, Instant::now(), Instant::now(), Instant::now());
        while !self.stopped() {
            // The encoder counts its bits by pictures, so it gets them at its own pace.
            if Instant::now() >= next {
                next = Instant::now() + Duration::from_secs(1) / SCREEN_SIZE.fps;
                if let Some(new) = screen.frame() {
                    (last, changed) = (Some(new), Instant::now());
                }
                let wanted = self.wanted.load(Ordering::Acquire);
                if (wanted || changed.elapsed() < SETTLED || sent.elapsed() >= STILL_THERE)
                    && last.as_ref().is_some_and(|frame| self.encode(frame, None))
                {
                    sent = Instant::now();
                }
            }
            if let Some(why) = screen.ended() {
                return self.tell(Made::Over(why));
            }
            thread::sleep(LOOK);
        }
    }
}

impl Showing {
    fn start(name: &str, encoder: Encoder, bits: u32, work: impl FnOnce(Maker) + Send + 'static) -> std::io::Result<Self> {
        let (stop, keyframe) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
        let bits = Arc::new(AtomicU32::new(bits));
        let (to_call, made) = mpsc::channel();
        let maker = Maker { stopped: stop.clone(), wanted: keyframe.clone(), bits: bits.clone(), to_call, encoder };
        thread::Builder::new().name(name.into()).spawn(move || work(maker))?;
        Ok(Self { stop, keyframe, bits, asked: false, made })
    }

    /// Ask for a keyframe when somebody needs one, and take what was made; what has to be sent goes to `media`.
    fn turn(&mut self, now: Instant, media: &mut CallMedia, picture: Picture) -> Vec<Made> {
        let most = if picture == Picture::Camera { CAMERA_BITS } else { SCREEN_BITS };
        self.bits.store(media.bits(picture).min(most), Ordering::Release);
        if media.wants_keyframe(picture) && !std::mem::replace(&mut self.asked, true) {
            self.keyframe.store(true, Ordering::Release);
        }
        let mut made: Vec<_> = self.made.try_iter().collect();
        for made in &mut made {
            if let Made::Picture(_, encoded) = made
                && let Some((keyframe, data)) = encoded.take()
            {
                self.asked &= !keyframe;
                let _ = media.show(now, picture, &data);
            }
        }
        made
    }
}

impl Drop for Showing {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

/// The thread that decodes what the others show. It ends when this is dropped.
struct Watching {
    seen: Sender<Seen>,
    waiting: Arc<AtomicUsize>,
    broken: Receiver<(String, Picture)>,
}

impl Watching {
    fn start(stage: Arc<StageOfCall>) -> std::io::Result<Self> {
        let (seen, queue) = mpsc::channel();
        let (to_call, broken) = mpsc::channel();
        let waiting = Arc::new(AtomicUsize::new(0));
        let left = waiting.clone();
        thread::Builder::new().name("crewcraft-pictures".into()).spawn(move || {
            let mut decoders: BTreeMap<(String, Picture), Decoder> = BTreeMap::new();
            for seen in queue {
                match seen {
                    Seen::Frame { person, picture, data } => {
                        left.fetch_sub(1, Ordering::AcqRel);
                        match decoders.entry((person.clone(), picture)).or_default().decode(&data) {
                            Ok(Some(image)) => stage.put((Some(person), named(picture)), plain(image)),
                            Ok(None) => {}
                            Err(_) => {
                                let _ = to_call.send((person, picture));
                            }
                        }
                    }
                    Seen::Gone { person, picture } | Seen::NoRoom { person, picture } => {
                        decoders.remove(&(person.clone(), picture));
                        stage.remove(&(Some(person), named(picture)));
                    }
                }
            }
        })?;
        Ok(Self { seen, waiting, broken })
    }
}

/// The pictures of one call.
pub struct Pictures {
    desk: Arc<CallDesk>,
    stage: Arc<StageOfCall>,
    showing: Option<Showing>,
    sharing: Option<Showing>,
    watching: Option<Watching>,
    state: CallPicturesState,
    /// The camera to change to.
    other_camera: Option<SoundDevice>,
    shown: BTreeSet<(String, CallPicture)>,
    no_room: BTreeSet<(String, CallPicture)>,
}

impl Pictures {
    pub fn new(desk: Arc<CallDesk>) -> Self {
        let stage = Arc::new(desk.stage().begin());
        if !desk.devices().chosen_here() {
            // A phone's calls begin with the camera that faces the person.
            desk.choose(DeviceChoice { camera: None, ..desk.choice() });
        }
        let state = CallPicturesState::default();
        Self {
            desk,
            stage,
            showing: None,
            sharing: None,
            watching: None,
            state,
            other_camera: None,
            shown: BTreeSet::new(),
            no_room: BTreeSet::new(),
        }
    }

    /// Turn the camera on or off.
    pub fn camera(&mut self, now: Instant, media: &mut CallMedia, on: bool) {
        if on == self.state.camera_on {
            return;
        }
        (self.state.camera_on, self.state.camera) = (on, None);
        (self.state.camera_away, self.state.other_camera, self.other_camera) = (false, false, None);
        if on {
            let desk = self.desk.clone();
            match Showing::start("crewcraft-camera", Encoder::new(CAMERA_SIZE.fps, CAMERA_BITS), CAMERA_BITS, move |maker| maker.camera(&desk)) {
                Ok(showing) => self.showing = Some(showing),
                Err(error) => self.state.camera = Some(DeviceTrouble::Other(error.to_string())),
            }
        } else {
            self.showing = None;
            let _ = media.hide(now, Picture::Camera);
            self.stage.remove(&(None, CallPicture::Camera));
        }
    }

    /// Change to the camera on the other side of the phone: the thread of the camera follows the choice.
    pub fn change_camera(&mut self) {
        if let Some(other) = &self.other_camera {
            self.desk.choose(DeviceChoice { camera: Some(other.clone()), ..self.desk.choice() });
        }
    }

    /// Share a screen or window, another than before too, or stop.
    pub fn screen(&mut self, now: Instant, media: &mut CallMedia, share: Option<ScreenChoice>) {
        self.stop_sharing(now, media);
        self.state.screen = None;
        let Some(choice) = share else { return };
        let desk = self.desk.clone();
        match Showing::start("crewcraft-screen", Encoder::of_a_screen(SCREEN_SIZE.fps, SCREEN_BITS), SCREEN_BITS, move |maker| {
            maker.screen(&desk, &choice)
        }) {
            Ok(sharing) => {
                self.sharing = Some(sharing);
            }
            Err(error) => self.state.screen = Some(DeviceTrouble::Other(error.to_string())),
        }
    }

    fn stop_sharing(&mut self, now: Instant, media: &mut CallMedia) {
        if self.sharing.take().is_some() {
            let _ = media.hide(now, Picture::Screen);
        }
        (self.state.screen_on, self.state.screen_waits) = (false, None);
    }

    /// Carry what there is between the threads and the session.
    pub fn turn(&mut self, now: Instant, media: &mut CallMedia) {
        for made in self.showing.as_mut().map(|showing| showing.turn(now, media, Picture::Camera)).unwrap_or_default() {
            match made {
                Made::Trouble(trouble) | Made::Over(trouble) => {
                    // Another one that is used instead gives pictures too.
                    if !matches!(trouble, None | Some(DeviceTrouble::Instead(_))) {
                        self.stage.remove(&(None, CallPicture::Camera));
                    }
                    self.state.camera = trouble;
                }
                Made::Looks(away, other) => {
                    (self.state.camera_away, self.state.other_camera, self.other_camera) = (away, other.is_some(), other);
                }
                Made::Picture(Some(image), _) => self.stage.put((None, CallPicture::Camera), image),
                Made::Picture(None, _) => {}
            }
        }
        for made in self.sharing.as_mut().map(|sharing| sharing.turn(now, media, Picture::Screen)).unwrap_or_default() {
            match made {
                Made::Over(why) => {
                    self.stop_sharing(now, media);
                    self.state.screen = why;
                }
                // Before the first picture the person may still be choosing.
                _ if !self.state.screen_on => {
                    self.state.screen_on = true;
                    self.state.screen_waits =
                        self.shown.iter().find(|(_, picture)| *picture == CallPicture::Screen).map(|(person, _)| person.clone());
                }
                _ => {}
            }
        }
        let seen = media.watch(now);
        if !seen.is_empty() && self.watching.is_none() {
            self.watching = Watching::start(self.stage.clone()).ok();
        }
        let Some(watching) = &self.watching else { return };
        for (person, picture) in watching.broken.try_iter() {
            media.broken(&person, picture);
        }
        for seen in seen {
            match &seen {
                Seen::NoRoom { person, picture } => {
                    self.shown.insert((person.clone(), named(*picture)));
                    self.no_room.insert((person.clone(), named(*picture)));
                }
                Seen::Gone { person, picture } => {
                    self.shown.remove(&(person.clone(), named(*picture)));
                    self.no_room.remove(&(person.clone(), named(*picture)));
                    if *picture == Picture::Screen && self.state.screen_waits.as_ref() == Some(person) {
                        self.state.screen_waits = None;
                    }
                }
                Seen::Frame { person, picture, .. } => {
                    self.shown.insert((person.clone(), named(*picture)));
                    self.no_room.remove(&(person.clone(), named(*picture)));
                    if watching.waiting.load(Ordering::Acquire) >= MAX_WAITING {
                        media.broken(person, *picture);
                        continue;
                    }
                    watching.waiting.fetch_add(1, Ordering::AcqRel);
                }
            }
            let _ = watching.seen.send(seen);
        }
    }

    pub fn state(&self) -> CallPicturesState {
        CallPicturesState { shown: self.shown.iter().cloned().collect(), no_room: self.no_room.iter().cloned().collect(), ..self.state.clone() }
    }
}

/// The cameras and screens of this device, for `call_sound::system_devices`. They are looked for when the first is needed.
#[derive(Default)]
pub struct SystemCameras(std::sync::Mutex<Option<Arc<Cameras>>>);

impl SystemCameras {
    fn found(&self) -> Arc<Cameras> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).get_or_insert_with(|| Arc::new(Cameras::system())).clone()
    }

    /// None when they cannot be listed: a call says why when a camera is turned on.
    pub fn list(&self) -> Vec<SoundDevice> {
        let found = self.found().list().unwrap_or_default();
        found.into_iter().map(|crewcraft_video::Device { id, name }| SoundDevice { id, name }).collect()
    }

    pub fn open(&self, id: Option<&str>) -> Result<Box<dyn CallCamera>, DeviceTrouble> {
        Ok(Box::new(self.found().open(id, CAMERA_SIZE).map_err(trouble)?))
    }

    pub fn other(&self, away: bool) -> Option<SoundDevice> {
        self.found().other(away).map(|crewcraft_video::Device { id, name }| SoundDevice { id, name })
    }

    pub fn screens(&self, window: bool) -> Result<ScreensOffered, DeviceTrouble> {
        Ok(match self.found().screens(window).map_err(trouble)? {
            Offer::SystemPicks => ScreensOffered::SystemPicks,
            Offer::Listed(sources) => {
                ScreensOffered::Listed(sources.into_iter().map(|from| ScreenSource { id: from.id, name: from.name, window: from.window }).collect())
            }
        })
    }

    pub fn screen(&self, choice: &ScreenChoice, given_up: &dyn Fn() -> bool) -> Result<Option<Box<dyn CallScreen>>, DeviceTrouble> {
        let id = match choice {
            ScreenChoice::Listed(id) => Some(id.as_str()),
            ScreenChoice::SystemPicks => None,
        };
        let screen = self.found().open_screen(id, SCREEN_SIZE, given_up).map_err(trouble)?;
        Ok(screen.map(|screen| Box::new(screen) as Box<dyn CallScreen>))
    }
}

fn trouble(error: crewcraft_video::Error) -> DeviceTrouble {
    match error {
        crewcraft_video::Error::NoCamera => DeviceTrouble::Missing,
        crewcraft_video::Error::Denied => DeviceTrouble::Denied,
        crewcraft_video::Error::Asking => DeviceTrouble::Asking,
        crewcraft_video::Error::Busy => DeviceTrouble::Other("another app is using it".into()),
        crewcraft_video::Error::Other(why) => DeviceTrouble::Other(why),
    }
}

impl CallScreen for Screen {
    fn frame(&mut self) -> Option<Frame> {
        Screen::frame(self)
    }

    fn ended(&self) -> Option<Option<DeviceTrouble>> {
        Screen::ended(self).map(|why| match why {
            End::Stopped => None,
            End::Gone => Some(DeviceTrouble::Missing),
            End::Denied => Some(DeviceTrouble::Denied),
        })
    }
}

impl CallCamera for crewcraft_video::Camera {
    fn frame(&mut self) -> Option<Frame> {
        crewcraft_video::Camera::frame(self)
    }

    fn lost(&self) -> bool {
        crewcraft_video::Camera::lost(self)
    }

    fn waits(&self) -> Option<DeviceTrouble> {
        crewcraft_video::Camera::waits(self).map(trouble)
    }

    fn away(&self) -> bool {
        crewcraft_video::Camera::away(self)
    }
}
