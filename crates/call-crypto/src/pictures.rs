//! A picture of a call as it travels: a person's camera or screen share, frame by frame (docs/CALLS.md, tasks T457 and
//! T370m). The apps (`crewcraft-call-media`) and a guest's browser make and open the same bytes with this.
//!
//! Each picture is a stream of its own under the sender key, with its own key id: SFrame makes another key and another
//! count of it, so voice, camera and screen share never use one counter twice, and the key that opens a frame says whose
//! it is and which of the two. The mark that says "I show this picture" is a stream of its own again, so that the media
//! server can keep a mark from somebody without their app missing a frame.
//!
//! What goes out is a readable beginning and then the whole frame, encrypted. A browser hands a frame to the code that
//! decrypts it only after it has looked for a keyframe itself, in what a VP8 frame begins with (RFC 7741 section 4.3), so
//! that much is there: whether it is a keyframe, and how large that one is. The encryption vouches for the beginning too.
//! It never looks like the start of a voice frame, whose key ids count from 1.

use crewcraft_media_pace::MARK;
use crewcraft_sframe::{CipherSuite, Error, Header, Key, Sender};

/// SFrame's cipher suite for call media, the same in every client.
pub const SUITE: CipherSuite = CipherSuite::Aes128GcmSha256;

const KEYFRAME: u8 = 0;
const LATER_FRAME: u8 = 1;
/// The tag, the start code and the size at the start of a VP8 keyframe.
const KEYFRAME_BEGINS: usize = 10;

/// The two pictures a person can show at the same time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Picture {
    Camera,
    Screen,
}

/// The key ids of one picture's streams, above the sender key's id, which the voice has.
const FRAMES: u64 = 1;
const MARKS: u64 = 3;

impl Picture {
    pub const ALL: [Self; 2] = [Self::Camera, Self::Screen];

    /// `None` for a sender key's id that leaves no room, which no call reaches: they are counted from 1.
    fn kid(self, stream: u64, kid: u64) -> Option<u64> {
        (kid >> 32 == 0).then_some(kid | (stream + self as u64) << 32)
    }
}

/// Whether a VP8 frame needs none before it.
pub fn is_keyframe(frame: &[u8]) -> bool {
    frame.first().is_some_and(|tag| tag & 1 == 0)
}

fn beginning(frame: &[u8]) -> Vec<u8> {
    match frame.get(3..KEYFRAME_BEGINS) {
        Some(about) if is_keyframe(frame) => [&[KEYFRAME; 3], about].concat(),
        _ => vec![LATER_FRAME],
    }
}

/// One picture of this person's, on its way out.
#[derive(Debug)]
pub struct PictureSender {
    frames: Sender,
    marks: Sender,
}

impl PictureSender {
    /// For `picture` under sender key `kid`, which is `base`.
    pub fn new(picture: Picture, kid: u64, base: &[u8]) -> Result<Self, Error> {
        let sender = |stream| Ok(Sender::new(Key::new(SUITE, picture.kid(stream, kid).ok_or(Error::BadKey)?, base)?));
        Ok(Self { frames: sender(FRAMES)?, marks: sender(MARKS)? })
    }

    /// `frame`, as an encoder made it. One with nothing in it says that there is no more of this picture.
    pub fn seal(&mut self, frame: &[u8]) -> Result<Vec<u8>, Error> {
        let mut out = beginning(frame);
        let sealed = self.frames.encrypt(&out, frame)?;
        out.extend(sealed);
        Ok(out)
    }

    pub fn mark(&mut self) -> Result<Vec<u8>, Error> {
        let mut out = vec![MARK];
        let sealed = self.marks.encrypt(&out, &[])?;
        out.extend(sealed);
        Ok(out)
    }
}

/// One person's sender key, for what they show.
#[derive(Debug)]
pub struct PictureKeys([(Picture, Key, Key); 2]);

/// What a [`Sealed`] frame turned out to be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Shown {
    /// The next frame, for the decoder that had the one before.
    Frame(Vec<u8>),
    Mark,
    /// There is no more of this picture.
    End,
}

/// A frame of somebody's picture, as it came.
#[derive(Debug, Clone, Copy)]
pub struct Sealed<'a> {
    beginning: &'a [u8],
    rest: &'a [u8],
    header: Header,
}

impl<'a> Sealed<'a> {
    /// `None` for what is no picture's, such as a voice.
    pub fn read(frame: &'a [u8]) -> Option<Self> {
        let length = match *frame.first()? {
            KEYFRAME => KEYFRAME_BEGINS,
            // A browser takes a mark for a frame that builds on another.
            LATER_FRAME | MARK => 1,
            _ => return None,
        };
        let (beginning, rest) = frame.split_at_checked(length)?;
        Some(Self { beginning, rest, header: Header::decode(rest).ok()?.0 })
    }

    /// The id of the sender key it is under.
    pub fn kid(&self) -> u64 {
        self.header.kid & u64::from(u32::MAX)
    }

    /// Its place among the frames, or among the marks, of its picture under that key.
    pub fn count(&self) -> u64 {
        self.header.ctr
    }
}

impl PictureKeys {
    pub fn new(kid: u64, base: &[u8]) -> Result<Self, Error> {
        let key = |picture: Picture, stream| Key::new(SUITE, picture.kid(stream, kid).ok_or(Error::BadKey)?, base);
        let both = |picture| Ok((picture, key(picture, FRAMES)?, key(picture, MARKS)?));
        let [camera, screen] = Picture::ALL;
        Ok(Self([both(camera)?, both(screen)?]))
    }

    /// `None` when this is not the key it is under, or it was changed on its way.
    pub fn open(&self, sealed: &Sealed) -> Option<(Picture, Shown)> {
        let Self(pictures) = self;
        pictures.iter().find_map(|(picture, frames, marks)| {
            let mark = marks.kid() == sealed.header.kid;
            let key = if mark { marks } else { frames };
            let data = key.decrypt(sealed.beginning, sealed.rest).ok()?;
            let shown = match (mark, data.is_empty()) {
                (true, _) => Shown::Mark,
                (false, true) => Shown::End,
                (false, false) => Shown::Frame(data),
            };
            Some((*picture, shown))
        })
    }
}
