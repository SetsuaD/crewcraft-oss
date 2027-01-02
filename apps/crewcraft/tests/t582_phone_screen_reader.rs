//! T582: what a phone's screen reader asks of the app. Its double tap on a text field brings the keyboard, as a touch does,
//! and on a button it is one press. That the system gets the controls at all runs only on a phone or the simulator.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft::ios::{PhoneApp, Screen};
use eframe::App as _;
use eframe::egui::accesskit::{Action, ActionRequest, NodeId, Role, TreeId};
use eframe::egui::{self, Event, Pos2, RawInput, Rect, vec2};

#[derive(Default)]
struct Form {
    text: String,
    pressed: usize,
}

impl eframe::App for Form {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        ui.text_edit_singleline(&mut self.text);
        self.pressed += usize::from(ui.button("Send").clicked());
    }
}

fn no_window() -> Option<Screen> {
    None
}

/// One frame with these events: the controls the system is given, and whether the keyboard is wanted.
fn frame(app: &mut PhoneApp<Form>, ctx: &egui::Context, events: Vec<Event>) -> (Vec<(NodeId, Role)>, bool) {
    let mut input = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(393.0, 852.0))), events, ..Default::default() };
    app.raw_input_hook(ctx, &mut input);
    let mut output = ctx.run_ui(input, |ui| app.ui(ui, &mut eframe::Frame::_new_kittest()));
    output.textures_delta.clear();
    let nodes = output.platform_output.accesskit_update.unwrap().nodes;
    (nodes.into_iter().map(|(id, node)| (id, node.role())).collect(), output.platform_output.ime.is_some())
}

#[test]
fn a_double_tap_on_a_field_brings_the_keyboard_and_on_a_button_presses_it_once() {
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let mut app = PhoneApp::with_reader(Form::default(), false, no_window);
    let (controls, typing) = frame(&mut app, &ctx, Vec::new());
    assert!(!typing);
    let activate = |role: Role| {
        let target_node = controls.iter().find(|(_, is)| *is == role).unwrap().0;
        vec![Event::AccessKitActionRequest(ActionRequest { action: Action::Click, target_tree: TreeId::ROOT, target_node, data: None })]
    };
    frame(&mut app, &ctx, activate(Role::TextInput));
    assert!(frame(&mut app, &ctx, vec![Event::Text("Hello".to_owned())]).1);
    assert_eq!(app.inner().text, "Hello");

    frame(&mut app, &ctx, activate(Role::Button));
    assert!(!frame(&mut app, &ctx, Vec::new()).1, "the keyboard goes with the focus");
    assert_eq!((app.inner().pressed, app.inner().text.as_str()), (1, "Hello"));
}
