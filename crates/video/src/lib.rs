//! Cameras, screens and the codec for the pictures of a call (docs/CALLS.md, tasks T458 and T460). Whatever a camera does, the app sees
//! [`Frame`]s no larger than it asked for; an [`Encoder`] makes VP8 of them, which `crewcraft-call-media` carries, and a
//! [`Decoder`] makes an [`Image`] for the window of what came from somebody else.
//!
//! Owns: the lists of cameras and screens, an open [`Camera`] or [`Screen`], the codec's settings and its limits. The systems' cameras are
//! `kessel-video`'s, the codec is `vp8-encoder` and `vp8-decoder`; none compiles C, and none needs `unsafe` here.
//! Nothing here starts a thread of its own, and only [`Cameras::open_screen`] waits, for the person: encoding and decoding take milliseconds, so callers do them beside
//! whatever must not be held up.
//!
//! A camera can go away at any time. Nothing here reopens it: [`Camera::lost`] says so.

use std::sync::{Arc, mpsc};
use std::time::Duration;

use kessel_video::{
    CaptureConstraints, EndReason, FrameSource, Permission, PickOptions, PixelFormat, Planes, ScreenKind, ScreenSelection, SourceEvent, SystemConfig,
    VideoBackend, VideoError, VideoFrame,
};

/// The largest picture that is decoded, in pixels. What arrives is made by somebody else's app: this bounds the memory
/// one frame can ask for.
pub const MAX_PIXELS: u64 = 2_560 * 1_600;

/// Why there is no camera or screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// There is none, or not the one asked for.
    NoCamera,
    /// The system does not let this app use it.
    Denied,
    /// Another app has it.
    Busy,
    Other(String),
}

impl From<VideoError> for Error {
    fn from(error: VideoError) -> Self {
        match error {
            VideoError::NotFound | VideoError::DeviceLost => Self::NoCamera,
            VideoError::NoPermission => Self::Denied,
            VideoError::DeviceBusy => Self::Busy,
            other => Self::Other(other.to_string()),
        }
    }
}

/// One picture: planes of brightness and colour (I420), in one piece without gaps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    width: u32,
    height: u32,
    i420: Vec<u8>,
}

impl Frame {
    /// `None` unless `i420` is exactly a picture of this size, and the size is even and not nothing.
    pub fn new(width: u32, height: u32, i420: Vec<u8>) -> Option<Self> {
        let pixels = usize::try_from(u64::from(width) * u64::from(height)).ok()?;
        let fits = pixels > 0 && width.is_multiple_of(2) && height.is_multiple_of(2) && i420.len() == pixels.checked_mul(3)? / 2;
        fits.then_some(Self { width, height, i420 })
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// The same picture for a window.
    pub fn image(&self) -> Option<Image> {
        image(self.width, self.height, self.i420.clone())
    }
}

/// One picture for a window: four bytes a pixel, red, green, blue and opaque, row after row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

fn image(width: u32, height: u32, i420: Vec<u8>) -> Option<Image> {
    let planes = Planes::tight(PixelFormat::I420, width, height, i420).ok()?;
    let frame = VideoFrame::from_planes(planes, width, height, 0).ok()?;
    let rgba = kessel_video::convert(&frame, width, height, PixelFormat::Rgba).ok()?;
    Some(Image { width, height, rgba: tight(&rgba)? })
}

/// The pixels in one piece, without gaps.
fn tight(frame: &VideoFrame) -> Option<Vec<u8>> {
    Some(frame.planes()?.to_tight(frame.width, frame.height).data.to_vec())
}

/// A camera, as the system knows it and as it is called for people.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    pub id: String,
    pub name: String,
}

/// The largest pictures a camera should give, and how many a second.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Size {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}

/// A screen or a window that can be shown to others.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    pub id: String,
    /// The window's title, or the system's name for the screen.
    pub name: String,
    pub window: bool,
}

/// How a person says what to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Offer {
    /// Out of these.
    Listed(Vec<Source>),
    /// In a dialog of the system's, which [`Cameras::open_screen`] opens.
    SystemPicks,
}

/// The cameras and screens of this device. Asking for them may take seconds.
pub struct Cameras(Result<Arc<dyn VideoBackend>, Error>);

impl Cameras {
    pub fn system() -> Self {
        Self(kessel_video::system(SystemConfig::default()).map_err(Error::from))
    }

