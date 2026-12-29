//! T465: the call bar says which pictures this connection is too slow for, and stops when they are back.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::room_view::OpenCall;
use crewcraft_desktop_ui::{Update, Window, fonts, no_room_problem};
use crewcraft_ui_model::{CallPicture, CallPicturesState, CallSoundState, CallStage, DeviceChoice, SoundLink};
use egui::accesskit::Live;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const ME: &str = "ana@example.org";
const BO: &str = "bo@example.org";
const CLEO: &str = "cleo@example.org";

fn missing(of: &[(&str, CallPicture)]) -> CallPicturesState {
    let of: Vec<_> = of.iter().map(|(person, picture)| ((*person).to_owned(), *picture)).collect();
    CallPicturesState { shown: of.clone(), no_room: of, ..Default::default() }
}

#[test]
fn the_call_bar_says_what_is_missing() {
    let mut h = Harness::builder()
        .with_size([360.0, 760.0])
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    h.state_mut().set_call_stage(CallStage::default(), true);
    h.state_mut().set_sound_choice(DeviceChoice::default());
    h.state_mut().apply(Update::SignedIn { email: ME.to_owned(), rooms: vec!["general".into()] });
    let open = OpenCall { call: 7, video: false, started_by: ME.into(), started_ms: 0, participants: vec![BO.into(), ME.into()] };
    h.state_mut().apply(Update::Calls { room: "general".into(), open: Some(open), lines: Vec::new() });
    h.state_mut().apply(Update::InCall { room: "general".into(), call: Some(7), reason: None });
    h.state_mut().apply(Update::CallSound(CallSoundState::only(SoundLink::Connected)));
    h.state_mut().apply(Update::CallPictures(missing(&[(BO, CallPicture::Screen)])));
    h.run_steps(4);
    let line = h.get_by_label("Your connection is too slow for the screen of bo@example.org. It comes back when there is room.");
    assert!(line.accesskit_node().data().live() == Some(Live::Polite) && line.rect().right() <= 360.0);
    h.state_mut().apply(Update::CallPictures(CallPicturesState { no_room: Vec::new(), ..missing(&[(BO, CallPicture::Screen)]) }));
    h.run_steps(4);
    assert!(h.query_by_label_contains("too slow").is_none());
}

#[test]
fn several_are_one_sentence() {
    let says = no_room_problem(&missing(&[(BO, CallPicture::Camera), (CLEO, CallPicture::Camera), (CLEO, CallPicture::Screen)])).unwrap();
    assert_eq!(
        says,
        "Your connection is too slow for the camera of bo@example.org, the camera of cleo@example.org and the screen of cleo@example.org. They come back when there is room."
    );
    assert_eq!(no_room_problem(&CallPicturesState::default()), None);
}
