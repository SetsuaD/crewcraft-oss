//! Cameras, screens and the codec for the pictures of a call (docs/CALLS.md, tasks T458, T460 and T461). Whatever a camera does, the app sees
//! [`Frame`]s no larger than it asked for; an [`Encoder`] makes VP8 of them, which `crewcraft-call-media` carries, and a
//! [`Decoder`] makes an [`Image`] for the window of what came from somebody else.
//!
//! Owns: the lists of cameras and screens, an open [`Camera`] or [`Screen`], the codec's settings and its limits. The systems' cameras are
//! `kessel-video`'s, the codec is `vp8-encoder` and `vp8-decoder`; none compiles C, and none needs `unsafe` here.
//! Nothing here starts a thread of its own, and only [`Cameras::open_screen`] waits, for the person: encoding and decoding take milliseconds, so callers do them beside
//! whatever must not be held up.
//!
//! A camera can go away at any time. Nothing here reopens it: [`Camera::lost`] says so. One that only waits, as on a phone
//! while another app is in front, goes on by itself: [`Camera::waits`].
//!
//! Android tells an app, and not a library, that it is behind another one and which way the phone is turned: the app says
//! it here ([`app_behind`], [`phone_turned`]). The other systems are asked by the library.

use std::sync::{Arc, LazyLock, mpsc};
use std::time::{Duration, Instant};

use kessel_video::{
    AndroidContext, CameraInfo, CaptureConstraints, EndReason, Facing, FrameSource, Interruption, Permission, PickOptions, PixelFormat, Planes,
    ScreenKind, ScreenSelection, SourceEvent, SystemConfig, VideoBackend, VideoError, VideoFrame,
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
    /// The system is asking the person whether this app may use it.
    Asking,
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
            VideoError::ShutDown => behind(),
            other => Self::Other(other.to_string()),
        }
    }
}

