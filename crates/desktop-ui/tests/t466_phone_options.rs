//! T466: the message box stays in view on a phone while the room's options are open in a call with a picture, every option
//! can still be reached, and the options close when a call starts.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::room_view::OpenCall;
use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_ui_model::{CallPicture, CallPicturesState, CallSoundState, CallStage, Command, DeviceChoice, PictureImage, SoundLink};
use egui::{Key, Modifiers, Rect, pos2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

const ME: &str = "ana@example.org";
const BO: &str = "bo@example.org";

fn conversation(size: [f32; 2]) -> (Harness<'static, Window>, CallStage) {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    let stage = CallStage::default();
    h.state_mut().set_call_stage(stage.clone(), false);
    h.state_mut().set_sound_choice(DeviceChoice::default());
    h.state_mut().apply(Update::SignedIn { email: ME.to_owned(), rooms: vec!["general".into()] });
    h.state_mut().apply(Update::MembersOffered(true));
    h.state_mut().apply(Update::MentionsOnlyOffered(true));
    h.run_steps(4);
    h.get_by_label("general").click();
    h.run_steps(4);
    let _ = h.state_mut().take_actions();
    (h, stage)
}

fn tap(h: &mut Harness<'_, Window>, label: &str) {
    h.get_by_label(label).click();
    h.run_steps(4);
}

fn call(h: &mut Harness<'_, Window>, inside: bool) {
    let people = if inside { vec![BO.to_owned(), ME.to_owned()] } else { vec![BO.to_owned()] };
    let open = OpenCall { call: 7, video: true, started_by: BO.into(), started_ms: 0, participants: people };
    h.state_mut().apply(Update::Calls { room: "general".into(), open: Some(open), lines: Vec::new() });
    if inside {
        h.state_mut().apply(Update::InCall { room: "general".into(), call: Some(7), reason: None });
        h.state_mut().apply(Update::CallSound(CallSoundState::only(SoundLink::Connected)));
    }
    h.run_steps(4);
}

#[test]
fn the_message_box_stays_in_view() {
    // A usual phone, and a small one.
    for size in [[360.0, 760.0], [320.0, 568.0]] {
        let (mut h, stage) = conversation(size);
        let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(size[0], size[1]));
        let of_call = stage.begin();
        call(&mut h, true);
        of_call.put((Some(BO.to_owned()), CallPicture::Camera), PictureImage { width: 64, height: 48, rgba: [90, 60, 40, 255].repeat(64 * 48) });
        h.state_mut().apply(Update::CallPictures(CallPicturesState { shown: vec![(BO.into(), CallPicture::Camera)], ..Default::default() }));
        h.run_steps(4);
        let places = |h: &Harness<'_, Window>| ["Message", "Send", "Options", "Leave call"].map(|label| h.get_by_label(label).rect());
        let before = places(&h);
        assert!(before.iter().all(|place| screen.contains_rect(*place)), "{size:?}: {before:?}");
        tap(&mut h, "Options");
        // Nothing moves: a second tap must not end the call.
        assert_eq!(places(&h), before, "{size:?}");
        // With the keys everything is reached, and what has the focus is in view.
        h.get_by_label("Options").focus();
        h.run_steps(4);
        let top = h.get_by_label("Options").rect().bottom();
        for _ in 0..12 {
            if h.get_by_label("Members").is_focused() {
                break;
            }
            h.key_press_modifiers(Modifiers::NONE, Key::Tab);
            h.run_steps(8);
        }
        let last = h.get_by_label("Members");
        assert!(last.is_focused() && last.rect().top() >= top, "{size:?}");
        assert!(last.rect().bottom() <= h.get_by_label("Message").rect().top() + 1.0, "{size:?}: {}", last.rect());
    }
}

#[test]
fn the_options_close_when_a_call_starts() {
    for (label, video) in [("Call", false), ("Video call", true)] {
        let (mut h, _stage) = conversation([360.0, 760.0]);
        tap(&mut h, "Options");
        tap(&mut h, label);
        assert!(h.state_mut().take_actions().contains(&Action::Room(Command::CallStart { room: "general".into(), video })));
        assert!(h.query_by_label("Mark as unread").is_none(), "{label}");
        assert!(h.get_by_label("Options").is_focused(), "{label}: what had the focus is gone");
    }
    let (mut h, _stage) = conversation([360.0, 760.0]);
    call(&mut h, false);
    tap(&mut h, "Options");
    tap(&mut h, "Join call");
    assert!(h.query_by_label("Mark as unread").is_none());
}
