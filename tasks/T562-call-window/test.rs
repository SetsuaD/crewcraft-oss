//! T562: the call in a window of its own, driven headless through egui's accessibility tree. egui draws the second window
//! inside the first one here, as it does where a system has no second window; that it is a window of the system's, and what
//! closing it does, is tried by hand (`docs/CALLS.md`). The pictures and what a person needs in a call are in that window
//! and not in the first one, and nothing of the call changes by moving.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::call_acts::CallNow;
use crewcraft_client_core::room_view::OpenCall;
use crewcraft_desktop_ui::{Action, CallWindowOffer, Update, Window, fonts};
use crewcraft_ui_model::{CallPicture, CallPicturesState, CallSoundState, CallStage, Command, DeviceChoice, PictureImage, SoundLink, StageOfCall};
use egui::{Key, Modifiers, Rect};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

const ME: &str = "ana@example.org";
const BO: &str = "bo@example.org";

struct Call {
    h: Harness<'static, Window>,
    of_call: StageOfCall,
    state: CallPicturesState,
}

impl Call {
    fn new(size: [f32; 2], offered: Option<bool>) -> Self {
        let mut h = Harness::builder()
            .with_size(size)
            .with_context_setup(|ctx| ctx.set_fonts(fonts()))
            .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
        let stage = CallStage::default();
        h.state_mut().set_call_stage(stage.clone(), true);
        if let Some(stays_on_top) = offered {
            h.state_mut().offer_call_window(CallWindowOffer { icon: None, stays_on_top });
        }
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

const DESKTOP: [f32; 2] = [1300.0, 900.0];
const OUT: &str = "Pop out the call";
const BACK: &str = "Bring the call back";

impl Call {
    fn count(&self, label: &str) -> usize {
        self.h.query_all_by_label(label).count()
    }

    /// Press the last control named `label`: the second window is drawn after the first.
    fn press_there(&mut self, label: &str) {
        self.h.get_all_by_label(label).last().unwrap().click();
        self.h.run_steps(4);
    }

    fn keys(&mut self, key: Key) {
        self.h.key_press_modifiers(Modifiers::CTRL | Modifiers::COMMAND | Modifiers::SHIFT, key);
        self.h.run_steps(4);
    }
}

#[test]
fn the_pictures_and_the_controls_move_to_the_window_and_back() {
    let mut c = Call::new(DESKTOP, Some(true));
    c.shows(Some(BO), CallPicture::Camera, (64, 48));
    let before = c.at("Camera of bo@example.org");
    c.actions();
    c.press(OUT);
    assert_eq!(c.h.state().call_popped_out(), Some(true));
    // One tile, larger than beside the rooms; what is about the pictures of the first window went with them.
    let after = c.at("Camera of bo@example.org");
    assert!(after.area() > before.area(), "{before} {after}");
    assert!(!c.has("Hide pictures"));
    // The microphone is in both, everything else once.
    assert_eq!([c.count("Mute microphone"), c.count("Turn camera on"), c.count("Devices")], [2, 1, 1]);
    assert!(c.says("In the call: bo@example.org, you."));
    // The focus is in the new window.
    assert!(c.h.get_all_by_label("Mute microphone").last().unwrap().is_focused());
    c.press_there("Mute microphone");
    c.press("Turn camera on");
    let told = [Command::CallMute { on: true }, Command::CallCamera { on: true }].map(Action::Room);
    assert_eq!(c.actions(), told, "and moving told the server nothing");

    c.press_there(BACK);
    assert_eq!(c.h.state().call_popped_out(), Some(false));
    assert!(c.has("Hide pictures") && c.h.get_by_label(OUT).is_focused());
    assert_eq!(c.at("Camera of bo@example.org"), before);
    assert_eq!(c.actions(), []);
}

#[test]
fn it_goes_with_its_call_and_the_next_call_begins_in_the_first_window() {
    let mut c = Call::new(DESKTOP, Some(true));
    c.keys(Key::O);
    assert!(c.says("Nobody shows a camera or a screen."));
    c.actions();
    c.press_there("Leave call");
    assert!(c.actions().contains(&Action::Room(Command::CallLeave { room: "general".into(), call: 7 })));
    c.enter(None);
    assert_eq!((c.h.state().call_popped_out(), c.has(BACK)), (None, false));
    c.enter(Some(8));
    assert_eq!((c.h.state().call_popped_out(), c.has(OUT)), (Some(false), true));
    // The keys bring it back too.
    c.keys(Key::O);
    c.keys(Key::O);
    assert_eq!(c.h.state().call_popped_out(), Some(false));
}

#[test]
fn what_happens_in_the_call_is_said_there_too() {
    let mut c = Call::new(DESKTOP, Some(true));
    c.h.state_mut().apply(Update::CallNow(CallNow::default()));
    // Its buttons come into the bar before anything is pressed there.
    c.h.run_steps(4);
    c.press(OUT);
    c.h.state_mut().apply(Update::CallNow(CallNow { hands: vec![BO.into()], ..CallNow::default() }));
    c.h.run_steps(4);
    assert_eq!(c.count("bo@example.org raised a hand."), 2);
    assert_eq!(c.count("Hands up: bo@example.org."), 1);
}

#[test]
fn it_is_offered_only_where_there_can_be_one() {
    let c = Call::new(DESKTOP, None);
    assert_eq!((c.h.state().call_popped_out(), c.has(OUT)), (None, false));
    for stays in [true, false] {
        let mut c = Call::new(DESKTOP, Some(stays));
        c.press(OUT);
        assert_eq!(c.has("Keep on top"), stays);
    }
}

/// In a window that is not wide the bar takes another row, so that no button is outside of it.
#[test]
fn the_button_is_inside_a_small_window_too() {
    const SMALL: [f32; 2] = [660.0, 700.0];
    let mut c = Call::new(SMALL, Some(true));
    c.h.state_mut().offer_screens();
    c.h.state_mut().apply(Update::CallNow(CallNow::default()));
    c.h.run_steps(4);
    let window = Rect::from_min_size(egui::Pos2::ZERO, SMALL.into());
    for label in ["Mute microphone", "Share screen", "Raise hand", "Devices", OUT] {
        assert!(window.contains_rect(c.at(label)), "{label}: {}", c.at(label));
        assert_eq!(c.at(label).height(), c.at("Mute microphone").height(), "{label} is on one line");
    }
}