fn behind() -> Error {
    Error::Other("another app is in front".into())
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

    /// The brightness of every fourth pixel both ways, a square of 16 by 16 pixels after the other.
    fn glance(&self) -> Vec<[u8; 16]> {
        let (width, height) = (self.width as usize, self.height as usize);
        let rows: Vec<&[u8]> = self.i420.chunks_exact(width).take(height).collect();
        let square = |down: usize, right: usize| {
            std::array::from_fn(|n| rows.get(down * 16 + n / 4 * 4).and_then(|row| row.get(right * 16 + n % 4 * 4)).copied().unwrap_or_default())
        };
        (0..height / 16).flat_map(|down| (0..width / 16).map(move |right| (down, right))).map(|(down, right)| square(down, right)).collect()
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

impl Size {
    /// How large a picture becomes that may be this large. One that stands upright, as a phone's does, may be as large as
    /// one that lies.
    pub fn fitted(self, width: u32, height: u32) -> (u32, u32) {
        let (long, short) = (self.width.max(self.height), self.width.min(self.height));
        let (across, down) = if width < height { (short, long) } else { (long, short) };
        let (width, height) = kessel_video::fit_within(width, height, across, down);
        (width & !1, height & !1)
    }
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
pub struct Cameras {
    backend: Result<Arc<dyn VideoBackend>, Error>,
    phone: bool,
}

/// What Android told the app. There is one app in a process.
static PHONE: LazyLock<AndroidContext> = LazyLock::new(AndroidContext::default);

/// Android: another app is in front from now on, or this one again. A camera that is open waits meanwhile
/// ([`Camera::waits`]), and none opens.
pub fn app_behind(behind: bool) {
    PHONE.set_background(behind);
}

/// Android: how far the phone is turned, clockwise and in degrees. The pictures are turned upright for it.
pub fn phone_turned(degrees: u32) {
    PHONE.set_device_orientation(degrees);
}

impl Cameras {
    pub fn system() -> Self {
        let mut config = SystemConfig::default();
        config.android = Some(PHONE.clone());
        let phone = cfg!(any(target_os = "android", target_os = "ios"));
        Self { backend: kessel_video::system(config).map_err(Error::from), phone }
    }

    /// The cameras of `backend`, for tests.
    pub fn of(backend: Arc<dyn VideoBackend>) -> Self {
        Self { backend: Ok(backend), phone: false }
    }

    /// The cameras of `backend` as those of a phone, for tests.
    pub fn of_a_phone(backend: Arc<dyn VideoBackend>) -> Self {
        Self { backend: Ok(backend), phone: true }
    }

    fn backend(&self) -> Result<&Arc<dyn VideoBackend>, Error> {
        self.backend.as_ref().map_err(Clone::clone)
    }

    /// The cameras to choose from. A phone has several on a side, for near and far: the first of each side is offered, and
    /// before the others the one that faces the person.
    fn offered(&self) -> Result<Vec<CameraInfo>, Error> {
        let all = self.backend()?.cameras();
        let sides = [(Facing::Front, "Front camera"), (Facing::Back, "Back camera")];
        let sides: Vec<_> = sides
            .into_iter()
            .filter(|_| self.phone)
            .filter_map(|(side, name)| {
                let mut camera = all.iter().find(|camera| camera.facing == side)?.clone();
                camera.name = name.to_owned();
                Some(camera)
            })
            .collect();
        Ok(if sides.is_empty() { all } else { sides })
    }

    pub fn list(&self) -> Result<Vec<Device>, Error> {
        Ok(self.offered()?.into_iter().map(device).collect())
    }

    /// On a phone, the camera on the other side than the one that looks `away` from the person, or towards them.
    pub fn other(&self, away: bool) -> Option<Device> {
        let mut offered = self.offered().ok().filter(|_| self.phone)?.into_iter();
        offered.find(|camera| looks_away(camera) != away).map(device)
    }

    /// Open the camera with this id, or the system's own choice, which on a phone is the one that faces the person. A
    /// system that asks the person first asks now, and the answer is [`Error::Asking`] until they gave theirs. On Android
    /// the app has to ask.
    pub fn open(&self, id: Option<&str>, size: Size) -> Result<Camera, Error> {
        let backend = self.backend()?;
        match backend.camera_permission() {
            Permission::Denied | Permission::Restricted => return Err(Error::Denied),
            // The library cannot see it there; opening says when it is not allowed.
            Permission::NotDetermined if cfg!(target_os = "android") => {}
            Permission::NotDetermined => {
                backend.request_camera_permission(Box::new(|_| {}));
                return Err(Error::Asking);
            }
            _ => {}
        }
        let mut offered = if self.phone { self.offered()? } else { Vec::new() }.into_iter();
        let camera = offered.find(|camera| id.is_none_or(|id| camera.id == id));
        let id = camera.as_ref().map(|camera| camera.id.as_str()).or(id);
        let source = backend.open_camera(id, CaptureConstraints::new(size.width, size.height, size.fps), kessel_video::no_wake())?;
        Ok(Camera { pictures: Pictures::new(source, backend, size), away: camera.is_some_and(|camera| looks_away(&camera)) })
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
        Ok(Some(Screen(Pictures::new(source, backend, size))))
    }
}

fn device(camera: CameraInfo) -> Device {
    Device { id: camera.id, name: camera.name }
}

fn looks_away(camera: &CameraInfo) -> bool {
    camera.facing == Facing::Back
}

/// Pictures that come from the system.
struct Pictures {
    source: Box<dyn FrameSource>,
    backend: Arc<dyn VideoBackend>,
    /// The largest picture that was asked for, which not every system keeps to.
    most: Size,
    ended: Option<EndReason>,
    paused: Option<Interruption>,
}

impl Pictures {
    fn new(source: Box<dyn FrameSource>, backend: &Arc<dyn VideoBackend>, most: Size) -> Self {
        Self { source, backend: backend.clone(), most, ended: None, paused: None }
    }

    /// The newest since the last call; older ones nobody took are dropped.
    fn frame(&mut self) -> Option<Frame> {
        while let Some(event) = self.source.try_event() {
            match event {
                SourceEvent::Ended(why) => self.ended = Some(why),
                SourceEvent::Interrupted(why) => self.paused = Some(why),
                SourceEvent::Resumed => self.paused = None,
                _ => {}
            }
        }
        let mut newest = None;
        while let Some(frame) = self.source.try_recv() {
            newest = Some(frame);
        }
        let newest = newest?;
        let (width, height) = self.most.fitted(newest.width, newest.height);
        let plain = self.backend.convert(&newest, width, height, PixelFormat::I420).ok()?;
        Frame::new(width, height, tight(&plain)?)
    }
}

/// An open camera. Dropping it closes it.
pub struct Camera {
    pictures: Pictures,
    away: bool,
}

impl Camera {
    /// The newest picture since the last call.
    pub fn frame(&mut self) -> Option<Frame> {
        self.pictures.frame()
    }

    /// Whether it went away. It gives no more pictures then.
    pub fn lost(&self) -> bool {
        self.pictures.ended.is_some()
    }

    /// Why there are no pictures for now. They come again by themselves.
    pub fn waits(&self) -> Option<Error> {
        self.pictures.paused.map(|why| match why {
            Interruption::Background => behind(),
            Interruption::InUseByAnother => Error::Busy,
            Interruption::Thermal => Error::Other("the device is too hot".into()),
            _ => Error::Other("the system stopped it for now".into()),
        })
    }

    /// Whether it looks away from the person, as the one on the back of a phone does.
    pub fn away(&self) -> bool {
        self.away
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

/// Makes VP8 of one stream of pictures. Their size may change between any two. With few bits it makes them smaller: large
/// ones would be a blur, or most of them would be left out.
pub struct Encoder {
    fps: u32,
    bits_per_second: u32,
    /// Which of [`SMALLER`] the pictures are now.
    smaller: usize,
    encoder: Option<vp8_encoder::Encoder>,
    page: Option<Page>,
}

/// The parts of its width and height that a picture is made smaller to.
const SMALLER: [(u32, u32); 4] = [(1, 1), (2, 3), (1, 2), (1, 3)];
/// The pixels that one bit is enough for.
const PIXELS_PER_BIT: u64 = 18;

/// How a screen looked, and since when it is about the same.
struct Page {
    glance: Vec<[u8; 16]>,
    since: Instant,
}

/// A pixel is another one when its brightness differs by more than this.
const ANOTHER: u8 = 24;
/// A screen that stayed about the same for so long is at its finest.
const FINE: Duration = Duration::from_secs(1);

impl Page {
    /// Take in how the screen looks now. Returns whether it is a new page after one that stayed: more than half of it is
    /// another.
    fn turned(&mut self, glance: Vec<[u8; 16]>, now: Instant) -> bool {
        let another = |(one, other): (&[u8; 16], &[u8; 16])| one.iter().zip(other).any(|(one, other)| one.abs_diff(*other) > ANOTHER);
        let changed = self.glance.iter().zip(&glance).filter(|squares| another(*squares)).count();
        let new = changed * 2 > glance.len();
        let fine = now.saturating_duration_since(self.since) >= FINE;
        self.glance = glance;
        if new {
            self.since = now;
        }
        new && fine
    }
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
        Self { fps, bits_per_second, smaller: 0, encoder: None, page: None }
    }

    /// One for a screen. What stays on it gets finer and finer, and a whole new page made as fine as the last one was
    /// takes several times as much as one that starts anew (T464). So such a page is a keyframe.
    pub fn of_a_screen(fps: u32, bits_per_second: u32) -> Self {
        Self { page: Some(Page { glance: Vec::new(), since: Instant::now() }), ..Self::new(fps, bits_per_second) }
    }

    /// Keep to so many bits a second from now on.
    pub fn set_bits(&mut self, bits_per_second: u32) {
        if self.bits_per_second != bits_per_second {
            self.bits_per_second = bits_per_second;
            if let Some(encoder) = &mut self.encoder {
                encoder.set_rates(bits_per_second, self.fps);
            }
        }
    }

    /// The size at which there are enough bits for a picture of `width` by `height`. It grows again only when there are
    /// some more than enough: each new size starts with a keyframe.
    fn sized(&mut self, width: u32, height: u32) -> (u32, u32) {
        let part = |(over, under): (u32, u32)| {
            if over == under { (width, height) } else { ((width * over / under).max(2) & !1, (height * over / under).max(2) & !1) }
        };
        let enough = |bits: u32| {
            let fits = |of: &(u32, u32)| {
                let (width, height) = part(*of);
                u64::from(width) * u64::from(height) * u64::from(self.fps) <= u64::from(bits) * PIXELS_PER_BIT
            };
            SMALLER.iter().position(fits).unwrap_or(SMALLER.len() - 1)
        };
        self.smaller = enough(self.bits_per_second).max(self.smaller.min(enough(self.bits_per_second / 5 * 4)));
        SMALLER.get(self.smaller).map_or((width, height), |of| part(*of))
    }

    /// `frame` encoded, as a keyframe if `keyframe` is set, it is the first or its size is new. `None` when it was left
    /// out to keep to the bits there are, or cannot be encoded.
    pub fn encode(&mut self, frame: &Frame, keyframe: bool) -> Option<Encoded> {
        let (width, height) = frame.size();
        let keyframe = self.page.as_mut().is_some_and(|page| page.turned(frame.glance(), Instant::now())) || keyframe;
        let picture = vp8_encoder::Picture::from_i420(&frame.i420, width, height)?;
        let size = self.sized(width, height);
        let mut small = Vec::new();
        let picture = if size == (width, height) {
            picture
        } else {
            vp8_encoder::scale_i420(&picture, size.0, size.1, &mut small);
            vp8_encoder::Picture::from_i420(&small, size.0, size.1)?
        };
        let (width, height) = size;
        if self.encoder.as_ref().is_none_or(|encoder| (encoder.config().width, encoder.config().height) != (width, height)) {
            let config = vp8_encoder::EncoderConfig::new(width, height, self.fps, self.bits_per_second);
            self.encoder = vp8_encoder::Encoder::new(config).ok();
        }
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
