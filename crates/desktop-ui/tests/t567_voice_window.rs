//! T567, the window: a voice message is recorded beside the message being written, can be heard before it is sent, and plays
//! under the message it came with. The microphone is on only while the window shows it.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::room_view::Shown;
use crewcraft_client_core::timeline::Line;
use crewcraft_desktop_ui::voice::{VoiceAsk, VoiceNews};
use crewcraft_desktop_ui::{Action, FileChip, NewerApp, Update, Window, fonts};
use crewcraft_ui_model::Command;
use egui::accesskit::Role;
use egui::{Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const ROOM: &str = "general";
const OTHER: &str = "plans";
const RECORD: &str = "Record a voice message";
const STOP: &str = "Stop recording and attach it";
const DISCARD: &str = "Discard the recording";

type App = Harness<'static, Window>;

fn chat(size: [f32; 2]) -> App {
    let mut window = Window::new();
    window.offer_voice();
    window.apply(Update::SignedIn { email: "ana@example.org".into(), rooms: vec![ROOM.into(), OTHER.into()] });
    let builder = Harness::builder().with_size(size).with_context_setup(|ctx| ctx.set_fonts(fonts()));
    let mut h = builder.build_ui_state(|ui, window: &mut Window| window.ui(ui), window);
    h.run();
    h.state_mut().take_actions();
    h
}

fn wide() -> App {
    chat([1100.0, 700.0])
}

fn asked(h: &mut App) -> Vec<VoiceAsk> {
    let asks = h.state_mut().take_actions().into_iter();
    asks.filter_map(|action| if let Action::Voice(ask) = action { Some(ask) } else { None }).collect()
}

fn told(h: &mut App, news: VoiceNews) {
    h.state_mut().apply(Update::Voice(news));
    h.run_steps(4);
}

fn click(h: &mut App, button: &str) -> Vec<VoiceAsk> {
    h.get_by_role_and_label(Role::Button, button).click();
    h.run_steps(4);
    asked(h)
}

fn recording(h: &mut App) {
    assert_eq!(click(h, RECORD), [VoiceAsk::Record { room: ROOM.into() }]);
    told(h, VoiceNews::Recording { seconds: 0 });
}

fn chip(n: u8, name: &str) -> FileChip {
    FileChip { file: [n; 16], name: name.into(), size: 9_000 }
}

fn recorded(note: Option<&str>) -> VoiceNews {
    VoiceNews::Recorded { room: ROOM.into(), seconds: 65, note: note.map(str::to_owned) }
}

fn is_off(h: &App, button: &str) -> bool {
    h.get_by_role_and_label(Role::Button, button).accesskit_node().is_disabled()
}

#[test]
fn it_is_recorded_heard_and_sent_with_the_message() {
    let mut h = wide();
    assert_eq!(click(&mut h, RECORD), [VoiceAsk::Record { room: ROOM.into() }]);
    h.get_by_label("Waiting for the microphone");
    assert!(h.get_by_role_and_label(Role::Button, STOP).is_focused(), "the same key ends it");
    told(&mut h, VoiceNews::Recording { seconds: 0 });
    assert_eq!(h.state().announcement(), Some("Recording."));
    told(&mut h, VoiceNews::Recording { seconds: 65 });
    h.get_by_label("Recording 1:05");
    assert!(is_off(&h, RECORD) && is_off(&h, "Send"), "the message waits for it");

    h.key_press(Key::Enter);
    h.run_steps(4);
    assert_eq!(asked(&mut h), [VoiceAsk::Stop { keep: true }]);
    told(&mut h, recorded(None));
    assert_eq!(h.state().announcement(), Some("The voice message of 1:05 is attached."));
    assert!(h.query_by_role_and_label(Role::Button, STOP).is_none());
    assert!(h.get_by_label("Message").is_focused());
    assert!(is_off(&h, "Send"), "it is still on its way");
    h.state_mut().apply(Update::Uploaded { room: ROOM.into(), file: chip(1, "voice.ogg") });
    h.run_steps(4);

    // Heard before it is sent.
    assert_eq!(click(&mut h, "Play voice.ogg"), [VoiceAsk::Play { file: [1; 16], size: 9_000 }]);
    told(&mut h, VoiceNews::Playing { file: [1; 16], at: 3, length: 65 });
    h.get_by_label("0:03 of 1:05");
    assert_eq!(click(&mut h, "Stop voice.ogg"), [VoiceAsk::Silence]);
    h.get_by_role_and_label(Role::Button, "Send").click();
    h.run_steps(4);
    let post = Command::PostFiles { room: ROOM.into(), text: String::new(), files: vec![[1; 16]] };
    assert_eq!(h.state_mut().take_actions(), [Action::Room(post)]);
}

#[test]
fn what_is_discarded_goes_nowhere() {
    let mut h = wide();
    recording(&mut h);
    assert_eq!(click(&mut h, DISCARD), [VoiceAsk::Stop { keep: false }]);
    assert!(h.query_by_role_and_label(Role::Button, DISCARD).is_none() && !h.state().recording());
    assert!(h.get_by_label("Message").is_focused());
    assert!(!is_off(&h, "Send"));
}

#[test]
fn the_microphone_is_never_on_unseen() {
    // Another room.
    let mut h = wide();
    recording(&mut h);
    h.key_press_modifiers(Modifiers::ALT, Key::ArrowDown);
    h.run_steps(4);
    assert_eq!(asked(&mut h), [VoiceAsk::Stop { keep: true }]);
    // It still goes to the message it was for.
    told(&mut h, recorded(None));
    h.state_mut().apply(Update::Uploaded { room: ROOM.into(), file: chip(1, "voice.ogg") });
    h.run_steps(4);
    assert!(h.query_by_label("Remove voice.ogg").is_none());
    h.key_press_modifiers(Modifiers::ALT, Key::ArrowUp);
    h.run_steps(4);
    h.get_by_label("Remove voice.ogg");
    // A page over the room.
    h.state_mut().take_actions();
    recording(&mut h);
    h.key_press_modifiers(Modifiers::COMMAND, Key::Num1);
    h.run_steps(4);
    assert_eq!(asked(&mut h), [VoiceAsk::Stop { keep: true }]);
    // A call.
    let mut h = wide();
    recording(&mut h);
    h.state_mut().apply(Update::InCall { room: ROOM.into(), call: Some(7), reason: None });
    h.run_steps(4);
    assert_eq!(asked(&mut h), [VoiceAsk::Stop { keep: true }]);
    told(&mut h, recorded(None));
    assert_eq!(click(&mut h, RECORD), [], "nor does one begin in a call");
    h.get_by_label("Leave the call to record a voice message.");
    // Signing out.
    let mut h = wide();
    recording(&mut h);
    h.state_mut().apply(Update::SignedOut);
    assert_eq!(asked(&mut h), [VoiceAsk::Stop { keep: false }]);
}

#[test]
fn a_window_out_of_sight_switches_the_microphone_off_and_keeps_what_was_said() {
    let mut h = wide();
    recording(&mut h);
    let context = h.ctx.clone();
    // The app looks each time it hears how long the recording is.
    for seconds in [3, 4] {
        let window = h.state_mut();
        window.out_of_sight();
        window.apply(Update::Voice(VoiceNews::Recording { seconds }));
        window.undrawn(&context, 5.0);
    }
    assert_eq!(asked(&mut h), [VoiceAsk::Stop { keep: true }]);
}

#[test]
fn it_ends_by_itself_or_never_begins_and_the_person_hears_why() {
    let mut h = wide();
    recording(&mut h);
    told(&mut h, recorded(Some("The microphone went away.")));
    h.get_by_label("The microphone went away.");
    assert!(h.get_by_label("Message").is_focused(), "its Stop button had the focus and is gone");
    h.state_mut().apply(Update::Uploaded { room: ROOM.into(), file: chip(1, "voice.ogg") });
    // Somebody who is elsewhere stays there.
    click(&mut h, RECORD);
    h.get_by_label("Search messages").focus();
    h.run_steps(2);
    told(&mut h, VoiceNews::NotRecorded("There is no microphone.".into()));
    h.get_by_label("There is no microphone.");
    assert!(!h.state().recording() && !is_off(&h, "Send"));
    assert!(h.get_by_label("Search messages").is_focused());
}

fn with_message(h: &mut App) {
    let line = Line { cursor: 1, author: "ben@example.org".into(), html: "Listen".into(), edited: false };
    h.state_mut().apply(Update::Snapshot { room: ROOM.into(), shown: vec![Shown::Line(line)] });
    let files = vec![chip(1, "voice.ogg"), chip(2, "other.OPUS"), chip(3, "notes.pdf"), FileChip { size: 1 << 30, ..chip(4, "large.ogg") }];
    h.state_mut().apply(Update::Attachments { room: ROOM.into(), files: vec![(1, files)] });
    h.run_steps(6);
    h.state_mut().take_actions();
}

#[test]
fn a_voice_message_plays_under_its_message() {
    let mut h = wide();
    with_message(&mut h);
    for no_sound in ["Play notes.pdf", "Play large.ogg"] {
        assert!(h.query_by_label(no_sound).is_none(), "{no_sound}");
    }
    let play = |n: u8| VoiceAsk::Play { file: [n; 16], size: 9_000 };
    assert_eq!(click(&mut h, "Play voice.ogg"), [play(1)]);
    // Another one takes its place, and what is still said of the first changes nothing.
    assert_eq!(click(&mut h, "Play other.OPUS"), [play(2)]);
    told(&mut h, VoiceNews::Played { file: [1; 16], failed: None });
    h.get_by_label("Play voice.ogg");
    told(&mut h, VoiceNews::Playing { file: [2; 16], at: 1, length: 4 });
    h.get_by_label("0:01 of 0:04");
    told(&mut h, VoiceNews::Played { file: [2; 16], failed: Some("No speaker.".into()) });
    h.get_by_label("Play other.OPUS");
    h.get_by_label("No speaker.");
    // Not while the microphone would hear it.
    recording(&mut h);
    assert_eq!(click(&mut h, "Play voice.ogg"), []);
    h.get_by_label("Stop the recording first.");
}

#[test]
fn it_is_on_a_phone_and_in_the_list_of_commands() {
    let mut h = chat([390.0, 780.0]);
    h.state_mut().apply(Update::PicksFiles);
    h.run_steps(2);
    h.get_by_label_contains(ROOM).click();
    h.run_steps(4);
    asked(&mut h);
    recording(&mut h);
    for button in [STOP, DISCARD] {
        let size = h.get_by_role_and_label(Role::Button, button).rect();
        assert!(size.height() >= 44.0 && size.right() <= 390.0, "{button}: {size:?}");
    }
    assert_eq!(click(&mut h, STOP), [VoiceAsk::Stop { keep: true }]);
    told(&mut h, recorded(None));
    h.state_mut().apply(Update::Uploaded { room: ROOM.into(), file: chip(1, "voice.ogg") });
    h.run_steps(4);
    assert!(h.get_by_role_and_label(Role::Button, RECORD).is_focused(), "the message box would raise the keyboard");

    let mut h = wide();
    h.key_press_modifiers(Modifiers::COMMAND, Key::K);
    h.run_steps(4);
    h.get_by_label("Room, person or command").type_text("record a voice");
    h.run_steps(4);
    h.key_press(Key::Enter);
    h.run_steps(6);
    assert_eq!(asked(&mut h), [VoiceAsk::Record { room: ROOM.into() }]);
    assert!(h.get_by_role_and_label(Role::Button, STOP).is_focused());
}

#[test]
fn an_app_that_cannot_record_offers_nothing() {
    let mut window = Window::new();
    window.apply(Update::SignedIn { email: "ana@example.org".into(), rooms: vec![ROOM.into()] });
    let mut h = Harness::builder()
        .with_size([1100.0, 700.0])
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), window);
    h.run();
    with_message(&mut h);
    assert!(h.query_by_label(RECORD).is_none() && h.query_by_label("Play voice.ogg").is_none());
    h.get_by_label("Save voice.ogg");
}

#[test]
fn a_needed_update_waits_until_the_person_is_done() {
    let mut h = wide();
    recording(&mut h);
    let newer = NewerApp { current: "2026.12.1".into(), newest: "2027.1.1".into(), required: true, link: String::new() };
    h.state_mut().apply(Update::AppVersion(Some(newer)));
    h.run_steps(4);
    assert!(!h.state().must_update());
    click(&mut h, DISCARD);
    assert!(h.state().must_update());
}

#[test]
fn a_file_that_arrives_does_not_take_the_focus_off_record() {
    let mut h = wide();
    h.get_by_role_and_label(Role::Button, RECORD).focus();
    h.run_steps(2);
    h.state_mut().apply(Update::Uploaded { room: ROOM.into(), file: chip(1, "voice.ogg") });
    h.run_steps(4);
    assert!(h.get_by_role_and_label(Role::Button, RECORD).is_focused());
}
