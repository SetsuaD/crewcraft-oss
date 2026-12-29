//! T459: the pictures of a call in the window, driven headless through egui's accessibility tree. The camera is turned on
//! and off from anywhere; everybody's picture has a tile that is as large as it can be and none covers another; one is made
//! large with a click or the keys; what comes and goes is said; and the pane below keeps its room.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::room_view::OpenCall;
use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_ui_model::{
    CallPicture, CallPicturesState, CallSoundState, CallStage, Command, DeviceChoice, DeviceTrouble, PictureImage, SoundLink, StageOfCall,
};
use egui::accesskit::{Role, Toggled};
use egui::{Key, Modifiers, Rect};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const ME: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CLEO: &str = "cleo@example.org";
const LONG: &str = "someone.with.a.rather.long.name.indeed.and.then.some@example.org";

struct Call {
    h: Harness<'static, Window>,
    of_call: StageOfCall,
    state: CallPicturesState,
}

impl Call {
    fn new(size: [f32; 2]) -> Self {
        let mut h = Harness::builder()
            .with_size(size)
            .with_context_setup(|ctx| ctx.set_fonts(fonts()))
            .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
        let stage = CallStage::default();
        h.state_mut().set_call_stage(stage.clone(), true);
        h.state_mut().set_sound_choice(DeviceChoice::default());
        h.state_mut().apply(Update::SignedIn { email: ME.to_owned(), rooms: vec!["general".into(), "other".into()] });
        let mut call = Self { h, of_call: stage.begin(), state: CallPicturesState::default() };
        call.enter(Some(7));
        call
    }

    fn enter(&mut self, call: Option<u64>) {
        let people = vec![BO.to_owned(), ME.to_owned()];
        let open = call.map(|call| OpenCall { call, video: false, started_by: ME.into(), started_ms: 0, participants: people });
        self.h.state_mut().apply(Update::Calls { room: "general".into(), open, lines: Vec::new() });
        self.h.state_mut().apply(Update::InCall { room: "general".into(), call, reason: None });
        if call.is_some() {
            self.speaking(&[]);
        }
        self.h.run_steps(4);
    }

    fn speaking(&mut self, who: &[&str]) {
        let speaking = who.iter().map(|who| (*who).to_owned()).collect();
        self.h.state_mut().apply(Update::CallSound(CallSoundState { speaking, ..CallSoundState::only(SoundLink::Connected) }));
        self.h.run_steps(4);
    }

    /// A picture arrives, `None` for this person's own.
    fn shows(&mut self, who: Option<&str>, picture: CallPicture, (width, height): (u32, u32)) {
        let rgba = [200, 90, 40, 255].repeat((width * height) as usize);
        self.of_call.put((who.map(str::to_owned), picture), PictureImage { width, height, rgba });
        match who {
            None => self.state.camera_on = true,
            Some(who) => self.state.shown.push((who.to_owned(), picture)),
        }
        self.told();
    }

    fn gone(&mut self, who: Option<&str>, picture: CallPicture) {
        self.of_call.remove(&(who.map(str::to_owned), picture));
        match who {
            None => self.state.camera_on = false,
            Some(who) => self.state.shown.retain(|shown| *shown != (who.to_owned(), picture)),
        }
        self.told();
    }

    fn told(&mut self) {
        self.h.state_mut().apply(Update::CallPictures(self.state.clone()));
        self.h.run_steps(4);
    }

    fn press(&mut self, label: &str) {
        self.h.get_by_label(label).click();
        self.h.run_steps(4);
    }

    fn has(&self, label: &str) -> bool {
        self.h.query_by_label(label).is_some()
    }

    fn says(&self, text: &str) -> bool {
        self.h.query_by_label_contains(text).is_some()
    }

    fn at(&self, label: &str) -> Rect {
        self.h.get_by_label(label).rect()
    }

    fn actions(&mut self) -> Vec<Action> {
        self.h.state_mut().take_actions()
    }
}

fn camera(on: bool) -> [Action; 1] {
    [Action::Room(Command::CallCamera { on })]
}

#[test]
fn the_camera_is_turned_on_and_off() {
    let mut c = Call::new([1100.0, 800.0]);
    c.actions();
    c.press("Turn camera on");
    assert_eq!(c.actions(), camera(true));
    c.shows(None, CallPicture::Camera, (64, 48));
    assert!(c.has("Your camera") && c.says("Your camera is on."));
    c.press("Turn camera off");
    assert_eq!(c.actions(), camera(false));
    c.gone(None, CallPicture::Camera);
    assert!(!c.has("Your camera") && c.says("Your camera is off."));

    // By the keys, and from the command box.
    c.h.key_press_modifiers(Modifiers::CTRL | Modifiers::COMMAND | Modifiers::SHIFT, Key::D);
    c.h.run_steps(4);
    assert_eq!(c.actions(), camera(true), "and the microphone stays as it is");

    // Why nobody sees the person.
    (c.state.camera_on, c.state.camera) = (true, Some(DeviceTrouble::Missing));
    c.told();
    assert!(c.says("There is no camera"));

    // The next call starts without a word of this one, and without the camera.
    c.enter(None);
    c.actions();
    assert!(!c.says("There is no camera") && !c.has("Turn camera off"));
    c.enter(Some(8));
    assert!(c.has("Turn camera on") && c.actions().is_empty());

    // Where the app has no camera there is nothing to press.
    c.h.state_mut().set_call_stage(CallStage::default(), false);
    c.h.run_steps(4);
    assert!(!c.has("Turn camera on") && c.h.state().camera_on().is_none());
}

