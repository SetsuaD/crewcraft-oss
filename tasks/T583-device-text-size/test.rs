//! T583: the window is as large as the phone or computer is set to show text, until the person chooses a size in the app, and
//! again once they want the usual one.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_desktop_ui::appearance::{Appearance, Choice, Device, SIZES};
use crewcraft_desktop_ui::{Update, Window, fonts};
use egui::accesskit::Role;
use egui::{Context, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

/// The Display dialog, on a device set to `percent`.
fn dialog(percent: u16) -> Harness<'static, Window> {
    let mut window = Window::new();
    window.offer_colors(Appearance::default(), Choice::default());
    window.apply(Update::SignedIn { email: "ana@example.org".into(), rooms: vec!["plans".into()] });
    let mut h = Harness::builder()
        .with_size(vec2(1280.0, 760.0))
        .with_context_setup(|ctx: &Context| {
            ctx.set_fonts(fonts());
            Appearance::default().install(ctx);
        })
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), window);
    h.run_steps(3);
    press(&mut h, "Display");
    set(&mut h, percent);
    h
}

fn set(h: &mut Harness<'_, Window>, percent: u16) {
    let ctx = h.ctx.clone();
    h.state_mut().set_device(&ctx, Device { text_size: Some(percent), ..Device::default() });
    h.run_steps(3);
}

fn press(h: &mut Harness<'_, Window>, name: &str) {
    h.get_by_role_and_label(Role::Button, name).click();
    h.run_steps(3);
}

fn percent_drawn(h: &Harness<'_, Window>) -> f32 {
    (h.ctx.zoom_factor() * 100.0).round()
}

/// The size the app is to keep, if the person changed anything.
fn kept(h: &mut Harness<'_, Window>) -> Option<Option<u16>> {
    h.state_mut().take_colors().map(|choice| choice.size)
}

#[test]
fn the_devices_size_counts_until_the_person_chooses_one_and_again_after() {
    let mut h = dialog(130);
    assert_eq!((percent_drawn(&h), kept(&mut h)), (130.0, None));
    h.get_by_label("Size of text and buttons: 130 %, as this device is set.");
    // Another look keeps the size.
    h.get_by_label("Dark").click();
    h.run_steps(3);
    assert_eq!((percent_drawn(&h), kept(&mut h)), (130.0, Some(None)));

    press(&mut h, "Larger");
    let chosen = kept(&mut h).unwrap().unwrap();
    assert!(chosen > 130);
    h.get_by_label(&format!("Size of text and buttons: {chosen} %."));
    set(&mut h, 110);
    assert_eq!(percent_drawn(&h), f32::from(chosen), "the person's own choice stays");
    press(&mut h, "Usual size");
    assert_eq!((percent_drawn(&h), kept(&mut h)), (110.0, Some(None)));
}

#[test]
fn a_device_beyond_the_sizes_gets_the_nearest_and_nothing_is_kept_for_it() {
    for (set, nearest, beyond, back, end) in
        [(310, SIZES[SIZES.len() - 1], "Larger", "Smaller", "largest"), (50, SIZES[0], "Smaller", "Larger", "smallest")]
    {
        let mut h = dialog(set);
        assert_eq!(percent_drawn(&h), f32::from(nearest));
        h.get_by_label(&format!("Size of text and buttons: {nearest} %, the {end}, as this device is set."));
        press(&mut h, beyond);
        assert_eq!((percent_drawn(&h), kept(&mut h)), (f32::from(nearest), None));
        press(&mut h, back);
        assert!(kept(&mut h).unwrap().is_some_and(|size| size != nearest));
    }
}
