//! The pictures of a call: this person's camera and screen share out, the others' in (docs/CALLS.md, task T457). What is
//! passed on here is VP8 frames as an encoder makes them and a decoder takes them; cameras and codecs are the caller's.
//!
//! Each picture is a stream of its own under the sender key, with its own key id ([`Picture::kid`]): SFrame makes another
//! key and another count of it, so voice, camera and screen share never use one counter twice, and the key that opens a
//! frame says whose it is and which of the two. The media server can neither read a frame nor pass one off as another's.
//!
//! A frame builds on the one before, up to the last keyframe. The counters show when one is missing: nothing is handed on
//! then until a keyframe is here, which is asked for.
//!
//! Beside the frames goes a mark each second, a frame of one byte. The media server passes it on to those whose connection
//! has no room for the picture too, so that their app can say so.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use crewcraft_sframe::{Header, Key, Sender};
use str0m::media::Mid;
use zeroize::Zeroizing;

use crate::{Error, SUITE};

/// Keys held for one person: the one they send under, and the one before while its last frames arrive.
const KEYS: usize = 2;
/// The least time between two requests for a keyframe of one picture.
const ASK_AGAIN: Duration = Duration::from_millis(500);
/// A picture nothing came of for so long is over. Whoever shows one sends at least a frame each second.
const OVER: Duration = Duration::from_secs(5);
/// A picture of which nothing but marks comes for so long has no room on this connection.
const NO_ROOM: Duration = Duration::from_secs(3);
/// The mark, and how often it goes out. No VP8 frame is so short.
const MARK: &[u8] = &[1];
const MARKS: Duration = Duration::from_secs(1);

/// The two pictures a person can show at the same time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Picture {
    Camera,
    Screen,
}

impl Picture {
    pub const ALL: [Self; 2] = [Self::Camera, Self::Screen];

    /// The key id of this picture under sender key `kid`; the voice has `kid` itself. `None` for one that leaves no room,
    /// which no call reaches: they are counted from 1.
    fn kid(self, kid: u64) -> Option<u64> {
        (kid >> 32 == 0).then_some(kid | (self as u64 + 1) << 32)
    }

    /// The picture, and the sender key's id, that a frame's key id stands for.
    fn of(kid: u64) -> Option<(Self, u64)> {
        let picture = Self::ALL.into_iter().find(|picture| kid >> 32 == *picture as u64 + 1)?;
        Some((picture, kid & u64::from(u32::MAX)))
    }
}

/// What there is to see of the others.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Seen {
    /// The next frame of `person`'s picture, for the decoder that had the ones before. The first is a keyframe.
    Frame { person: String, picture: Picture, data: Vec<u8> },
    /// `person` shows this picture, but this connection is too slow for it. It comes again when there is room.
    NoRoom { person: String, picture: Picture },
    /// `person` shows this picture no more.
    Gone { person: String, picture: Picture },
}

/// Whether a VP8 frame needs none before it.
fn is_keyframe(frame: &[u8]) -> bool {
    frame.first().is_some_and(|tag| tag & 1 == 0)
}

/// One picture of this person's on its way out.
struct Outgoing {
    sender: Option<Sender>,
    /// Something of it went out, and not that it is over.
    begun: bool,
    /// Somebody needs a keyframe.
    wanted: bool,
    /// When the last mark went out.
    marked: Option<Instant>,
}

impl Default for Outgoing {
    fn default() -> Self {
        Self { sender: None, begun: false, wanted: true, marked: None }
    }
}

#[derive(Default)]
pub(crate) struct Pictures([Outgoing; 2]);

impl Pictures {
    fn get(&mut self, picture: Picture) -> &mut Outgoing {
        let [camera, screen] = &mut self.0;
        match picture {
            Picture::Camera => camera,
            Picture::Screen => screen,
        }
    }

    pub(crate) fn set_key(&mut self, kid: u64, base: &[u8]) -> Result<(), Error> {
        for picture in Picture::ALL {
            let key = picture.kid(kid).map(|kid| Key::new(SUITE, kid, base).map_err(|_| Error::Key)).transpose()?;
            *self.get(picture) = Outgoing { sender: key.map(Sender::new), ..Outgoing::default() };
        }
        Ok(())
    }