#[test]
fn a_video_call_starts_with_the_camera() {
    let mut c = Call::new([1100.0, 800.0]);
    c.enter(None);
    c.actions();
    c.press("Video call");
    assert!(c.actions().contains(&Action::Room(Command::CallStart { room: "general".into(), video: true })));
    c.enter(Some(8));
    assert_eq!(c.actions(), camera(true));
    // A call without video does not, also not after one that was.
    c.enter(None);
    c.press("Call");
    c.actions();
    c.enter(Some(9));
    assert!(c.actions().is_empty());
}

#[test]
fn every_picture_has_its_place() {
    for size in [[380.0, 720.0], [760.0, 560.0], [1500.0, 900.0]] {
        let mut c = Call::new(size);
        let mut names = Vec::new();
        for (n, who) in [Some(BO), Some(LONG), Some(CLEO), None].into_iter().enumerate() {
            c.shows(who, CallPicture::Camera, if n == 1 { (48, 64) } else { (64, 48) });
            names.push(who.map_or("Your camera".to_owned(), |who| format!("Camera of {who}")));
            let places: Vec<Rect> = names.iter().map(|name| c.at(name)).collect();
            for (at, place) in places.iter().enumerate() {
                assert!(c.h.ctx.content_rect().contains_rect(*place) && place.width() > 40.0, "{size:?}: {place:?}");
                assert!(places[..at].iter().all(|other| !other.shrink(1.0).intersects(place.shrink(1.0))), "{size:?}: {places:?}");
            }
        }
        // What the pane below cannot do without is still there, and so is every button of the call.
        let phone = size[0] < 600.0;
        let below = if phone { c.at("Chats") } else { c.h.get_by_role(Role::MultilineTextInput).rect() };
        assert!(c.h.ctx.content_rect().contains_rect(below), "{size:?}: {below:?}");
        c.press(if phone { "Activity" } else { "Calendar" });
        let beside = c.at(&names[0]).top() == c.at(&names[1]).top();
        assert!(beside || size[0] < size[1], "{size:?}: a wide window has them beside each other");
        for button in ["Mute microphone", "Turn camera off", "Devices", "Go to the call", "Hide pictures"] {
            assert!(c.h.ctx.content_rect().contains_rect(c.at(button)), "{size:?}: {button}");
        }
        let before = c.at(&names[0]).height();
        c.press("Larger pictures");
        let now = c.at(&names[0]).height();
        assert!(if size[0] > 1000.0 { now > before } else { now >= before - 1.0 }, "{size:?}: {before} and {now}");
        let below = c.at(if phone { "Chats" } else { "Chat" });
        assert!(c.h.ctx.content_rect().contains_rect(below), "{size:?}: {below:?}");
        c.press("Smaller pictures");
        c.press("Hide pictures");
        assert!(!c.has(&names[0]));
        c.press("Show pictures");
        assert!(c.has(&names[0]));
    }
}

#[test]
fn one_picture_is_made_large() {
    let mut c = Call::new([1200.0, 900.0]);
    let (bo, cleo) = (format!("Camera of {BO}"), format!("Camera of {CLEO}"));
    c.shows(Some(BO), CallPicture::Camera, (64, 48));
    c.shows(Some(CLEO), CallPicture::Camera, (64, 48));
    let larger = |c: &Call, one: &str, other: &str| c.at(one).area() > c.at(other).area() * 1.5;
    assert!(!larger(&c, &bo, &cleo) && !larger(&c, &cleo, &bo));
    c.press(&cleo);
    assert!(larger(&c, &cleo, &bo));
    assert_eq!(c.h.get_by_label(&cleo).accesskit_node().data().toggled(), Some(Toggled::True));
    // With the keys, and back.
    c.h.get_by_label(&bo).focus();
    c.h.run_steps(2);
    c.h.key_press(Key::Enter);
    c.h.run_steps(4);
    assert!(larger(&c, &bo, &cleo) && c.h.get_by_label(&bo).accesskit_node().is_focused());
    c.press(&bo);
    assert!(!larger(&c, &bo, &cleo));

    // The large one goes: the others are as large as before.
    c.press(&bo);
    c.gone(Some(BO), CallPicture::Camera);
    assert!(c.has(&cleo) && !c.has(&bo));

    // A screen is there to be read, so it is large at once, unless the person puts it back.
    let mut c = Call::new([1200.0, 900.0]);
    let screen = format!("Screen of {CLEO}");
    c.shows(Some(BO), CallPicture::Camera, (64, 48));
    c.shows(Some(CLEO), CallPicture::Screen, (160, 90));
    assert!(larger(&c, &screen, &bo) && c.says("cleo@example.org shares a screen."));
    c.press(&screen);
    assert!(!larger(&c, &screen, &bo));
}

#[test]
fn it_says_who_speaks_and_ends_with_the_call() {
    let mut c = Call::new([1200.0, 900.0]);
    c.shows(Some(BO), CallPicture::Camera, (64, 48));
    assert!(c.says("bo@example.org turned the camera on."));
    c.speaking(&[BO]);
    assert!(c.has(&format!("Camera of {BO}, speaking")));
    c.speaking(&[]);
    assert!(c.has(&format!("Camera of {BO}")));
    // On every pane.
    c.press("Calendar");
    assert!(c.has(&format!("Camera of {BO}")));
    c.enter(None);
    assert!(!c.says("Camera of") && !c.has("Hide pictures"));
}
