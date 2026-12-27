//! T506 in the window: what a person says about the app is written, checked and sent, by keyboard too; a picture of the
//! window without the dialog goes along only when they ask for it; and what they wrote is kept until it has arrived.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::sync::Arc;

use crewcraft_client_core::feedback::{Feedback, Kind, Severity};
use crewcraft_desktop_ui::{Action, Update, Window, fonts};
use egui::{ColorImage, Key, Modifiers, ViewportCommand};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const TITLE: &str = "In a few words";
const HAPPENED: &str = "What happened, and what did you expect?";
const PICTURE: &str = "Send a picture of the window with it";

type Harnessed = Harness<'static, Window>;

fn window(size: [f32; 2]) -> Harnessed {
    let mut h = Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| ctx.set_fonts(fonts()))
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), Window::new());
    h.state_mut().apply(Update::SignedIn { email: "ana@example.org".into(), rooms: vec!["general".into()] });
    h.state_mut().apply(Update::FeedbackOffered(true));
    h.run();
    h
}

fn press(h: &mut Harnessed, label: &str) {
    h.get_by_label(label).click();
    h.run();
}

fn write(h: &mut Harnessed, label: &str, text: &str) {
    let field = h.get_by_label(label);
    field.focus();
    h.run();
    h.get_by_label(label).type_text(text);
    h.run();
}

fn sent(h: &mut Harnessed) -> Vec<(Feedback, Option<Arc<ColorImage>>)> {
    let actions = h.state_mut().take_actions();
    let of = |action| match action {
        Action::SendFeedback { feedback, picture } => Some((feedback, picture)),
        _ => None,
    };
    actions.into_iter().filter_map(of).collect()
}

fn answered(h: &mut Harnessed, answer: Result<&str, &str>) {
    h.state_mut().apply(Update::FeedbackAnswered(answer.map(str::to_owned).map_err(str::to_owned)));
    h.run();
}

/// The button of the app bar, which another control of the same name may cover.
fn has_focus(h: &Harnessed, label: &str) -> bool {
    h.get_by_label(label).accesskit_node().is_focused()
}

#[test]
fn a_problem_is_written_and_sent_by_keyboard() {
    let mut h = window([1100.0, 800.0]);
    h.get_by_label("Feedback").focus();
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert!(has_focus(&h, TITLE), "it starts in the first field");
    // Nothing is sent before both are written, and focus goes to what is missing.
    press(&mut h, "Send it");
    assert!(sent(&mut h).is_empty() && has_focus(&h, TITLE));
    write(&mut h, TITLE, " Search finds nothing ");
    press(&mut h, "Send it");
    assert!(sent(&mut h).is_empty() && has_focus(&h, HAPPENED));
    write(&mut h, HAPPENED, "I looked for a word.");
    press(&mut h, "I cannot do my work");
    press(&mut h, "Send it");
    let wanted = Feedback {
        kind: Kind::Problem(Severity::StopsMe),
        title: "Search finds nothing".into(),
        details: "I looked for a word.".into(),
        place: "Chat".into(),
        version: String::new(),
        platform: String::new(),
        picture: Vec::new(),
    };
    assert_eq!(sent(&mut h), [(wanted.clone(), None)]);
    assert!(h.get_by_label("Send it").accesskit_node().is_disabled(), "it is sent once");

    // It did not arrive: it says why, and everything is still there to send again.
    answered(&mut h, Err("Try again later."));
    assert!(h.query_by_label("Try again later.").is_some() && has_focus(&h, "Send it"));
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(sent(&mut h), [(wanted, None)]);
    answered(&mut h, Ok("R-17"));
    assert!(h.query_by_label("Your feedback was sent. Thank you. Its number is R-17.").is_some() && has_focus(&h, "Done"));
    h.key_press(Key::Enter);
    h.run();
    assert!(h.query_by_label("Send feedback").is_none() && has_focus(&h, "Feedback"), "focus goes back to the button");

    // The next one starts empty.
    press(&mut h, "Feedback");
    assert_eq!(h.get_by_label(TITLE).accesskit_node().value().unwrap_or_default(), "");
}

