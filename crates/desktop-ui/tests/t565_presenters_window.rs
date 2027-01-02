//! T565: who may speak, show a camera and share a screen, in the window: what whoever leads the call chooses, and what is said
//! to somebody who may not, driven headless through egui's accessibility tree.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::call_acts::{CallAct, CallNow};
use crewcraft_client_core::call_roles::{CallRoles, EVERYTHING, SHARE, SHOW, SPEAK};
use crewcraft_client_core::room_view::OpenCall;
use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_ui_model::{CallPicturesState, CallSoundState, CallStage, Command, SoundLink};
use egui::accesskit::Toggled;
use egui::{Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const ME: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CLEO: &str = "cleo@example.org";

struct Call {
    h: Harness<'static, Window>,
    now: CallNow,
}

impl Call {
    fn new(width: f32) -> Self {
        let mut h = Harness::builder()
            .with_size([width, 800.0])
            .with_context_setup(|ctx| ctx.set_fonts(fonts()))
            .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
        let stage = CallStage::default();
        h.state_mut().set_call_stage(stage.clone(), true);
        h.state_mut().apply(Update::SignedIn { email: ME.to_owned(), rooms: vec!["general".into(), "other".into()] });
        let mut call = Self { h, now: CallNow::default() };
        call.enter(Some(7));
        call
    }

    fn enter(&mut self, call: Option<u64>) {
        let participants = vec![BO.to_owned(), CLEO.to_owned(), ME.to_owned()];
        let open = call.map(|call| OpenCall { call, video: false, started_by: ME.into(), started_ms: 0, participants });
        self.h.state_mut().apply(Update::Calls { room: "general".into(), open, lines: Vec::new() });
        self.h.state_mut().apply(Update::InCall { room: "general".into(), call, reason: None });
        self.muted(false);
        self.h.state_mut().take_actions();
    }

    fn muted(&mut self, muted: bool) {
        self.h.state_mut().apply(Update::CallSound(CallSoundState { muted, ..CallSoundState::only(SoundLink::Connected) }));
        self.h.run_steps(4);
    }

    fn told(&mut self, change: impl FnOnce(&mut CallNow)) {
        change(&mut self.now);
        self.h.state_mut().apply(Update::CallNow(self.now.clone()));
        self.h.run_steps(4);
    }

    /// What pressing `label` asks for.
    fn press(&mut self, label: &str) -> Vec<Action> {
        self.h.get_by_label(label).click();
        self.h.run_steps(4);
        self.h.state_mut().take_actions()
    }

    fn has(&self, label: &str) -> bool {
        self.h.query_by_label(label).is_some()
    }

    fn says(&self, text: &str) -> bool {
        self.h.query_by_label_contains(text).is_some()
    }

    fn announced(&self) -> &str {
        self.h.state().announcement().unwrap_or_default()
    }

    fn roles(&mut self, only: u8, presenters: &[&str]) {
        let presenters = presenters.iter().map(|person| (*person).to_owned()).collect();
        self.told(|now| now.roles = Some(CallRoles { only, presenters }));
    }

    fn ticked(&self, label: &str) -> bool {
        self.h.get_by_label(label).accesskit_node().toggled() == Some(Toggled::True)
    }
}

fn act(act: CallAct) -> [Action; 1] {
    [Action::Room(Command::CallAct { act })]
}

#[test]
fn whoever_leads_chooses_who_may_do_what() {
    let mut c = Call::new(1100.0);
    c.told(|now| now.leads = true);
    assert!(!c.has("Presenters"), "a server that does not know roles");
    c.told(|now| now.leads = false);
    c.roles(0, &[]);
    assert!(!c.has("Presenters"), "somebody who does not lead");
    c.told(|now| now.leads = true);
    assert_eq!(c.press("Presenters"), []);
    for label in ["Everybody may speak", "Everybody may show a camera", "Everybody may share a screen"] {
        assert!(c.ticked(label), "{label}");
    }
    assert!(!c.says(" presents"), "where everybody may do everything nobody has to");
    assert_eq!(c.press("Everybody may show a camera"), act(CallAct::OnlyPresenters(SHOW)));
    c.roles(SHOW, &[]);
    assert!(!c.ticked("Everybody may show a camera") && c.ticked("Everybody may speak"));
    assert_eq!(c.press("Everybody may share a screen"), act(CallAct::OnlyPresenters(SHOW | SHARE)));
    assert_eq!(c.press("Everybody may show a camera"), act(CallAct::OnlyPresenters(0)));

    assert!(!c.has("ana@example.org presents"), "whoever leads may do everything");
    assert_eq!(c.press("cleo@example.org presents"), act(CallAct::Present(CLEO.into())));
    c.roles(SHOW, &[CLEO]);
    assert!(c.ticked("cleo@example.org presents") && !c.ticked("bo@example.org presents"));
    assert!(c.says("Only presenters may show a camera. Presenters: cleo@example.org."));
    c.h.get_by_label("cleo@example.org presents").focus();
    c.h.run_steps(4);
    c.h.key_press(Key::Space);
    c.h.run_steps(4);
    assert_eq!(c.h.state_mut().take_actions(), act(CallAct::StopPresenting(CLEO.into())));
    // Bo leaves: the focus stays where it is.
    let open = OpenCall { call: 7, video: false, started_by: ME.into(), started_ms: 0, participants: vec![CLEO.into(), ME.into()] };
    c.h.state_mut().apply(Update::Calls { room: "general".into(), open: Some(open), lines: Vec::new() });
    c.h.run_steps(4);
    assert!(!c.has("bo@example.org presents") && c.h.get_by_label("cleo@example.org presents").is_focused());
}

#[test]
fn the_choice_opens_from_the_command_box() {
    let mut c = Call::new(1100.0);
    c.told(|now| now.leads = true);
    c.roles(0, &[]);
    c.h.key_press_modifiers(Modifiers::CTRL | Modifiers::COMMAND, Key::K);
    c.h.run_steps(4);
    c.h.get_by_label("Room, person or command").type_text("who presents");
    c.h.run_steps(4);
    c.h.key_press(Key::Enter);
    c.h.run_steps(4);
    assert!(c.has("Everybody may speak") && c.h.get_by_label("Presenters").is_focused());
}

#[test]
fn somebody_who_may_not_is_told_and_nothing_is_turned_on() {
    let mut c = Call::new(1100.0);
    c.h.state_mut().offer_screens();
    c.roles(0, &[]);
    c.roles(EVERYTHING, &[BO]);
    c.muted(true);
    assert_eq!(c.announced(), "Only presenters may speak, show a camera and share a screen now. Your microphone is muted.");
    assert!(c.says("Presenters: bo@example.org."));
    for (button, may) in [("Unmute microphone", "speak"), ("Turn camera on", "show a camera"), ("Share screen", "share a screen")] {
        assert_eq!(c.press(button), [], "{button}");
        assert_eq!(c.announced(), format!("Only presenters may {may} in this call. Raise your hand to ask."));
    }
    // What is on can always be turned off.
    c.h.state_mut().apply(Update::CallPictures(CallPicturesState { camera_on: true, ..Default::default() }));
    c.h.run_steps(4);
    assert_eq!(c.press("Turn camera off"), [Action::Room(Command::CallCamera { on: false })]);

    c.roles(EVERYTHING, &[BO, ME]);
    assert_eq!(c.announced(), "You may speak, show a camera and share a screen now.");
    assert!(c.says("Presenters: you, bo@example.org."));
    assert_eq!(c.press("Unmute microphone"), [Action::Room(Command::CallMute { on: false })]);
    c.roles(EVERYTHING, &[ME, "p1@example.org", "p2@example.org", "p3@example.org", "p4@example.org"]);
    assert!(c.says("Presenters: you, p1@example.org, p2@example.org and 2 more."));
    // Muted already: only that they may not is said.
    c.roles(SPEAK, &[BO]);
    assert_eq!(c.announced(), "Only presenters may speak now.");
}

#[test]
fn somebody_who_comes_later_is_told_too() {
    let mut c = Call::new(1100.0);
    c.roles(SHARE, &[]);
    assert_eq!(c.announced(), "Only presenters may share a screen now.");
    assert!(c.says("Only presenters may share a screen.") && !c.says("Presenters:"));
}

#[test]
fn a_phone_has_rows_a_finger_can_hit() {
    let mut c = Call::new(390.0);
    c.told(|now| now.leads = true);
    c.roles(SPEAK, &[]);
    c.press("Presenters");
    for label in ["Everybody may speak", "Everybody may share a screen", "bo@example.org presents", "cleo@example.org presents"] {
        let at = c.h.get_by_label(label).rect();
        assert!(at.height() >= 44.0 && at.left() >= 0.0 && at.right() <= 390.0, "{label}: {at:?}");
    }
}
