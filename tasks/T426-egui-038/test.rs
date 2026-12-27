//! T426: a tap on a phone reaches what is drawn under the finger. egui 0.37 drew an iPhone's window taller than it laid
//! it out, so a tap landed on something else; the drawing surface is eframe's and needs a phone or a simulator. What
//! each egui version must keep doing for a phone is checked here: the layout covers the screen once, inside the safe
//! area, and a tap on a text field gives it the focus and asks for the keyboard.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft::ios;
use eframe::egui::{self, Event, PointerButton, Pos2, RawInput, Rect, SafeAreaInsets, Shape, TextEdit, TouchDeviceId, TouchId, TouchPhase, vec2};

const TOP: f32 = 62.0;
const BOTTOM: f32 = 34.0;

fn screen() -> Rect {
    Rect::from_min_size(Pos2::ZERO, vec2(402.0, 874.0))
}

struct Drawn {
    /// Where the window's contents may go, and the text field in it.
    contents: Rect,
    field: Rect,
    /// The largest rectangle painted.
    painted: Rect,
    wants_keyboard: bool,
}

fn frame(ctx: &egui::Context, text: &mut String, events: Vec<Event>) -> Drawn {
    let insets = SafeAreaInsets(egui::epaint::MarginF32 { left: 0.0, right: 0.0, top: TOP, bottom: BOTTOM });
    let input = RawInput { screen_rect: Some(screen()), safe_area_insets: Some(insets), events, ..Default::default() };
    let (mut contents, mut field) = (Rect::NOTHING, Rect::NOTHING);
    let mut output = ctx.run_ui(input, |ui| {
        ios::inside_insets(ui, |ui| {
            contents = ui.max_rect();
            ui.add_space(200.0);
            field = ui.add(TextEdit::singleline(text)).rect;
        });
    });
    output.textures_delta.clear();
    let painted = output.shapes.iter().filter_map(|clipped| match &clipped.shape {
        Shape::Rect(shape) => Some(shape.rect.intersect(clipped.clip_rect)),
        _ => None,
    });
    let painted = painted.max_by(|a, b| a.area().total_cmp(&b.area())).unwrap();
    Drawn { contents, field, painted, wants_keyboard: output.platform_output.ime.is_some() }
}

/// What winit and egui-winit make of a finger going down or up at `pos`.
fn finger(pos: Pos2, down: bool) -> Vec<Event> {
    let phase = if down { TouchPhase::Start } else { TouchPhase::End };
    let mut events = vec![Event::Touch { device_id: TouchDeviceId(1), id: TouchId(1), phase, pos, force: None }];
    if down {
        events.push(Event::PointerMoved(pos));
    }
    events.push(Event::PointerButton { pos, button: PointerButton::Primary, pressed: down, modifiers: Default::default() });
    if !down {
        events.push(Event::PointerGone);
    }
    events
}

#[test]
fn the_contents_keep_clear_of_the_safe_area_once_and_the_background_fills_the_screen() {
    let drawn = frame(&egui::Context::default(), &mut String::new(), Vec::new());
    assert_eq!((drawn.contents.top(), drawn.contents.bottom()), (TOP, screen().bottom() - BOTTOM));
    assert_eq!(drawn.painted, screen(), "nothing shows through behind the status bar and the home indicator");
}

#[test]
fn a_tap_on_a_text_field_asks_for_the_keyboard() {
    let ctx = egui::Context::default();
    let mut text = String::new();
    let field = frame(&ctx, &mut text, Vec::new()).field;
    assert!(!frame(&ctx, &mut text, Vec::new()).wants_keyboard, "not before the tap");
    frame(&ctx, &mut text, finger(field.center(), true));
    frame(&ctx, &mut text, finger(field.center(), false));
    assert!(frame(&ctx, &mut text, Vec::new()).wants_keyboard);
    frame(&ctx, &mut text, vec![Event::Text("hello".to_string())]);
    assert_eq!(text, "hello", "and what is typed goes into the field");
}