#[test]
fn what_was_written_is_kept_when_the_dialog_is_closed_and_an_answer_is_said_without_it() {
    let mut h = window([1100.0, 800.0]);
    press(&mut h, "Feedback");
    press(&mut h, "I have an idea");
    assert!(h.query_by_label("How much does it get in the way?").is_none(), "an idea is in nobody's way");
    write(&mut h, TITLE, "Darker");
    write(&mut h, "What would you like, and why?", "At night.");
    h.key_press(Key::Escape);
    h.run();
    assert!(h.query_by_label("Send feedback").is_none());
    // Opened again from the box of commands.
    h.key_press_modifiers(Modifiers::CTRL | Modifiers::COMMAND, Key::K);
    h.run();
    h.get_by_label("Room, person or command").type_text("feedback");
    h.run();
    h.key_press(Key::Enter);
    h.run();
    press(&mut h, "Send it");
    let sent = sent(&mut h);
    assert_eq!((sent.len(), sent[0].0.kind, sent[0].0.title.as_str(), sent[0].0.details.as_str()), (1, Kind::Idea, "Darker", "At night."));

    press(&mut h, "Cancel");
    answered(&mut h, Err("Try again later."));
    assert!(h.query_by_label("Your feedback was not sent. Try again later.").is_some());
    press(&mut h, "Feedback");
    press(&mut h, "Send it");
    press(&mut h, "Cancel");
    answered(&mut h, Ok(""));
    assert_eq!(h.state().announcement(), Some("Your feedback was sent. Thank you."));

    // Another person who signs in here finds nothing of it.
    press(&mut h, "Feedback");
    write(&mut h, TITLE, "Mine");
    h.state_mut().apply(Update::SignedOut);
    h.state_mut().apply(Update::SignedIn { email: "bo@example.org".into(), rooms: vec!["general".into()] });
    h.run();
    assert!(h.query_by_label("Feedback").is_none(), "not offered by this server");
    h.state_mut().apply(Update::FeedbackOffered(true));
    h.run();
    press(&mut h, "Feedback");
    assert_eq!(h.get_by_label(TITLE).accesskit_node().value().unwrap_or_default(), "");
}

/// The window drawn by hand, whose program can take pictures of it.
struct Drawn {
    ctx: egui::Context,
    window: Window,
    size: egui::Vec2,
    /// Whether the last frame darkened the window, as it does behind a dialog.
    dark: bool,
    /// The name of the control that has the focus.
    focused: Option<String>,
}

impl Drawn {
    fn new(size: [f32; 2]) -> Self {
        let ctx = egui::Context::default();
        ctx.set_fonts(fonts());
        let mut window = Window::new();
        window.apply(Update::SignedIn { email: "ana@example.org".into(), rooms: vec!["general".into()] });
        window.apply(Update::FeedbackOffered(true));
        ctx.enable_accesskit();
        Self { ctx, window, size: size.into(), dark: false, focused: None }
    }

    /// Press Tab until the control named `wanted` has the focus.
    #[track_caller]
    fn tab_to(&mut self, wanted: &str, picture: &Arc<ColorImage>) {
        for _ in 0..60 {
            let (asked, _) = self.frame(vec![pressed(Key::Tab, Modifiers::NONE)], picture);
            assert!(!asked);
            if self.focused.as_deref() == Some(wanted) {
                return;
            }
        }
        panic!("Tab does not reach {wanted}");
    }

    /// Send it by keyboard, and what goes with it.
    #[track_caller]
    fn send(&mut self, picture: &Arc<ColorImage>) -> Option<Arc<ColorImage>> {
        self.tab_to("Send it", picture);
        let _ = self.frame(vec![pressed(Key::Enter, Modifiers::NONE)], picture);
        let mut sent = self.window.take_actions().into_iter().filter_map(|action| match action {
            Action::SendFeedback { picture, .. } => Some(picture),
            _ => None,
        });
        sent.next().unwrap()
    }

    /// One frame: whether it asks for a picture, which it is given, and the words it draws.
    fn frame(&mut self, events: Vec<egui::Event>, picture: &Arc<ColorImage>) -> (bool, String) {
        let input =
            egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, self.size)), events, focused: true, ..Default::default() };
        let mut output = self.ctx.run_ui(input, |ui| self.window.ui(ui));
        output.textures_delta.clear();
        self.focused = output.platform_output.accesskit_update.and_then(|update| {
            let (_, node) = update.nodes.iter().find(|(id, _)| *id == update.focus)?;
            node.label().map(str::to_owned)
        });
        let mut words = String::new();
        self.dark = output.shapes.iter().any(|shape| {
            let egui::Shape::Rect(rect) = &shape.shape else { return false };
            rect.rect.size() == self.size && !matches!(rect.fill.a(), 0 | 255)
        });
        for shape in &output.shapes {
            if let egui::Shape::Text(text) = &shape.shape {
                words.push_str(text.galley.text());
                words.push('\n');
            }
        }
        let mut asked = false;
        for command in output.viewport_output.into_values().flat_map(|viewport| viewport.commands) {
            if let ViewportCommand::Screenshot(callback) = command {
                asked = true;
                callback.complete(Arc::clone(picture));
            }
        }
        (asked, words)
    }
}

