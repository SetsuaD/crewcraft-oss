//! T452: the dialog that chooses the microphone and speaker, driven headless through egui's accessibility tree.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use crewcraft_ui_model::{CallSoundState, DeviceChoice, DeviceTrouble, SoundDevice, SoundDevices, SoundLink};
use egui::{Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const LONG: &str = "Conference speakerphone with a name that its maker made as long as the box it comes in (USB, second port)";

fn device(name: &str) -> SoundDevice {
    SoundDevice { id: format!("id of {name}"), name: name.into() }
}

fn in_call(size: [f32; 2], offered: bool) -> Harness<'static, Window> {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    if offered {
        h.state_mut().set_sound_choice(DeviceChoice { microphone: Some(device("Headset")), ..DeviceChoice::default() });
    }
    h.state_mut().apply(Update::SignedIn { email: "ana@example.org".into(), rooms: vec!["general".into()] });
    h.state_mut().apply(Update::InCall { room: "general".into(), call: Some(7), reason: None });
    h.state_mut().apply(Update::CallSound(CallSoundState::only(SoundLink::Connected)));
    h.run_steps(4);
    h.state_mut().take_actions();
    h
}

fn chosen(h: &Harness<'_, Window>, label: &str) -> bool {
    h.get_by_label(label).accesskit_node().data().toggled() == Some(egui::accesskit::Toggled::True)
}

fn tap(h: &mut Harness<'_, Window>, label: &str) {
    h.get_by_label(label).click();
    h.run_steps(4);
}

#[test]
fn another_device_is_chosen() {
    let mut h = in_call([1100.0, 700.0], true);
    tap(&mut h, "Sound");
    assert_eq!(h.state_mut().take_actions(), [Action::FindSoundDevices]);
    assert!(h.query_by_label("Looking for devices...").is_some());
    // The chosen one is not in the list: it is still what is chosen.
    let devices =
        SoundDevices { microphones: vec![device("Built-in"), device(LONG)], speakers: vec![device("Headphones")], ..SoundDevices::default() };
    h.state_mut().apply(Update::SoundDevices(Ok(devices)));
    h.run_steps(4);
    assert!(h.query_by_label("Looking for devices...").is_none());
    assert!(chosen(&h, "Headset (not there now)") && chosen(&h, "The system's speaker") && !chosen(&h, "The system's microphone"));

    tap(&mut h, "Headphones");
    let both = DeviceChoice { microphone: Some(device("Headset")), speaker: Some(device("Headphones")), ..DeviceChoice::default() };
    assert_eq!(h.state_mut().take_actions(), [Action::UseSoundDevices(both)]);
    tap(&mut h, "The system's microphone");
    let speaker = DeviceChoice { speaker: Some(device("Headphones")), ..DeviceChoice::default() };
    assert_eq!(h.state_mut().take_actions(), [Action::UseSoundDevices(speaker)]);
    assert!(chosen(&h, "Headphones") && chosen(&h, "The system's microphone"));

    // Esc closes the dialog alone, and the button that opened it has the focus again.
    h.key_press(Key::Escape);
    h.run_steps(4);
    assert!(h.query_by_label("Look again").is_none() && h.get_by_label("Sound").accesskit_node().is_focused());

    // From the box for commands, by the keyboard.
    h.key_press_modifiers(Modifiers::CTRL | Modifiers::COMMAND, Key::K);
    h.run_steps(4);
    h.event(egui::Event::Text("speaker for calls".into()));
    h.run_steps(4);
    h.key_press(Key::Enter);
    h.run_steps(6);
    assert!(h.get_by_label("The system's microphone").accesskit_node().is_focused());
    h.state_mut().apply(Update::SoundDevices(Err(DeviceTrouble::NoSoundSystem)));
    h.run_steps(4);
    assert!(h.query_by_label("The sound of this computer cannot be reached.").is_some());
    h.state_mut().take_actions();
    tap(&mut h, "Look again");
    assert_eq!(h.state_mut().take_actions(), [Action::FindSoundDevices]);
}

#[test]
fn it_is_offered_only_where_there_is_a_choice() {
    let h = in_call([1100.0, 700.0], false);
    assert!(h.query_by_label("Mute microphone").is_some() && h.query_by_label("Sound").is_none());
}

#[test]
fn it_fits_in_small_windows() {
    for size in [[360.0, 480.0], [700.0, 420.0]] {
        let mut h = in_call(size, true);
        tap(&mut h, "Sound");
        let many: Vec<_> = (1..12).map(|at| device(&format!("Microphone {at}"))).chain([device(LONG)]).collect();
        h.state_mut().apply(Update::SoundDevices(Ok(SoundDevices { microphones: many, ..SoundDevices::default() })));
        h.run_steps(4);
        let window = h.ctx.content_rect();
        for label in ["Microphone and speaker", "The system's microphone", "Look again", "Done"] {
            let place = h.get_by_label(label).rect();
            assert!(window.contains_rect(place), "{size:?}: {label} {place:?}");
        }
        assert!(h.get_by_label(LONG).rect().right() <= window.right());
        let instead = CallSoundState { speaker: Some(DeviceTrouble::Instead("Headset".into())), ..CallSoundState::only(SoundLink::Connected) };
        h.state_mut().apply(Update::CallSound(instead));
        h.run_steps(4);
        assert!(h.query_by_label_contains("so the system's speaker is used instead.").is_some());
    }
}