    /// The others need a keyframe of this picture, or of both.
    pub(crate) fn want(&mut self, which: Option<Picture>) {
        Picture::ALL.into_iter().filter(|picture| which.is_none_or(|which| which == *picture)).for_each(|picture| self.get(picture).wanted = true);
    }

    pub(crate) fn wanted(&self, picture: Picture) -> bool {
        let [camera, screen] = &self.0;
        if picture == Picture::Camera { camera.wanted } else { screen.wanted }
    }

    /// Whether this picture is shown now.
    pub(crate) fn begun(&self, picture: Picture) -> bool {
        let [camera, screen] = &self.0;
        if picture == Picture::Camera { camera.begun } else { screen.begun }
    }

    /// `frame` as it goes to the server. `None` without a key.
    pub(crate) fn seal(&mut self, picture: Picture, frame: &[u8]) -> Result<Option<Vec<u8>>, Error> {
        let out = self.get(picture);
        let Some(sender) = &mut out.sender else { return Ok(None) };
        out.begun = true;
        out.wanted &= !is_keyframe(frame);
        sender.encrypt(&[], frame).map(Some).map_err(|_| Error::Key)
    }

    /// The mark that this picture is shown, when it is time for one.
    pub(crate) fn mark(&mut self, now: Instant, picture: Picture) -> Result<Option<Vec<u8>>, Error> {
        let out = self.get(picture);
        let due = out.begun && out.marked.is_none_or(|last| now >= last + MARKS);
        let Some(sender) = out.sender.as_mut().filter(|_| due) else { return Ok(None) };
        out.marked = Some(now);
        sender.encrypt(&[], MARK).map(Some).map_err(|_| Error::Key)
    }

    /// The word that there is no more of this picture: a frame with nothing in it. What comes later starts anew.
    pub(crate) fn end(&mut self, picture: Picture) -> Result<Option<Vec<u8>>, Error> {
        let out = self.get(picture);
        out.wanted = true;
        let Some(sender) = out.sender.as_mut().filter(|_| std::mem::take(&mut out.begun)) else { return Ok(None) };
        sender.encrypt(&[], &[]).map(Some).map_err(|_| Error::Key)
    }
}

struct PersonKey {
    kid: u64,
    base: Zeroizing<Vec<u8>>,
    keys: [Key; 2],
}

/// One picture of somebody else's.
struct Stream {
    kid: u64,
    /// The key it is under: with the same one it goes on after [`Watched::forget`], so nothing is shown twice.
    base: Zeroizing<Vec<u8>>,
    newest: Option<u64>,
    /// Every frame since the last keyframe is here.
    whole: bool,
    /// Frames come that are of no use without a keyframe.
    awaits: bool,
    /// Since when nothing but marks comes, and whether it was said that there is no room.
    marks: Option<Instant>,
    no_room: bool,
    /// Something of it was handed on, and not that it is over.
    shown: bool,
    /// The section it came in, and when its last frame did.
    mid: Mid,
    last: Instant,
    asked: Option<Instant>,
}

/// Everybody else's pictures; see the module documentation.
#[derive(Default)]
pub(crate) struct Watched {
    keys: BTreeMap<String, Vec<PersonKey>>,
    streams: BTreeMap<(String, Picture), Stream>,
    seen: Vec<Seen>,
}

impl Watched {
    pub(crate) fn set_key(&mut self, person: &str, kid: u64, base: &[u8]) -> Result<(), Error> {
        let [Some(camera), Some(screen)] = Picture::ALL.map(|picture| picture.kid(kid)) else { return Ok(()) };
        let keys = self.keys.entry(person.to_owned()).or_default();
        if keys.iter().any(|key| key.kid == kid && key.base[..] == *base) {
            return Ok(());
        }
        let key = |kid| Key::new(SUITE, kid, base).map_err(|_| Error::Key);
        let new = PersonKey { kid, base: Zeroizing::new(base.to_vec()), keys: [key(camera)?, key(screen)?] };
        // Another key under an id there was: they left and came back, and count from the start again.
        if keys.iter().any(|key| key.kid == kid) {
            keys.clear();
        }
        keys.push(new);
        keys.sort_by_key(|key| std::cmp::Reverse(key.kid));
        keys.truncate(KEYS);
        Ok(())
    }

