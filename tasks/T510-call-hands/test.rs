//! T510: raised hands, reactions, muting everybody else and the spotlight in the window, driven headless through egui's
//! accessibility tree: what each control asks for, who sees which, what is said and shown, and where the focus goes.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::call_acts::{CallAct, CallNow, CallReaction};
use crewcraft_client_core::room_view::OpenCall;
use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_ui_model::{CallPicture, CallPicturesState, CallSoundState, CallStage, Command, PictureImage, SoundLink, StageOfCall};
use egui::accesskit::Toggled;
use egui::{Key, Modifiers, Rect};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const ME: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CLEO: &str = "cleo@example.org";

struct Call {
    h: Harness<'static, Window>,
    stage: CallStage,
    of_call: StageOfCall,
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
        let mut call = Self { h, of_call: stage.begin(), stage, now: CallNow::default() };
        call.enter(Some(7));
        call
    }

    fn enter(&mut self, call: Option<u64>) {
        let participants = vec![BO.to_owned(), ME.to_owned()];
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

    fn cameras(&mut self, who: &[&str]) {
        self.of_call = self.stage.begin();
        let mut state = CallPicturesState::default();
        for person in who {
            let of = (Some((*person).to_owned()).filter(|person| person != ME), CallPicture::Camera);
            self.of_call.put(of, PictureImage { width: 64, height: 48, rgba: [200, 90, 40, 255].repeat(64 * 48) });
            if *person == ME {
                state.camera_on = true;
            } else {
                state.shown.push(((*person).to_owned(), CallPicture::Camera));
            }
        }
        self.h.state_mut().apply(Update::CallPictures(state));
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

    fn at(&self, label: &str) -> Rect {
        self.h.get_by_label(label).rect()
    }
}

fn act(act: CallAct) -> [Action; 1] {
    [Action::Room(Command::CallAct { act })]
}

fn reaction(person: &str, reaction: u8, number: u64) -> CallReaction {
    CallReaction { person: person.into(), reaction, number }
}

#[test]
fn a_hand_goes_up_and_down() {
    let mut c = Call::new(1100.0);
    assert!(!c.has("Raise hand") && !c.has("React"), "a server that does not know hands");
    c.told(|_| {});
    assert_eq!(c.press("Raise hand"), act(CallAct::RaiseHand));
    assert!(!c.has("Lower hand"), "it is up when the server says so");
    c.told(|now| now.hands = vec![BO.into(), ME.into()]);
    assert!(c.says("Hands up: bo@example.org, you."));
    assert_eq!(c.announced(), "bo@example.org raised a hand. Your hand is up.");
    assert_eq!(c.press("Lower hand"), act(CallAct::LowerHand));
    c.told(|now| now.hands.clear());
    assert!(c.has("Raise hand") && !c.says("Hands up") && c.announced() == "Your hand is down.");

    // By the keys from another room, and from the command box.
    c.h.key_press_modifiers(Modifiers::ALT, Key::ArrowDown);
    c.h.run_steps(4);
    c.h.state_mut().take_actions();
    c.h.key_press_modifiers(Modifiers::CTRL | Modifiers::COMMAND | Modifiers::SHIFT, Key::H);
    c.h.run_steps(4);
    assert_eq!(c.h.state_mut().take_actions(), act(CallAct::RaiseHand));

    // What was so before the person came is shown and not said; and the next call has none of it.
    c.enter(Some(8));
    assert!(!c.has("Raise hand"));
    c.told(|now| now.hands = vec![BO.into()]);
    assert!(c.says("Hands up: bo@example.org.") && !c.announced().contains("raised a hand"));
    c.enter(None);
    assert!(!c.says("Hands up") && c.h.state().hand_up().is_none());
}

#[test]
fn reactions_are_chosen_and_seen() {
    let mut c = Call::new(1100.0);
    c.told(|_| {});
    assert!(!c.has("Heart"));
    assert!(c.press("React").is_empty());
    assert_eq!(c.h.get_by_label("React").accesskit_node().toggled(), Some(Toggled::True));
    assert_eq!(c.press("Heart"), act(CallAct::React(2)));
    assert!(c.has("Heart"), "they stay for the next one");
    c.cameras(&[BO]);
    c.told(|now| now.reactions = vec![reaction(BO, 3, 1), reaction(ME, 2, 2)]);
    assert!(c.says("bo@example.org: Laugh. you: Heart.") && c.has("Camera of bo@example.org, Laugh"));
    assert_eq!(c.announced(), "bo@example.org: Laugh.", "their own is not said to them");
    // It is said once, and the same reaction again is another one.
    c.told(|now| now.hands = vec![BO.into()]);
    assert_eq!(c.announced(), "bo@example.org raised a hand.");
    c.told(|now| now.reactions = vec![reaction(BO, 3, 3)]);
    assert_eq!(c.announced(), "bo@example.org: Laugh.");
    c.press("React");
    assert!(!c.has("Heart"));
}

#[test]
fn only_whoever_leads_may_mute_the_others_and_take_hands_down() {
    let mut c = Call::new(1100.0);
    c.told(|now| now.hands = vec![BO.into(), CLEO.into(), ME.into()]);
    c.cameras(&[BO, ME]);
    c.press("React");
    for label in ["Mute everybody else", "Lower all hands", "Lower the hand of bo@example.org", "Spotlight bo@example.org"] {
        assert!(!c.has(label), "{label}");
    }
    c.told(|now| now.leads = true);
    // All of it takes a few lines, each button one of them, and the room keeps the rest of the window.
    let line = c.at("Like").height();
    for label in ["Mute everybody else", "Lower the hand of cleo@example.org", "Spotlight yourself"] {
        let at = c.at(label);
        assert!(at.height() < 1.5 * line && at.right() <= 1100.0, "{label}: {at:?}");
    }
    let hands = c.h.get_by_label_contains("Hands up:").rect();
    assert!(hands.top() > c.at("Spotlight yourself").top() && hands.bottom() - c.at("React").top() < 8.0 * line, "{hands:?}");
    assert_eq!(c.press("Mute everybody else"), act(CallAct::MuteOthers));
    assert_eq!(c.press("Lower all hands"), act(CallAct::LowerHands));
    assert!(!c.has("Lower the hand of ana@example.org"), "that is the button above");
    assert_eq!(c.press("Lower the hand of cleo@example.org"), act(CallAct::LowerHandOf(CLEO.into())));

    // From the command box.
    c.h.key_press_modifiers(Modifiers::CTRL | Modifiers::COMMAND, Key::K);
    c.h.run_steps(4);
    c.h.get_by_label("Room, person or command").type_text("mute everybody");
    c.h.run_steps(4);
    c.h.key_press(Key::Enter);
    c.h.run_steps(4);
    assert_eq!(c.h.state_mut().take_actions(), act(CallAct::MuteOthers));

    // By the keys: the button goes with the hand, the focus does not.
    c.h.get_by_label("Lower the hand of bo@example.org").focus();
    c.h.run_steps(4);
    c.h.key_press(Key::Enter);
    c.h.run_steps(4);
    assert_eq!(c.h.state_mut().take_actions(), act(CallAct::LowerHandOf(BO.into())));
    c.told(|now| now.hands.clear());
    assert!(c.h.get_by_label("React").is_focused());
}

#[test]
fn who_muted_the_person_is_said_once() {
    let mut c = Call::new(1100.0);
    c.told(|_| {});
    let muted_by = |c: &mut Call, who: &str, at| c.told(|now| (now.muted_ms, now.muted_by) = (at, who.to_owned()));
    muted_by(&mut c, BO, 5);
    c.muted(true);
    assert_eq!(c.announced(), "bo@example.org muted everybody else. Your microphone is muted.");
    c.muted(false);
    c.muted(true);
    assert_eq!(c.announced(), "Your microphone is muted.", "this time it was the person");
    // Muted already: nothing changes for them, now or later.
    muted_by(&mut c, BO, 6);
    c.muted(false);
    c.muted(true);
    assert_eq!(c.announced(), "Your microphone is muted.");
    c.muted(false);
    muted_by(&mut c, ME, 7);
    assert_eq!(c.announced(), "You muted everybody else.");
}

#[test]
fn the_spotlight_is_large_until_the_person_chooses_another() {
    let mut c = Call::new(1100.0);
    c.told(|now| now.leads = true);
    c.cameras(&[BO, CLEO, ME]);
    let wide = |c: &Call, label: &str| c.at(label).width();
    assert!((wide(&c, "Camera of bo@example.org") - wide(&c, "Your camera")).abs() < 1.0);
    c.press("React");
    assert_eq!(c.press("Spotlight yourself"), act(CallAct::Spotlight(ME.into())));
    assert_eq!(c.press("Spotlight cleo@example.org"), act(CallAct::Spotlight(CLEO.into())));
    c.told(|now| now.spotlight = Some(CLEO.into()));
    assert_eq!(c.announced(), "cleo@example.org is in the spotlight.");
    assert!(c.says("In the spotlight: cleo@example.org.") && !c.has("Spotlight cleo@example.org"));
    assert!(wide(&c, "Camera of cleo@example.org") > 2.0 * wide(&c, "Camera of bo@example.org"));
    c.told(|now| now.spotlight = Some(ME.into()));
    assert_eq!(c.announced(), "You are in the spotlight.");
    assert!(wide(&c, "Your camera") > 2.0 * wide(&c, "Camera of cleo@example.org"));

    // The person's own choice goes before it.
    c.press("Camera of bo@example.org");
    assert!(wide(&c, "Camera of bo@example.org") > 2.0 * wide(&c, "Your camera"));
    assert_eq!(c.press("End the spotlight"), act(CallAct::EndSpotlight));
    c.told(|now| now.spotlight = None);
    assert_eq!(c.announced(), "Nobody is in the spotlight any more.");
}

#[test]
fn a_phone_reaches_every_reaction() {
    let mut c = Call::new(390.0);
    c.told(|now| (now.leads, now.hands) = (true, vec![BO.into()]));
    c.press("React");
    for label in ["Raise hand", "React", "Like"] {
        let at = c.at(label);
        assert!(at.height() >= 44.0 && at.right() <= 390.0, "{label}: {at:?}");
    }
    // The row is longer than the phone is wide: it moves along with the focus.
    assert!(c.at("Lower the hand of bo@example.org").right() > 390.0);
    c.h.get_by_label("Like").focus();
    for _ in 0..7 {
        c.h.key_press(Key::Tab);
        c.h.run_steps(20);
    }
    let last = c.h.get_by_label("Lower the hand of bo@example.org");
    assert!(last.is_focused() && last.rect().left() < 390.0, "{:?}", last.rect());
}
