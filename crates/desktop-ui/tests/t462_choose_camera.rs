//! T462: the camera in the dialog that chooses the devices for calls, driven headless through egui's accessibility tree.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_ui_model::{CallSoundState, CallStage, DeviceChoice, SoundDevice, SoundDevices, SoundLink};
use egui::{Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

fn device(name: &str) -> SoundDevice {
    SoundDevice { id: format!("id of {name}"), name: name.into() }
}

fn in_call(size: [f32; 2], has_camera: bool) -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    h.state_mut().set_sound_choice(DeviceChoice::default());
    h.state_mut().set_call_stage(CallStage::default(), has_camera);
    h.state_mut().apply(Update::SignedIn { email: "ana@example.org".into(), rooms: vec!["general".into()] });
    h.state_mut().apply(Update::InCall { room: "general".into(), call: Some(7), reason: None });
    h.state_mut().apply(Update::CallSound(CallSoundState::only(SoundLink::Connected)));
    h.run_steps(4);
    h.state_mut().take_actions();
    h
}

fn tap(h: &mut Harness<'_, Window>, label: &str) {
    h.get_by_label(label).click();
    h.run_steps(4);
}

fn found() -> Update {
    let cameras = vec![device("Built-in"), device("Desk camera")];
    Update::SoundDevices(Ok(SoundDevices { cameras, ..SoundDevices::default() }))
}

#[test]
fn a_camera_is_chosen() {
    let mut h = in_call([1100.0, 700.0], true);
    tap(&mut h, "Devices");
    assert_eq!(h.state_mut().take_actions(), [Action::FindSoundDevices]);
    h.state_mut().apply(found());
    h.run_steps(4);
    assert!(h.query_by_label("No devices were found.").is_none());
    tap(&mut h, "Desk camera");
    let choice = DeviceChoice { camera: Some(device("Desk camera")), ..DeviceChoice::default() };
    assert_eq!(h.state_mut().take_actions(), [Action::UseSoundDevices(choice)]);
    h.key_press(Key::Escape);
    h.run_steps(4);

    // From the box for commands, by the keyboard: the choice is still there.
    h.key_press_modifiers(Modifiers::CTRL | Modifiers::COMMAND, Key::K);
    h.run_steps(4);
    h.event(egui::Event::Text("camera for calls".into()));
    h.run_steps(4);
    h.key_press(Key::Enter);
    h.run_steps(6);
    h.state_mut().apply(found());
    h.run_steps(4);
    let on = |label| h.get_by_label(label).accesskit_node().data().toggled() == Some(egui::accesskit::Toggled::True);
    assert!(on("Desk camera") && !on("The system's camera"));
}

#[test]
fn an_app_without_a_camera_offers_none() {
    let mut h = in_call([1100.0, 700.0], false);
    tap(&mut h, "Sound");
    h.state_mut().apply(found());
    h.run_steps(4);
    assert!(h.query_by_label("The system's speaker").is_some() && h.query_by_label("The system's camera").is_none());
}

#[test]
fn it_fits_in_small_windows() {
    for size in [[360.0, 480.0], [700.0, 420.0]] {
        let mut h = in_call(size, true);
        tap(&mut h, "Devices");
        h.state_mut().apply(found());
        h.run_steps(4);
        let window = h.ctx.content_rect();
        for label in ["Microphone, speaker and camera", "Look again", "Done"] {
            let place = h.get_by_label(label).rect();
            assert!(window.contains_rect(place), "{size:?}: {label} {place:?}");
        }
        // Reached by the keyboard, the last one comes into view.
        h.get_by_label("Desk camera").focus();
        h.run_steps(30);
        let place = h.get_by_label("Desk camera").rect();
        assert!(place.bottom() <= h.get_by_label("Done").rect().top(), "{size:?}: {place:?}");
    }
}