    pub(crate) fn forget(&mut self, person: &str) {
        self.keys.remove(person);
        for picture in Picture::ALL {
            self.gone(person, picture);
        }
    }

    fn gone(&mut self, person: &str, picture: Picture) {
        let Some(stream) = self.streams.get_mut(&(person.to_owned(), picture)) else { return };
        (stream.whole, stream.awaits, stream.marks, stream.no_room) = (false, false, None, false);
        if std::mem::take(&mut stream.shown) {
            self.seen.push(Seen::Gone { person: person.to_owned(), picture });
        }
    }

    /// A frame that came in section `mid`. Returns whether it was a picture's: the voice has other key ids.
    pub(crate) fn take(&mut self, now: Instant, mid: Mid, frame: &[u8]) -> bool {
        let Ok((header, _)) = Header::decode(frame) else { return false };
        let Some((picture, kid)) = Picture::of(header.kid) else { return false };
        // Everybody counts their key ids from 1: the key that opens it says who sent it.
        let opened = self.keys.iter().find_map(|(person, keys)| {
            let key = keys.iter().find(|key| key.kid == kid)?;
            let data = key.keys.iter().find(|key| key.kid() == header.kid)?.decrypt(&[], frame).ok()?;
            Some((person.clone(), key.base.clone(), data))
        });
        let Some((person, base, data)) = opened else { return true };
        let at = (person.clone(), picture);
        let held = |stream: &Stream| self.keys.get(&person).is_some_and(|keys| keys.iter().any(|key| key.base == stream.base));
        let before = self.streams.get(&at);
        if before.is_some_and(|stream| stream.base != base && stream.kid > kid && held(stream)) {
            // A straggler under the key before.
            return true;
        }
        if before.is_none_or(|stream| stream.base != base) {
            let shown = before.is_some_and(|stream| stream.shown);
            let new =
                Stream { kid, base, newest: None, whole: false, awaits: false, marks: None, no_room: false, shown, mid, last: now, asked: None };
            self.streams.insert(at.clone(), new);
        }
        let Some(stream) = self.streams.get_mut(&at) else { return true };
        // Repeated or late: what came after it is already shown.
        if stream.newest.is_some_and(|newest| header.ctr <= newest) {
            return true;
        }
        let next = stream.newest.is_some_and(|newest| header.ctr == newest + 1);
        (stream.newest, stream.mid, stream.last) = (Some(header.ctr), mid, now);
        if data.is_empty() {
            self.gone(&person, picture);
            return true;
        }
        let mark = data == MARK;
        stream.whole = !mark && is_keyframe(&data) || stream.whole && next;
        stream.awaits = !stream.whole;
        if !mark {
            stream.marks = None;
        } else if !stream.whole && now >= *stream.marks.get_or_insert(now) + NO_ROOM && !stream.no_room {
            (stream.shown, stream.no_room) = (true, true);
            self.seen.push(Seen::NoRoom { person: person.clone(), picture });
        }
        if stream.whole && !mark {
            (stream.shown, stream.no_room) = (true, false);
            self.seen.push(Seen::Frame { person, picture, data });
        }
        true
    }

    /// The decoder could not use a frame: nothing more of this picture until a keyframe.
    pub(crate) fn broken(&mut self, person: &str, picture: Picture) {
        if let Some(stream) = self.streams.get_mut(&(person.to_owned(), picture)) {
            (stream.whole, stream.awaits) = (false, true);
        }
    }

    /// The sections to ask for a keyframe now.
    pub(crate) fn asks(&mut self, now: Instant) -> Vec<Mid> {
        let mut asks = Vec::new();
        for stream in self.streams.values_mut().filter(|stream| stream.awaits && now < stream.last + OVER) {
            if stream.asked.is_none_or(|asked| now >= asked + ASK_AGAIN) {
                stream.asked = Some(now);
                asks.push(stream.mid);
            }
        }
        asks
    }

    pub(crate) fn seen(&mut self, now: Instant) -> Vec<Seen> {
        let over: Vec<_> = self.streams.iter().filter(|(_, stream)| stream.shown && now >= stream.last + OVER).map(|(at, _)| at.clone()).collect();
        for (person, picture) in over {
            self.gone(&person, picture);
        }
        std::mem::take(&mut self.seen)
    }
}
