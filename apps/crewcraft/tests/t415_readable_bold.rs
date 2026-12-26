//! T415: bold text and the label of a pressed control can be read in every built-in theme, light and dark. egui takes
//! the colour of bold text from the pressed state, so a room's name, a message's author and an unread room were drawn
//! in the colour meant for text on the accent: white on white in the light theme.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_desktop_ui::appearance::{BubbleColors, style};
use crewcraft_theme::{Color, Variant, builtin_themes, contrast_ratio};
use eframe::egui::Color32;

/// WCAG 2.2 AA for text.
const READABLE: f64 = 4.5;

fn contrast(a: Color32, b: Color32) -> f64 {
    let color = |c: Color32| Color { r: c.r(), g: c.g(), b: c.b() };
    contrast_ratio(color(a), color(b))
}

#[test]
fn bold_text_and_pressed_controls_can_be_read() {
    for theme in builtin_themes() {
        let bubbles = BubbleColors::from_theme(&theme);
        for variant in [Variant::Light, Variant::Dark] {
            let visuals = style(&theme, variant).visuals;
            let grounds = [
                visuals.panel_fill,
                visuals.window_fill,
                visuals.extreme_bg_color,
                visuals.selection.bg_fill,
                visuals.widgets.hovered.bg_fill,
                bubbles.pick(true, visuals.dark_mode),
                bubbles.pick(false, visuals.dark_mode),
            ];
            for ground in grounds {
                let ratio = contrast(visuals.strong_text_color(), ground);
                assert!(ratio >= READABLE, "{} {variant:?}: bold text on {ground:?} has {ratio:.1}", theme.id);
            }
            let pressed = visuals.widgets.active;
            for fill in [pressed.bg_fill, pressed.weak_bg_fill] {
                let ratio = contrast(visuals.text_color(), fill);
                assert!(ratio >= READABLE, "{} {variant:?}: a pressed control's label has {ratio:.1}", theme.id);
                assert_ne!(fill, visuals.widgets.inactive.bg_fill, "{} {variant:?}: pressing a control changes nothing", theme.id);
            }
        }
    }
}
