//! T460: sharing a screen from the window, driven headless through egui's accessibility tree. The button asks what to
//! share, with a list or in the system's dialog; nothing is shared by accident; it is always to be seen that something is
//! shared, and why it is not; focus comes back; and where a screen cannot be shared nothing is offered.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::room_view::OpenCall;
use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_ui_model::{
    CallPicturesState, CallSoundState, CallStage, Command, DeviceTrouble, ScreenChoice, ScreenSource, ScreensOffered, SoundLink,
};
use egui::{Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const ME: &str = "ana@example.org";
const BO: &str = "bo@example.org";

struct Call {
    h: Harness<'static, Window>,
}

impl Call {
    fn new(offered: bool) -> Self {
        let mut h = Harness::builder()
            .with_size([1100.0, 800.0])
            .with_context_setup(|ctx| ctx.set_fonts(fonts()))
            .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
        h.state_mut().set_call_stage(CallStage::default(), true);
        if offered {
            h.state_mut().offer_screens();
        }
        h.state_mut().apply(Update::SignedIn { email: ME.to_owned(), rooms: vec!["general".into()] });
        let mut call = Self { h };
        call.enter(Some(7));
        call.actions();
        call
    }

    fn enter(&mut self, call: Option<u64>) {
        let people = vec![BO.to_owned(), ME.to_owned()];
        let open = call.map(|call| OpenCall { call, video: false, started_by: ME.into(), started_ms: 0, participants: people });
        self.h.state_mut().apply(Update::Calls { room: "general".into(), open, lines: Vec::new() });
        self.h.state_mut().apply(Update::InCall { room: "general".into(), call, reason: None });
        if call.is_some() {
            self.h.state_mut().apply(Update::CallSound(CallSoundState::only(SoundLink::Connected)));
        }
        self.h.run_steps(4);
    }

    fn told(&mut self, state: CallPicturesState) {
        self.h.state_mut().apply(Update::CallPictures(state));
        self.h.run_steps(4);
    }

    fn found(&mut self, found: Result<ScreensOffered, DeviceTrouble>) {
        self.h.state_mut().apply(Update::Screens(found));
        self.h.run_steps(4);
    }

    fn press(&mut self, label: &str) {
        self.h.get_by_label(label).click();
        self.h.run_steps(4);
    }

    fn key(&mut self, modifiers: Modifiers, key: Key) {
        self.h.key_press_modifiers(modifiers, key);
        self.h.run_steps(4);
    }

    /// The first thing the command box finds for `typed`.
    fn command(&mut self, typed: &str) {
        self.key(Modifiers::CTRL | Modifiers::COMMAND, Key::K);
        self.h.get_by_label("Room, person or command").type_text(typed);
        self.h.run_steps(4);
        self.key(Modifiers::NONE, Key::Enter);
    }

    fn has(&self, label: &str) -> bool {
        self.h.query_by_label(label).is_some()
    }

    fn says(&self, text: &str) -> bool {
        self.h.query_by_label_contains(text).is_some()
    }

    fn focused(&self, label: &str) -> bool {
        self.h.get_by_label(label).accesskit_node().is_focused()
    }

    fn actions(&mut self) -> Vec<Action> {
        self.h.state_mut().take_actions()
    }
}

fn share(share: Option<ScreenChoice>) -> [Action; 1] {
    [Action::Room(Command::CallScreen { share })]
}

fn listed() -> Result<ScreensOffered, DeviceTrouble> {
    let source = |id: &str, name: &str, window| ScreenSource { id: id.into(), name: name.into(), window };
    // Two windows of one name are two choices.
    Ok(ScreensOffered::Listed(vec![
        source("s", "Left screen", false),
        source("a", "Plans", true),
        source("b", "Notes", true),
        source("c", "Notes", true),
    ]))
}

#[test]
fn a_window_is_chosen_from_the_list() {
    let mut c = Call::new(true);
    c.press("Share screen");
    assert_eq!(c.actions(), [Action::FindScreens]);
    assert!(!c.says("Share your screen"), "the dialog waits for what there is");
    c.found(listed());
    assert!(c.has("Share your screen") && c.has("Screens") && c.has("Windows") && c.focused("Left screen"));
    assert!(c.h.get_by_label("Share").accesskit_node().is_disabled(), "nothing is chosen yet");
    // By the keys alone: down to the window, choose it, and on to the button.
    c.key(Modifiers::NONE, Key::Tab);
    c.key(Modifiers::NONE, Key::Space);
    assert!(c.actions().is_empty(), "choosing shares nothing yet");
    c.press("Share");
    assert_eq!(c.actions(), share(Some(ScreenChoice::Listed("a".into()))));
    assert!(!c.has("Share your screen") && c.focused("Share screen"));

    // While it is shared the bar says so, and the button stops it.
    c.told(CallPicturesState { screen_on: true, ..Default::default() });
    assert!(c.has("In a call in general. You are sharing your screen.") && !c.has("Share screen"));
    c.press("Stop sharing");
    assert_eq!(c.actions(), share(None));
    c.told(CallPicturesState::default());
    assert!(c.has("Share screen") && c.says("Your screen is not shared any more."));
}

#[test]
fn a_long_list_follows_the_keyboard() {
    let mut c = Call::new(true);
    c.press("Share screen");
    let window = |at: usize| ScreenSource { id: at.to_string(), name: format!("Window {at}"), window: true };
    c.found(Ok(ScreensOffered::Listed((1..=60).map(window).collect())));
    for _ in 1..60 {
        c.key(Modifiers::NONE, Key::Tab);
    }
    c.h.run_steps(30);
    assert!(c.focused("Window 60"));
    let (last, below) = (c.h.get_by_label("Window 60").rect(), c.h.get_by_label("Look again").rect());
    assert!(last.bottom() <= below.top(), "{last:?} {below:?}");
}

#[test]
fn nothing_is_shared_by_accident() {
    let mut c = Call::new(true);
    // An answer nobody waits for opens nothing.
    c.found(listed());
    assert!(!c.has("Share your screen"));
    for close in ["Cancel", "Esc"] {
        c.press("Share screen");
        c.found(listed());
        c.press("Left screen");
        if close == "Esc" {
            c.key(Modifiers::NONE, Key::Escape)
        } else {
            c.press(close)
        }
        assert!(!c.has("Share your screen") && c.focused("Share screen"), "{close}");
        assert_eq!(c.actions(), [Action::FindScreens], "{close}");
    }
    // What was chosen the last time is not chosen now.
    c.press("Share screen");
    c.found(listed());
    assert!(c.h.get_by_label("Share").accesskit_node().is_disabled());
    c.actions();
    c.press("Look again");
    assert_eq!(c.actions(), [Action::FindScreens]);
    c.found(Ok(ScreensOffered::Listed(Vec::new())));
    assert!(c.says("There is nothing to share.") && !c.has("Left screen"));
    // The call ends under the dialog.
    c.enter(None);
    assert!(!c.has("Share your screen"));
    c.enter(Some(8));
    assert!(!c.has("Share your screen") && c.has("Share screen"));
}

#[test]
fn the_system_asks_where_it_can() {
    let mut c = Call::new(true);
    c.command("share your screen");
    assert_eq!(c.actions(), [Action::FindScreens]);
    c.found(Ok(ScreensOffered::SystemPicks));
    assert_eq!(c.actions(), share(Some(ScreenChoice::SystemPicks)));
    assert!(!c.has("Share your screen"));
    c.told(CallPicturesState { screen_on: true, ..Default::default() });
    c.command("stop sharing");
    assert_eq!(c.actions(), share(None));
}

#[test]
fn it_says_why_nobody_sees_the_screen() {
    let mut c = Call::new(true);
    c.press("Share screen");
    c.found(Err(DeviceTrouble::Denied));
    assert!(c.says("does not let this app see your screen") && c.focused("Cancel"));
    c.press("Cancel");
    c.told(CallPicturesState { screen: Some(DeviceTrouble::Missing), ..Default::default() });
    assert!(c.says("not there any more, so nothing is shared") && c.has("Share screen"));
    c.told(CallPicturesState { screen_on: true, screen_waits: Some(BO.into()), ..Default::default() });
    assert!(c.says("bo@example.org is sharing a screen already. Yours is seen when they stop."));

    let mut none = Call::new(false);
    assert!(none.has("Turn camera on") && !none.has("Share screen"));
    none.command("share your screen");
    assert!(none.says("Nothing matches.") && none.actions().is_empty());
}