fn pressed(key: Key, modifiers: Modifiers) -> egui::Event {
    egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }
}

#[test]
fn a_picture_of_the_window_without_the_dialog_is_sent_only_when_asked_for() {
    let mut h = window([1100.0, 800.0]);
    press(&mut h, "Feedback");
    assert!(h.query_by_label(PICTURE).is_none(), "there is no picture to send");

    let mut drawn = Drawn::new([1100.0, 800.0]);
    let picture = Arc::new(ColorImage::filled([110, 80], egui::Color32::LIGHT_BLUE));
    for _ in 0..3 {
        assert!(!drawn.frame(Vec::new(), &picture).0, "no picture is taken unasked");
    }
    // egui shows a dialog one frame late the first time it is open, so it is opened twice.
    for _ in 0..2 {
        let _ = drawn.frame(vec![pressed(Key::Escape, Modifiers::NONE)], &picture);
        let _ = drawn.frame(Vec::new(), &picture);
        let _ = drawn.frame(vec![pressed(Key::K, Modifiers::CTRL | Modifiers::COMMAND)], &picture);
        let _ = drawn.frame(Vec::new(), &picture);
        let _ = drawn.frame(vec![egui::Event::Text("feedback".into())], &picture);
        let mut events = vec![pressed(Key::Enter, Modifiers::NONE)];
        let mut frames = Vec::new();
        for _ in 0..8 {
            let (asked, words) = drawn.frame(std::mem::take(&mut events), &picture);
            frames.push((asked, words, drawn.dark));
        }
        let asked: Vec<usize> = (0..frames.len()).filter(|i| frames[*i].0).collect();
        assert_eq!(asked.len(), 1, "one picture is taken");
        // It is a picture of the frame after the one that asks.
        let (_, shown, dark) = &frames[asked[0] + 1];
        assert!(!dark && !shown.contains("Send feedback\n") && !shown.contains("Room, person or command"), "no dialog is in it: {shown}");
        let (_, last, dark) = frames.last().unwrap();
        assert!(dark, "the dialog darkens the window");
        assert!(last.contains(PICTURE) && !last.contains("sees everything in the picture"));
    }

    // It starts in the first field, and the second one is next.
    let _ = drawn.frame(vec![egui::Event::Text("One".into())], &picture);
    let _ = drawn.frame(vec![pressed(Key::Tab, Modifiers::NONE)], &picture);
    let _ = drawn.frame(vec![egui::Event::Text("Two".into())], &picture);
    assert_eq!(drawn.send(&picture), None, "it is not sent unasked");
    drawn.window.apply(Update::FeedbackAnswered(Err("Try again later.".into())));
    drawn.tab_to(PICTURE, &picture);
    let _ = drawn.frame(vec![pressed(Key::Space, Modifiers::NONE)], &picture);
    let (_, words) = drawn.frame(Vec::new(), &picture);
    assert!(words.contains("sees everything in the picture"), "{words}");
    assert_eq!(drawn.send(&picture), Some(picture));
}

#[test]
fn from_a_phones_account_page_no_picture_is_taken() {
    let mut drawn = Drawn::new([390.0, 700.0]);
    let picture = Arc::new(ColorImage::filled([39, 70], egui::Color32::LIGHT_BLUE));
    let mut opened = String::new();
    // Tab and Enter reach the Account page and its Feedback button.
    for wanted in ["Account", "Feedback"] {
        opened.clear();
        drawn.tab_to(wanted, &picture);
        let mut events = vec![pressed(Key::Enter, Modifiers::NONE)];
        for _ in 0..6 {
            let (asked, words) = drawn.frame(std::mem::take(&mut events), &picture);
            assert!(!asked, "it would show nothing but the Account page");
            opened = words;
        }
    }
    assert!(opened.contains("Send feedback\n") && !opened.contains(PICTURE), "{opened}");
}

#[test]
fn the_place_it_is_about_names_the_area_and_never_a_room() {
    let mut h = window([390.0, 700.0]);
    press(&mut h, "Account");
    press(&mut h, "Feedback");
    write(&mut h, TITLE, "One");
    write(&mut h, HAPPENED, "Two");
    press(&mut h, "Send it");
    assert_eq!(sent(&mut h)[0].0.place, "Account");
    // Every button is big enough for a finger.
    for label in ["Send it", "Cancel"] {
        assert!(h.get_by_label(label).rect().height() >= 44.0, "{label}");
    }
}
