//! T408: the Android window keeps clear of the system bars, a camera cutout and the soft keyboard. Android's answers
//! come over JNI on a phone only; what the app makes of them is tested here. The layout inside the insets is the
//! iPhone app's (T421), and the emulator run is described in docs/MOBILE.md.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_android::{Recheck, points};
use egui::vec2;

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
