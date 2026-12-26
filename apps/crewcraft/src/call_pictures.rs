//! The pictures of the call this app is in (docs/CALLS.md, task T458), beside its sound (`call_sound`, whose thread calls
//! [`Pictures::turn`] all the time).
//!
//! A picture takes milliseconds to encode or decode, and a voice waits for none of them: so one thread has the camera
//! and the encoder while the camera is on, and another decodes what the others show and puts it on the window's
//! [`CallStage`](crewcraft_ui_model::CallStage). The call's own thread only carries encoded frames between them and the
//! media session.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use crewcraft_call_media::{CallMedia, Picture, Seen};
use crewcraft_ui_model::{CallPicture, CallPicturesState, DeviceTrouble, PictureImage, StageOfCall};
use crewcraft_video::{Decoder, Encoder, Frame, Image, Size};

use crate::call_sound::{CallDesk, Device};

/// What a camera is asked for: large enough for a quarter of a window, and small enough for eight at a time.
pub const CAMERA_SIZE: Size = Size { width: 640, height: 480, fps: 15 };
/// The bits a second a camera is encoded to.
const CAMERA_BITS: u32 = 500_000;
/// How long the camera's thread sleeps between two looks at it.
const LOOK: Duration = Duration::from_millis(10);
/// Frames that wait to be decoded, at most: more, and the picture starts again with a keyframe.
const MAX_WAITING: usize = 60;

/// An open camera. Dropping it closes it.
pub trait CallCamera: Send {
    /// The newest picture, when there is a new one.
    fn frame(&mut self) -> Option<Frame>;
    fn lost(&self) -> bool;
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

/// What the camera's thread made.
enum Made {
    /// What the person sees of themselves, and what is sent: whether it is a keyframe, and the frame.
    Picture(Option<PictureImage>, Option<(bool, Vec<u8>)>),
    Trouble(Option<DeviceTrouble>),
}

/// The camera, while it is on. Dropping it closes the camera soon after.
struct Showing {
    stop: Arc<AtomicBool>,
    keyframe: Arc<AtomicBool>,
    /// A keyframe was asked for and none came yet.
    asked: bool,
    made: Receiver<Made>,
}

impl Showing {
    fn start(desk: Arc<CallDesk>) -> std::io::Result<Self> {
        let (stop, keyframe) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
        let (to_call, made) = mpsc::channel();
        let (stopped, wanted) = (stop.clone(), keyframe.clone());
        thread::Builder::new().name("crewcraft-camera".into()).spawn(move || {
            let mut camera: Device<dyn CallCamera> = Device::new(Instant::now());
            let mut encoder = Encoder::new(CAMERA_SIZE.fps, CAMERA_BITS);
            let mut told = None;
            while !stopped.load(Ordering::Acquire) {
                let devices = desk.devices();
                camera.turn(Instant::now(), None, |camera| camera.lost(), move |id| devices.camera(id));
                if camera.trouble != told {
                    told.clone_from(&camera.trouble);
                    let _ = to_call.send(Made::Trouble(told.clone()));
                }
                if let Some(frame) = camera.open.as_mut().and_then(|camera| camera.frame()) {
                    let encoded = encoder.encode(&frame, wanted.load(Ordering::Acquire));
                    if encoded.as_ref().is_some_and(|encoded| encoded.keyframe) {
                        wanted.store(false, Ordering::Release);
                    }
                    let encoded = encoded.map(|encoded| (encoded.keyframe, encoded.data));
                    let _ = to_call.send(Made::Picture(frame.image().map(plain), encoded));
                }
                thread::sleep(LOOK);
            }
        })?;
        Ok(Self { stop, keyframe, asked: false, made })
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
                    Seen::Gone { person, picture } => {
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
    watching: Option<Watching>,
    state: CallPicturesState,
    shown: BTreeSet<(String, CallPicture)>,
}

impl Pictures {
    pub fn new(desk: Arc<CallDesk>) -> Self {
        let stage = Arc::new(desk.stage().begin());
        Self { desk, stage, showing: None, watching: None, state: CallPicturesState::default(), shown: BTreeSet::new() }
    }

    /// Turn the camera on or off.
    pub fn camera(&mut self, now: Instant, media: &mut CallMedia, on: bool) {
        if on == self.state.camera_on {
            return;
        }
        (self.state.camera_on, self.state.camera) = (on, None);
        if on {
            match Showing::start(self.desk.clone()) {
                Ok(showing) => self.showing = Some(showing),
                Err(error) => self.state.camera = Some(DeviceTrouble::Other(error.to_string())),
            }
        } else {
            self.showing = None;
            let _ = media.hide(now, Picture::Camera);
            self.stage.remove(&(None, CallPicture::Camera));
        }
    }

    /// Carry what there is between the threads and the session.
    pub fn turn(&mut self, now: Instant, media: &mut CallMedia) {
        if let Some(showing) = &mut self.showing {
            if media.wants_keyframe(Picture::Camera) && !std::mem::replace(&mut showing.asked, true) {
                showing.keyframe.store(true, Ordering::Release);
            }
            for made in showing.made.try_iter() {
                match made {
                    Made::Trouble(trouble) => {
                        if trouble.is_some() {
                            self.stage.remove(&(None, CallPicture::Camera));
                        }
                        self.state.camera = trouble;
                    }
                    Made::Picture(image, encoded) => {
                        if let Some(image) = image {
                            self.stage.put((None, CallPicture::Camera), image);
                        }
                        if let Some((keyframe, data)) = encoded {
                            showing.asked &= !keyframe;
                            let _ = media.show(now, Picture::Camera, &data);
                        }
                    }
                }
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
                Seen::Gone { person, picture } => {
                    self.shown.remove(&(person.clone(), named(*picture)));
                }
                Seen::Frame { person, picture, .. } => {
                    self.shown.insert((person.clone(), named(*picture)));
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
        CallPicturesState { shown: self.shown.iter().cloned().collect(), ..self.state.clone() }
    }
}

/// The cameras of this device, for `call_sound::system_devices`. They are looked for when the first is needed.
#[derive(Default)]
pub struct SystemCameras(std::sync::Mutex<Option<Arc<crewcraft_video::Cameras>>>);

impl SystemCameras {
    pub fn open(&self, id: Option<&str>) -> Result<Box<dyn CallCamera>, DeviceTrouble> {
        let cameras =
            self.0.lock().unwrap_or_else(PoisonError::into_inner).get_or_insert_with(|| Arc::new(crewcraft_video::Cameras::system())).clone();
        Ok(Box::new(cameras.open(id, CAMERA_SIZE).map_err(trouble)?))
    }
}

fn trouble(error: crewcraft_video::Error) -> DeviceTrouble {
    match error {
        crewcraft_video::Error::NoCamera => DeviceTrouble::Missing,
        crewcraft_video::Error::Denied => DeviceTrouble::Denied,
        crewcraft_video::Error::Busy => DeviceTrouble::Other("another app is using it".into()),
        crewcraft_video::Error::Other(why) => DeviceTrouble::Other(why),
    }
}

impl CallCamera for crewcraft_video::Camera {
    fn frame(&mut self) -> Option<Frame> {
        crewcraft_video::Camera::frame(self)
    }

    fn lost(&self) -> bool {
        crewcraft_video::Camera::lost(self)
    }
}
