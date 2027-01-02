//! T451: the call bar, driven headless through egui's accessibility tree. While this app is in a call it is above every
//! pane; it mutes and unmutes, leads back to the call's room, and says who speaks and what is wrong with the sound.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::room_view::OpenCall;
use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_ui_model::{CallPicturesState, CallSoundState, Command, DeviceTrouble, SoundLink};
use egui::{Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const ME: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const LONG: &str = "someone.with.a.rather.long.name.indeed.and.then.some@example.org";

fn in_call(width: f32) -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size([width, 700.0])
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    h.state_mut().apply(Update::SignedIn { email: ME.to_owned(), rooms: vec!["general".into(), "other".into()] });
    let people = vec![BO.to_owned(), ME.to_owned()];
    let open = OpenCall { call: 7, video: false, started_by: ME.into(), started_ms: 0, participants: people };
    h.state_mut().apply(Update::Calls { room: "general".into(), open: Some(open), lines: Vec::new() });
    h.state_mut().apply(Update::InCall { room: "general".into(), call: Some(7), reason: None });
    h.run_steps(4);
    h.state_mut().take_actions();
    h
}

fn sounds(h: &mut Harness<'_, Window>, change: impl Fn(&mut CallSoundState)) {
    let mut sound = CallSoundState::only(SoundLink::Connected);
    change(&mut sound);
    h.state_mut().apply(Update::CallSound(sound));
    h.run_steps(4);
}

fn says(h: &Harness<'_, Window>, text: &str) -> bool {
    h.query_by_label_contains(text).is_some()
}

#[test]
fn a_poor_connection_is_said_while_it_lasts() {
    let mut h = in_call(360.0);
    sounds(&mut h, |sound| (sound.poor.said, sound.poor.late) = (true, true));
    let line = h.get_by_label("The connection is poor: the others do not hear all you say and what is said arrives late.");
    assert!(line.accesskit_node().data().live() == Some(egui::accesskit::Live::Polite) && line.rect().right() <= 360.0);
    sounds(&mut h, |sound| (sound.poor.said, sound.poor.heard, sound.poor.late) = (true, true, true));
    assert!(says(&h, "the others do not hear all you say, you do not hear all they say and what is said arrives late."));
    // Muted, nobody misses anything of theirs, and it is not good for that.
    sounds(&mut h, |sound| (sound.poor.said, sound.poor.heard, sound.muted) = (true, true, true));
    assert!(says(&h, "The connection is poor: you do not hear all they say."));
    sounds(&mut h, |sound| (sound.poor.said, sound.muted) = (true, true));
    assert!(!says(&h, "The connection is"));
    sounds(&mut h, |sound| sound.poor.said = true);
    assert!(says(&h, "The connection is poor: the others do not hear all you say."));
    sounds(&mut h, |_| {});
    assert!(!says(&h, "poor") && says(&h, "The connection is good again."));
}

#[test]
fn what_was_said_of_a_call_goes_with_it() {
    let mut h = in_call(1100.0);
    let enter = |h: &mut Harness<'_, Window>, call| {
        h.state_mut().apply(Update::InCall { room: "general".into(), call, reason: None });
        h.run_steps(4);
    };
    sounds(&mut h, |_| {});
    sounds(&mut h, |sound| sound.muted = true);
    assert!(says(&h, "Your microphone is muted."));
    enter(&mut h, None);
    assert!(!says(&h, "Your microphone is muted."));

    // The same when another call takes its place.
    enter(&mut h, Some(8));
    sounds(&mut h, |_| {});
    h.state_mut().apply(Update::CallPictures(CallPicturesState { camera_on: true, ..Default::default() }));
    h.run_steps(4);
    assert!(says(&h, "Your camera is on."));
    enter(&mut h, Some(9));
    assert!(!says(&h, "Your camera is on."));

    // What the window said since then about something else stays.
    sounds(&mut h, |_| {});
    sounds(&mut h, |sound| sound.muted = true);
    h.key_press_modifiers(Modifiers::ALT, Key::ArrowDown);
    h.run_steps(4);
    assert_eq!(h.state().announcement(), Some("Opened other."));
    enter(&mut h, None);
    assert_eq!(h.state().announcement(), Some("Opened other."));
}

