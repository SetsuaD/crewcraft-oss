//! What is said and shown, encrypted end to end frame by frame, between the browser's codecs and its network
//! (docs/CALLS.md). The same bytes as the apps make and open: voice and pictures are `crewcraft-call-crypto`'s.
//!
//! A frame says only its key id, and everybody counts theirs from 1: the key that opens it says who sent it.

use std::collections::BTreeMap;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use crewcraft_call_crypto::{Picture, PictureKeys, PictureSender, SUITE, Sealed, Shown, is_keyframe};
use crewcraft_sframe::{Header, Key, Sender};
use serde::{Deserialize, Serialize};

use crate::visit::Keys;

/// The least time between two requests for a keyframe of one picture.
const ASK_AGAIN_MS: f64 = 500.0;
/// A picture of which nothing came for so long is over.
const OVER_MS: f64 = 5_000.0;
/// One of which nothing but marks comes for so long has no room on this connection.
const NO_ROOM_MS: f64 = 3_000.0;

/// What a section of the connection carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Kind {
    Voice,
    Camera,
    Screen,
}

impl From<Picture> for Kind {
    fn from(picture: Picture) -> Self {
        match picture {
            Picture::Camera => Self::Camera,
            Picture::Screen => Self::Screen,
        }
    }
}

/// What to show in a section for pictures.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Seen {
    /// This picture of that person.
    Shows {
        section: u32,
        person: String,
        kind: Kind,
    },
    /// It is shown, but this connection has no room for it.
    NoRoom {
        section: u32,
        person: String,
        kind: Kind,
    },
    Gone {
        section: u32,
    },
}

fn base(key: &str) -> Option<Vec<u8>> {
    URL_SAFE_NO_PAD.decode(key).ok()
}

struct Mine {
    kid: u64,
    base: String,
    voice: Sender,
    camera: PictureSender,
    screen: PictureSender,
}

impl Mine {
    fn new(kid: u64, key: &str) -> Option<Self> {
        let bytes = base(key)?;
        let picture = |picture| PictureSender::new(picture, kid, &bytes).ok();
        let voice = Sender::new(Key::new(SUITE, kid, &bytes).ok()?);
        Some(Self { kid, base: key.to_owned(), voice, camera: picture(Picture::Camera)?, screen: picture(Picture::Screen)? })
    }
}

struct Theirs {
    kid: u64,
    base: String,
    voice: Key,
    pictures: PictureKeys,
}

impl Theirs {
    fn new(kid: u64, key: &str) -> Option<Self> {
        let bytes = base(key)?;
        Some(Self { kid, base: key.to_owned(), voice: Key::new(SUITE, kid, &bytes).ok()?, pictures: PictureKeys::new(kid, &bytes).ok()? })
    }
}

/// Which frames of a voice came: each is played once. Late ones are let through, the browser puts them in order.
#[derive(Default)]
struct Heard {
    newest: u64,
    /// Which of the 128 up to the newest were here; bit 0 is the newest.
    taken: u128,
}

impl Heard {
    fn take(&mut self, count: u64) -> bool {
        if count > self.newest {
            self.taken = u32::try_from(count - self.newest).ok().and_then(|ahead| self.taken.checked_shl(ahead)).unwrap_or(0);
            self.newest = count;
        }
        let bit = u32::try_from(self.newest - count).ok().and_then(|behind| 1_u128.checked_shl(behind)).unwrap_or(0);
        let new = bit != 0 && self.taken & bit == 0;
        self.taken |= bit;
        new
    }
}

/// The picture a section carries now.
struct Stream {
    person: String,
    base: String,
    kind: Kind,
    /// Nothing is missing since a keyframe.
    whole: bool,
    shown: bool,
    no_room: bool,
    /// Since when nothing but marks comes.
    marks: Option<f64>,
    last: f64,
    asked: Option<f64>,
}

/// What became of a frame that arrived.
#[derive(Debug, Default, PartialEq)]
pub struct Opened {
    /// For the decoder.
    pub frame: Option<Vec<u8>>,
    pub seen: Option<Seen>,
    /// Ask whoever sends it for a keyframe.
    pub keyframe: bool,
}

/// Everybody's keys, and how far each stream is.
#[derive(Default)]
pub struct Frames {
    mine: Option<Mine>,
    theirs: BTreeMap<String, Vec<Theirs>>,
    /// By the sender key: with the same one a voice goes on where it was.
    heard: BTreeMap<String, Heard>,
    /// The counts of the newest frame and the newest mark of each picture, whatever section it came in.
    newest: BTreeMap<(String, Kind), [Option<u64>; 2]>,
    streams: BTreeMap<u32, Stream>,
}

