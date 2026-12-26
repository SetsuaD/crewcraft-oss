//! T455: the call bar on a phone's narrow window. Who is speaking has a line of its own there: beside the buttons there
//! is no room to read it.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_desktop_ui::{Update, Window, fonts};
use crewcraft_ui_model::{CallSoundState, SoundLink};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

#[test]
fn who_speaks_has_a_line_of_its_own() {
    let mut h = Harness::builder()
        .with_size([390.0, 800.0])
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    h.state_mut().apply(Update::SignedIn { email: "ana@example.org".to_owned(), rooms: vec!["general".into()] });
    h.state_mut().apply(Update::InCall { room: "general".into(), call: Some(7), reason: None });
    let mut sound = CallSoundState::only(SoundLink::Connected);
    sound.speaking = vec!["bo@example.org".into()];
    h.state_mut().apply(Update::CallSound(sound));
    h.run_steps(4);
    let (mute, says) = (h.get_by_label("Mute microphone").rect(), h.get_by_label_contains("Speaking: bo@example.org").rect());
    assert!(says.top() >= mute.bottom() && says.left() < mute.right(), "beside the buttons: {mute} {says}");
}