#[test]
fn the_microphone_is_muted_from_anywhere() {
    let mut h = in_call(1100.0);
    assert!(h.query_by_label("Mute microphone").is_none(), "before the app has said how the call sounds");
    sounds(&mut h, |sound| sound.speaking = vec![BO.into()]);
    assert!(says(&h, "In a call in general. Speaking: bo@example.org"));
    h.get_by_label("Calendar").click();
    h.run_steps(4);
    h.state_mut().take_actions();
    h.get_by_label("Mute microphone").click();
    h.run_steps(4);
    assert_eq!(h.state_mut().take_actions(), [Action::Room(Command::CallMute { on: true })]);
    sounds(&mut h, |sound| sound.muted = true);
    assert!(says(&h, "You are muted.") && says(&h, "Your microphone is muted."));

    // By the keys, also while writing.
    h.get_by_label("Go to the call").click();
    h.run_steps(4);
    assert!(h.query_by_label("Go to the call").is_none());
    h.state_mut().take_actions();
    h.key_press_modifiers(Modifiers::CTRL | Modifiers::COMMAND, Key::D);
    h.run_steps(4);
    assert_eq!(h.state_mut().take_actions(), [Action::Room(Command::CallMute { on: false })]);
    sounds(&mut h, |_| {});
    assert!(says(&h, "Your microphone is on.") && !says(&h, "You are muted."));

    // Out of the call there is no bar, and the next call starts without what was said of this one.
    sounds(&mut h, |sound| sound.muted = true);
    h.state_mut().apply(Update::InCall { room: "general".into(), call: None, reason: None });
    h.run_steps(4);
    assert!(!says(&h, "In a call in") && h.query_by_label("Unmute microphone").is_none());
    h.key_press_modifiers(Modifiers::CTRL | Modifiers::COMMAND, Key::D);
    h.run_steps(4);
    assert!(h.state_mut().take_actions().is_empty());
    h.state_mut().apply(Update::InCall { room: "general".into(), call: Some(8), reason: None });
    h.run_steps(4);
    assert!(says(&h, "In a call in") && h.state().call_muted().is_none());
}

#[test]
fn it_says_what_is_wrong() {
    let mut h = in_call(1100.0);
    sounds(&mut h, |sound| sound.link = SoundLink::Connecting);
    let line = h.get_by_label_contains("Connecting the sound");
    assert_eq!(line.accesskit_node().data().live(), Some(egui::accesskit::Live::Polite));
    sounds(&mut h, |sound| (sound.microphone, sound.speaker) = (Some(DeviceTrouble::Denied), Some(DeviceTrouble::Missing)));
    assert!(says(&h, "does not let this app use the microphone, so the others cannot hear you"));
    assert!(says(&h, "There is no speaker, so you cannot hear the others."));
    sounds(&mut h, |sound| sound.microphone = Some(DeviceTrouble::Asking));
    assert!(says(&h, "asks you whether this app may use the microphone. Until you allow it, the others cannot hear you."));
    assert!(!says(&h, "does not let"), "nobody refused yet");
    for link in [SoundLink::NotOffered, SoundLink::NotHere] {
        sounds(&mut h, |sound| sound.link = link);
        assert!(says(&h, "have no sound") && h.query_by_label("Mute microphone").is_none(), "nothing to mute");
    }
}

#[test]
fn it_fits_in_every_window() {
    for width in [360.0, 700.0, 1400.0] {
        let mut h = in_call(width);
        sounds(&mut h, |sound| {
            sound.speaking = vec![LONG.into(), BO.into()];
            sound.microphone = Some(DeviceTrouble::Other("the device answered with something that takes quite a while to say".into()));
        });
        let window = h.ctx.content_rect();
        for text in ["Mute microphone", "In a call in", "takes quite a while"] {
            let place = h.get_by_label_contains(text).rect();
            assert!(window.contains_rect(place), "{width} wide: {text} {place:?}");
        }
        if width < 600.0 {
            assert!(h.get_by_label("Mute microphone").rect().height() >= 44.0);
        }
    }
}

#[test]
fn the_focus_stays_on_its_button() {
    let mut h = in_call(1100.0);
    sounds(&mut h, |_| {});
    h.get_by_label("Mute microphone").focus();
    h.run_steps(2);
    let on = |h: &Harness<'_, Window>, label: &str| h.get_by_label(label).accesskit_node().is_focused();
    assert!(on(&h, "Mute microphone"));
    // A line above the bar, a problem in it, another room behind it.
    h.state_mut().apply(Update::Failed("The message was not sent.".into()));
    h.run_steps(4);
    assert!(on(&h, "Mute microphone"));
    sounds(&mut h, |sound| (sound.muted, sound.microphone) = (true, Some(DeviceTrouble::Missing)));
    assert!(on(&h, "Unmute microphone"));
    h.key_press_modifiers(Modifiers::CTRL | Modifiers::COMMAND, Key::Num3);
    h.run_steps(4);
    h.get_by_label("Unmute microphone").focus();
    h.run_steps(2);
    h.state_mut().apply(Update::Failed("The message was not sent again.".into()));
    h.run_steps(4);
    assert!(on(&h, "Unmute microphone"));
}
