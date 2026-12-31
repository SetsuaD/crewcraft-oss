//! T370k2: the window counts the guests in a call and calls them by the names they gave.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeMap;

use crewcraft_client_core::call_acts::CallNow;
use crewcraft_client_core::room_view::OpenCall;
use crewcraft_desktop_ui::{CallWindowOffer, Update, Window, fonts};
use crewcraft_ui_model::{CallPicture, CallPicturesState, CallSoundState, CallStage, PictureImage, SoundLink};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

const ME: &str = "ana@example.org";
const GUS: &str = "guest:5";

#[test]
fn guests_are_counted_and_called_by_their_names() {
    let mut h = Harness::builder()
        .with_size([1300.0, 900.0])
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    let stage = CallStage::default();
    h.state_mut().set_call_stage(stage.clone(), true);
    h.state_mut().offer_call_window(CallWindowOffer { icon: None, stays_on_top: false });
    let room = || "general".to_owned();
    h.state_mut().apply(Update::SignedIn { email: ME.into(), rooms: vec![room()] });
    let open = OpenCall { call: 7, video: true, started_by: ME.into(), started_ms: 0, participants: vec![ME.into()] };
    h.state_mut().apply(Update::Calls { room: room(), open: Some(open), lines: Vec::new() });
    h.state_mut().apply(Update::InCall { room: room(), call: Some(7), reason: None });
    h.state_mut().apply(Update::CallNow(CallNow { leads: true, ..CallNow::default() }));
    h.state_mut().apply(Update::CallSecurity { room: room(), call: 7, kid: 1, from: vec![GUS.into()] });
    h.state_mut().apply(Update::CallGuests { room: room(), guests: BTreeMap::from([(GUS.into(), "Guest Gus".into())]) });
    h.state_mut().apply(Update::CallSound(CallSoundState { speaking: vec![GUS.into()], ..CallSoundState::only(SoundLink::Connected) }));
    let picture = (GUS.to_owned(), CallPicture::Camera);
    // The pictures last as long as this does.
    let of_call = stage.begin();
    of_call.put((Some(GUS.into()), CallPicture::Camera), PictureImage { width: 2, height: 2, rgba: vec![255; 16] });
    let pictures = CallPicturesState { shown: vec![picture], screen_waits: Some(GUS.into()), ..Default::default() };
    h.state_mut().apply(Update::CallPictures(pictures));
    h.run_steps(4);

    let says = |h: &Harness<'_, Window>, text: &str| h.query_all_by_label_contains(text).next().is_some();
    assert!(says(&h, "In call (2)") && says(&h, "keys from 1 of 1"));
    assert!(says(&h, "Speaking: Guest Gus") && says(&h, "Camera of Guest Gus"));
    assert!(says(&h, "Guest Gus is sharing a screen already") && says(&h, "Guest Gus turned the camera on"));
    assert!(!says(&h, GUS), "nobody reads a number for a person");
    h.get_by_label("React").click();
    h.run_steps(4);
    assert!(says(&h, "Mute everybody else") && !says(&h, "Spotlight"), "the server puts no guest in the spotlight");
    h.get_by_label("React").click();
    h.run_steps(4);
    h.get_by_label("Pop out the call").click();
    h.run_steps(4);
    assert!(says(&h, "In the call: you, Guest Gus."));

    // They leave.
    h.state_mut().apply(Update::CallGuests { room: room(), guests: BTreeMap::new() });
    h.run_steps(4);
    assert!(says(&h, "In call (1)") && says(&h, "In the call: you."));
}
