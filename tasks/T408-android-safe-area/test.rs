//! T408: the Android window keeps clear of the system bars, a camera cutout and the soft keyboard. Android's answers
//! come over JNI on a phone only; what the app makes of them is tested here. The layout inside the insets is the
//! iPhone app's (T421), and the emulator run is described in docs/MOBILE.md.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_android::{Keyboard, KeyboardReach, Recheck, points};
use crewcraft_desktop_ui::{Update, Window, fonts};
use egui::vec2;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

#[test]
fn covered_pixels_become_points_at_any_density() {
    // The same 24-point bar on three screens; twice as many pixels is twice as many points.
    assert_eq!([points(24, Some(160)), points(63, Some(420)), points(96, Some(640))], [24.0; 3]);
    assert_eq!(points(126, Some(420)), 2.0 * points(63, Some(420)));
    // What makes no sense never becomes a negative or endless inset.
    assert_eq!(points(-5, Some(420)), 0.0);
    assert_eq!(points(24, None), points(24, Some(160)));
    assert!(points(i32::MAX, Some(0)).is_finite());
}

#[test]
fn a_keyboard_that_claims_the_whole_window_leaves_room_for_the_app() {
    let mut reach = KeyboardReach::new();
    // Held upright and then sideways: a navigation bar, then the keyboard sliding in, are taken as they are.
    for (bottom, height) in [(63, 2400), (900, 2400), (0, 1080), (584, 1080)] {
        assert_eq!(reach.believable(bottom, height), bottom);
    }
    // Then it claims everything below the status bar, for as long as it is up, goes, and comes back.
    assert_eq!([1017, 1017, 0, 1017].map(|bottom| reach.believable(bottom, 1080)), [584, 584, 0, 584]);
    // One that claims the whole window at once, or in a window of another height, still leaves some of it.
    for (mut reach, height) in [(KeyboardReach::new(), 1080), (reach, 2400)] {
        let covered = reach.believable(height, height);
        assert!(covered > height / 2 && covered < height, "{covered} of {height}");
    }
    // Before Android gives the app a window there is no height to compare with.
    assert_eq!(KeyboardReach::new().believable(100, 0), 100);
}

#[test]
fn the_app_asks_again_until_android_answers_and_after_the_window_changes() {
    let (portrait, landscape) = (vec2(412.0, 915.0), vec2(915.0, 412.0));
    let mut recheck = Recheck::default();
    // However long Android takes to answer first.
    assert!((0..10 * usize::from(Recheck::FRAMES)).all(|_| recheck.after_frame(portrait, false)));
    let frames = |recheck: &mut Recheck, size| (0..1000).take_while(|_| recheck.after_frame(size, true)).count();
    assert_eq!(frames(&mut recheck, portrait), 0, "answered, and nothing changed: the app rests");
    let turned = frames(&mut recheck, landscape);
    assert!(turned > 1 && turned < 1000, "a rotation is looked at for a moment, not for ever ({turned})");
}

#[test]
fn the_field_in_use_stays_in_view_above_the_keyboard_of_a_phone_held_sideways() {
    let (free, above_the_keyboard) = (vec2(780.0, 380.0), vec2(780.0, 150.0));
    for field in ["Invitation link", "New password"] {
        // The window, the keyboard, and what the app asked of it.
        let mut h = Harness::builder().with_size(free).with_context_setup(|ctx| ctx.set_fonts(fonts())).build_ui_state(
            |ui, (window, keyboard, asked): &mut (Window, Keyboard, Vec<bool>)| {
                window.ui(ui);
                asked.extend(keyboard.after_drawing(ui.ctx()));
            },
            (Window::new(), Keyboard::default(), Vec::new()),
        );
        h.state_mut().0.apply(Update::NeedsEnrollment);
        h.run();
        h.get_by_label(field).click();
        h.run();
        // The keyboard rises and falls with the field still in use. Asking to hide it would start that over, for ever.
        for size in [above_the_keyboard, free, above_the_keyboard] {
            h.set_size(size);
            h.run_steps(5);
        }
        assert_eq!(h.state().2, [true], "{field}: the keyboard is asked for once, and not sent away");
        let (rect, screen) = (h.get_by_label(field).rect(), egui::Rect::from_min_size(egui::Pos2::ZERO, above_the_keyboard));
        assert!(screen.contains_rect(rect), "{field} is at {rect:?}, outside {screen:?}");
    }
}