    /// The cameras of `backend`, for tests.
    pub fn of(backend: Arc<dyn VideoBackend>) -> Self {
        Self(Ok(backend))
    }

    fn backend(&self) -> Result<&Arc<dyn VideoBackend>, Error> {
        self.0.as_ref().map_err(Clone::clone)
    }

    pub fn list(&self) -> Result<Vec<Device>, Error> {
        Ok(self.backend()?.cameras().into_iter().map(|camera| Device { id: camera.id, name: camera.name }).collect())
    }

    /// Open the camera with this id, or the system's own choice. A system that asks the person first asks now, and the
    /// answer is [`Error::Denied`] until they allowed it.
    pub fn open(&self, id: Option<&str>, size: Size) -> Result<Camera, Error> {
        let backend = self.backend()?;
        match backend.camera_permission() {
            Permission::Denied | Permission::Restricted => return Err(Error::Denied),
            Permission::NotDetermined => {
                backend.request_camera_permission(Box::new(|_| {}));
                return Err(Error::Denied);
            }
            _ => {}
        }
        let source = backend.open_camera(id, CaptureConstraints::new(size.width, size.height, size.fps), kessel_video::no_wake())?;
        Ok(Camera(Pictures { source, backend: backend.clone(), most: (size.width, size.height), ended: None }))
    }

    /// What can be shown to others. A system with a dialog of its own is left to it: what the person chooses there needs
    /// no other permission, and on some systems it is the only way. Windows' and macOS' need a window of the app: macOS'
    /// is used when there is a `window`, Windows' never, as it asks for a handle to it.
    pub fn screens(&self, window: bool) -> Result<Offer, Error> {
        let can = self.backend()?.capabilities().screen;
        let dialog = can.system_picker && !cfg!(windows) && (window || !cfg!(target_os = "macos"));
        match (dialog, can.list) {
            (true, _) => Ok(Offer::SystemPicks),
            (false, true) => self.list_screens().map(Offer::Listed),
            _ => Err(Error::Other("this system does not offer its screens to apps".into())),
        }
    }

    /// The screens and then the windows there are.
    pub fn list_screens(&self) -> Result<Vec<Source>, Error> {
        let mut found = Vec::new();
        for source in self.allowed_screens()?.screen_sources()? {
            found.push(Source { id: source.id, name: source.title, window: source.kind != ScreenKind::Display });
        }
        found.sort_by_key(|source| source.window);
        Ok(found)
    }

    /// The backend once the person allowed the app to see the screen; a system that asks them asks now.
    fn allowed_screens(&self) -> Result<&Arc<dyn VideoBackend>, Error> {
        let backend = self.backend()?;
        match backend.screen_permission() {
            Permission::Denied | Permission::Restricted => Err(Error::Denied),
            Permission::NotDetermined => {
                backend.request_screen_permission(Box::new(|_| {}));
                Err(Error::Denied)
            }
            _ => Ok(backend),
        }
    }

    /// Open the screen or window with this id, or with `None` the one the person chooses in the system's dialog. This
    /// waits until they did, or until `given_up`; `None` when they chose nothing.
    pub fn open_screen(&self, id: Option<&str>, size: Size, given_up: &dyn Fn() -> bool) -> Result<Option<Screen>, Error> {
        let (backend, chosen) = match id {
            Some(id) => (self.allowed_screens()?, ScreenSelection::Listed(id.to_owned())),
            None => {
                let backend = self.backend()?;
                let (done, picked) = mpsc::channel();
                let mut offer = PickOptions::new();
                (offer.displays, offer.windows) = (true, true);
                backend.pick_screen(offer, Box::new(move |chosen| drop(done.send(chosen))));
                let chosen = loop {
                    match picked.recv_timeout(Duration::from_millis(50)) {
                        Ok(chosen) => break chosen,
                        Err(mpsc::RecvTimeoutError::Timeout) if !given_up() => {}
                        Err(_) => return Ok(None),
                    }
                };
                match chosen {
                    Err(VideoError::NotFound) => return Ok(None),
                    chosen => (backend, chosen?),
                }
            }
        };
        let mut wanted = CaptureConstraints::new(size.width, size.height, size.fps);
        wanted.cursor = true;
        let source = backend.open_screen(&chosen, wanted, kessel_video::no_wake())?;
        Ok(Some(Screen(Pictures { source, backend: backend.clone(), most: (size.width, size.height), ended: None })))
    }
}

