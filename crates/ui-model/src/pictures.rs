//! The pictures of the call this app is in (task T458): who shows what, and the newest picture of each.
//!
//! Pictures come many times a second, so they do not travel as events do: the call puts the newest of each on a
//! [`CallStage`], and the window takes what is there when it draws. Nothing waits for the other side, and a window that
//! does not draw keeps no pictures waiting.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::DeviceTrouble;

/// The two pictures a person can show in a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CallPicture {
    Camera,
    Screen,
}

/// Which pictures there are in the call this app is in.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CallPicturesState {
    /// Whether this person turned their camera on, and why the others still cannot see them.
    pub camera_on: bool,
    pub camera: Option<DeviceTrouble>,
    /// On a phone: whether the camera that is on looks away from the person, and whether there is one on the other side (T461).
    pub camera_away: bool,
    pub other_camera: bool,
    /// Whether this person shares a screen, and why the last share ended when it was not them who ended it (T460).
    pub screen_on: bool,
    pub screen: Option<DeviceTrouble>,
    /// Who shares a screen in this person's place: only one is shown at a time, and theirs was first.
    pub screen_waits: Option<String>,
    /// What the others show, and which of these this connection is too slow for (T465).
    pub shown: Vec<(String, CallPicture)>,
    pub no_room: Vec<(String, CallPicture)>,
}

/// A screen or a window a person can share.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenSource {
    pub id: String,
    pub name: String,
    pub window: bool,
}

/// How a person says which screen or window to share.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScreensOffered {
    /// Out of these.
    Listed(Vec<ScreenSource>),
    /// In a dialog of the system's.
    SystemPicks,
}

/// The screen or window to share.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScreenChoice {
    /// The one with this id.
    Listed(String),
    /// The one the person chooses in the system's dialog.
    SystemPicks,
}

/// One picture: four bytes a pixel, red, green, blue and opaque, row after row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PictureImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Whose picture and which; `None` is this person's own.
pub type PictureOf = (Option<String>, CallPicture);

/// The newest picture of one, with a number that is another for every picture there ever was.
#[derive(Debug, Clone)]
pub struct StagePicture {
    pub number: u64,
    pub image: Arc<PictureImage>,
}

#[derive(Default)]
struct Stage {
    /// The number of the call whose pictures these are.
    call: u64,
    count: u64,
    pictures: BTreeMap<PictureOf, StagePicture>,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
}

/// Where a call puts its newest pictures and the window takes them. Clones are the same stage.
#[derive(Clone, Default)]
pub struct CallStage(Arc<Mutex<Stage>>);

impl fmt::Debug for CallStage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CallStage").field("pictures", &self.stage().pictures.len()).finish()
    }
}

impl CallStage {
    fn stage(&self) -> MutexGuard<'_, Stage> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Call `wake` whenever a picture came or went, from the thread that changed it.
    pub fn on_change(&self, wake: impl Fn() + Send + Sync + 'static) {
        self.stage().wake = Some(Arc::new(wake));
    }

    /// What there is to see now.
    pub fn pictures(&self) -> BTreeMap<PictureOf, StagePicture> {
        self.stage().pictures.clone()
    }

    /// The stage is a new call's: what was there goes, and the call before can put nothing on it any more.
    pub fn begin(&self) -> StageOfCall {
        let mut stage = self.stage();
        stage.call += 1;
        stage.pictures.clear();
        StageOfCall { stage: self.clone(), call: stage.call }
    }
}

/// One call's hold on the stage; dropping it clears the stage.
pub struct StageOfCall {
    stage: CallStage,
    call: u64,
}

impl StageOfCall {
    fn change(&self, change: impl FnOnce(&mut Stage)) {
        let mut stage = self.stage.stage();
        if stage.call != self.call {
            return;
        }
        change(&mut stage);
        let wake = stage.wake.clone();
        drop(stage);
        if let Some(wake) = wake {
            wake();
        }
    }

    pub fn put(&self, of: PictureOf, image: PictureImage) {
        self.change(|stage| {
            stage.count += 1;
            stage.pictures.insert(of, StagePicture { number: stage.count, image: Arc::new(image) });
        });
    }

    pub fn remove(&self, of: &PictureOf) {
        self.change(|stage| {
            stage.pictures.remove(of);
        });
    }
}

impl Drop for StageOfCall {
    fn drop(&mut self) {
        self.change(|stage| stage.pictures.clear());
    }
}