impl Frames {
    /// Use these keys from now on. Returns whether this person's own is a new one, under which a picture begins with a
    /// keyframe.
    pub fn set(&mut self, keys: &Keys) -> bool {
        let anew = match &keys.mine {
            Some((kid, key)) if self.mine.as_ref().is_none_or(|mine| (mine.kid, &mine.base) != (*kid, key)) => {
                self.mine = Mine::new(*kid, key);
                true
            }
            Some(_) => false,
            None => {
                self.mine = None;
                false
            }
        };
        let theirs = |keys: &BTreeMap<u64, String>| keys.iter().filter_map(|(kid, key)| Theirs::new(*kid, key)).collect();
        self.theirs = keys.others.iter().map(|(person, keys)| (person.clone(), theirs(keys))).collect();
        let held = |base: &str| self.theirs.values().flatten().any(|key| key.base == base);
        self.heard.retain(|base, _| held(base));
        self.newest.retain(|(base, _), _| held(base));
        anew
    }

    /// A frame of this person's own, for the network. `None` while there is no key: nothing goes out in the clear.
    pub fn seal(&mut self, kind: Kind, frame: &[u8]) -> Option<Vec<u8>> {
        let mine = self.mine.as_mut()?;
        match kind {
            Kind::Voice => mine.voice.encrypt(&[], frame),
            Kind::Camera => mine.camera.seal(frame),
            Kind::Screen => mine.screen.seal(frame),
        }
        .ok()
    }

    /// A voice that arrived, and whose it is; `None` for what nobody in the call said, and for what was heard before.
    pub fn hear(&mut self, frame: &[u8]) -> Option<(&str, Vec<u8>)> {
        let (header, _) = Header::decode(frame).ok()?;
        let (person, base, voice) = self.theirs.iter().find_map(|(person, keys)| {
            let mut keys = keys.iter().filter(|key| key.kid == header.kid);
            keys.find_map(|key| Some((person.as_str(), &key.base, key.voice.decrypt(&[], frame).ok()?)))
        })?;
        let new = self.heard.entry(base.clone()).or_default().take(header.ctr);
        (new && !voice.is_empty()).then_some((person, voice))
    }

    /// A frame that arrived in a section for pictures, at `now` in milliseconds.
    pub fn look(&mut self, section: u32, frame: &[u8], now: f64) -> Opened {
        let Some(sealed) = Sealed::read(frame) else { return Opened::default() };
        let opened = self.theirs.iter().find_map(|(person, keys)| {
            let mut keys = keys.iter().filter(|key| key.kid == sealed.kid());
            keys.find_map(|key| Some((person, &key.base, key.pictures.open(&sealed)?)))
        });
        let Some((person, base, (picture, shown))) = opened else { return Opened::default() };
        let kind = Kind::from(picture);
        if self.streams.get(&section).is_none_or(|stream| (&stream.person, &stream.base, stream.kind) != (person, base, kind)) {
            let same = self.streams.get(&section).filter(|stream| (&stream.person, stream.kind) == (person, kind));
            let new = Stream {
                person: person.clone(),
                base: base.clone(),
                kind,
                whole: false,
                shown: same.is_some_and(|stream| stream.shown),
                no_room: false,
                marks: None,
                last: now,
                asked: None,
            };
            self.streams.insert(section, new);
        }
        let Some(stream) = self.streams.get_mut(&section) else { return Opened::default() };
        let [frames, marks] = self.newest.entry((base.clone(), kind)).or_default();
        let newest = if shown == Shown::Mark { marks } else { frames };
        // Repeated or late.
        if newest.is_some_and(|newest| sealed.count() <= newest) {
            return Opened::default();
        }
        let next = newest.replace(sealed.count()).is_some_and(|before| sealed.count() == before + 1);
        stream.last = now;
        let mut out = Opened::default();
        match shown {
            Shown::End => {
                (stream.whole, stream.marks, stream.no_room) = (false, None, false);
                out.seen = std::mem::take(&mut stream.shown).then_some(Seen::Gone { section });
                return out;
            }
            Shown::Mark => {
                stream.whole = false;
                if now >= *stream.marks.get_or_insert(now) + NO_ROOM_MS && !stream.no_room {
                    (stream.shown, stream.no_room) = (true, true);
                    out.seen = Some(Seen::NoRoom { section, person: stream.person.clone(), kind });
                }
            }
            Shown::Frame(frame) => {
                stream.marks = None;
                stream.whole = is_keyframe(&frame) || stream.whole && next;
                if stream.whole {
                    if !stream.shown || stream.no_room {
                        out.seen = Some(Seen::Shows { section, person: stream.person.clone(), kind });
                    }
                    (stream.shown, stream.no_room) = (true, false);
                    out.frame = Some(frame);
                }
            }
        }
        if !stream.whole && stream.asked.is_none_or(|asked| now >= asked + ASK_AGAIN_MS) {
            stream.asked = Some(now);
            out.keyframe = true;
        }
        out
    }

    /// The pictures of which nothing came for too long.
    pub fn over(&mut self, now: f64) -> Vec<Seen> {
        let over: Vec<u32> = self.streams.iter().filter(|(_, stream)| now >= stream.last + OVER_MS).map(|(section, _)| *section).collect();
        over.into_iter().filter_map(|section| self.streams.remove(&section)?.shown.then_some(Seen::Gone { section })).collect()
    }
}