/// Pictures that come from the system.
struct Pictures {
    source: Box<dyn FrameSource>,
    backend: Arc<dyn VideoBackend>,
    /// The largest picture that was asked for, which not every system keeps to.
    most: (u32, u32),
    ended: Option<EndReason>,
}

impl Pictures {
    /// The newest since the last call; older ones nobody took are dropped.
    fn frame(&mut self) -> Option<Frame> {
        while let Some(event) = self.source.try_event() {
            if let SourceEvent::Ended(why) = event {
                self.ended = Some(why);
            }
        }
        let mut newest = None;
        while let Some(frame) = self.source.try_recv() {
            newest = Some(frame);
        }
        let newest = newest?;
        let (width, height) = kessel_video::fit_within(newest.width, newest.height, self.most.0, self.most.1);
        let (width, height) = (width & !1, height & !1);
        let plain = self.backend.convert(&newest, width, height, PixelFormat::I420).ok()?;
        Frame::new(width, height, tight(&plain)?)
    }
}

/// An open camera. Dropping it closes it.
pub struct Camera(Pictures);

impl Camera {
    /// The newest picture since the last call.
    pub fn frame(&mut self) -> Option<Frame> {
        self.0.frame()
    }

    /// Whether it went away. It gives no more pictures then.
    pub fn lost(&self) -> bool {
        self.0.ended.is_some()
    }
}

/// Why nothing more comes from a screen or window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    /// The person stopped it, in a control of the system's.
    Stopped,
    /// The window was closed, or the screen is not there any more.
    Gone,
    /// The system does not allow it any more.
    Denied,
}

/// An open screen or window. Dropping it closes it.
pub struct Screen(Pictures);

impl Screen {
    /// The newest picture since the last call. Nothing comes while nothing changes there.
    pub fn frame(&mut self) -> Option<Frame> {
        self.0.frame()
    }

    pub fn ended(&self) -> Option<End> {
        self.0.ended.map(|why| match why {
            EndReason::UserStopped | EndReason::Closed => End::Stopped,
            EndReason::Revoked => End::Denied,
            _ => End::Gone,
        })
    }
}

/// Makes VP8 of one stream of pictures. Their size may change between any two.
pub struct Encoder {
    fps: u32,
    bits_per_second: u32,
    encoder: Option<vp8_encoder::Encoder>,
}

/// One encoded picture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Encoded {
    /// It needs none before it.
    pub keyframe: bool,
    pub data: Vec<u8>,
}

impl Encoder {
    pub fn new(fps: u32, bits_per_second: u32) -> Self {
        Self { fps, bits_per_second, encoder: None }
    }

    /// `frame` encoded, as a keyframe if `keyframe` is set, it is the first or its size is new. `None` when it was left
    /// out to keep to the bits there are, or cannot be encoded.
    pub fn encode(&mut self, frame: &Frame, keyframe: bool) -> Option<Encoded> {
        let (width, height) = frame.size();
        if self.encoder.as_ref().is_none_or(|encoder| (encoder.config().width, encoder.config().height) != (width, height)) {
            let config = vp8_encoder::EncoderConfig::new(width, height, self.fps, self.bits_per_second);
            self.encoder = vp8_encoder::Encoder::new(config).ok();
        }
        let picture = vp8_encoder::Picture::from_i420(&frame.i420, width, height)?;
        let encoded = self.encoder.as_mut()?.encode(&picture, keyframe).ok()??;
        Some(Encoded { keyframe: encoded.keyframe, data: encoded.data })
    }
}

/// A frame that could not be decoded: nothing more can be until a keyframe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Broken;

/// Makes pictures of one stream of VP8 frames, which may come from anybody.
pub struct Decoder(vp8_decoder::Decoder);

impl Default for Decoder {
    fn default() -> Self {
        let mut decoder = vp8_decoder::Decoder::new();
        decoder.set_max_pixels(MAX_PIXELS);
        Self(decoder)
    }
}

impl Decoder {
    /// The picture in `data`; `None` for a frame that is not to be shown.
    pub fn decode(&mut self, data: &[u8]) -> Result<Option<Image>, Broken> {
        match self.0.decode(data) {
            Ok(Some(picture)) => image(picture.width, picture.height, picture.to_i420()).map(Some).ok_or(Broken),
            Ok(None) => Ok(None),
            Err(_) => {
                self.0.reset();
                Err(Broken)
            }
        }
    }
}
