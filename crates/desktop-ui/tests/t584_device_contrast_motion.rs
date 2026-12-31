//! T584: on a device set to high contrast the window has the high contrast theme until the person chooses one, and on a device
//! set to less motion nothing fades or glides.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_desktop_ui::appearance::{Appearance, Choice, Device};
use crewcraft_desktop_ui::{Update, Window, fonts};
use egui::accesskit::Role;
use egui::{Color32, Context, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

const CONTRAST: Device = Device { text_size: None, high_contrast: true, less_motion: false };
const SAID: &str = "High contrast, as this device is set.";

/// The Display dialog of a person who made `choice` before.
fn dialog(choice: Choice) -> Harness<'static, Window> {
    let mut window = Window::new();
    window.offer_colors(Appearance::default(), choice.clone());
    window.apply(Update::SignedIn { email: "ana@example.org".into(), rooms: vec!["plans".into()] });
    let mut h = Harness::builder()
        .with_size(vec2(1280.0, 760.0))
        .with_context_setup(move |ctx: &Context| {
            ctx.set_fonts(fonts());
            Appearance::default().chosen(&choice).install(ctx);
        })
        .build_ui_state(|ui, window: &mut Window| window.ui(ui), window);
    h.run_steps(3);
    h.get_by_role_and_label(Role::Button, "Display").click();
    h.run_steps(3);
    h
}

fn set(h: &mut Harness<'_, Window>, device: Device) {
    let ctx = h.ctx.clone();
    h.state_mut().set_device(&ctx, device);
    h.run_steps(3);
}

fn pick(h: &mut Harness<'_, Window>, theme: &str) {
    h.get_by_role_and_label(Role::RadioButton, theme).click();
    h.run_steps(3);
}

const AUTO: &str = "Auto: high contrast when this device is set to it";

/// The choice the dialog shows as made, and the color of the lines around its buttons.
fn theme(h: &Harness<'_, Window>) -> (&'static str, Color32) {
    let on = |name: &str| h.get_by_role_and_label(Role::RadioButton, name).accesskit_node().toggled() == Some(egui::accesskit::Toggled::True);
    let names = [AUTO, "CrewCraft", "High contrast"].into_iter().filter(|name| on(name)).collect::<Vec<_>>();
    let [name] = names[..] else { panic!("one is chosen: {names:?}") };
    (name, h.ctx.global_style().visuals.widgets.inactive.bg_stroke.color)
}

#[test]
fn the_devices_high_contrast_counts_until_the_person_chooses_a_theme() {
    let mut h = dialog(Choice::default());
    let usual = theme(&h);
    assert_eq!(usual.0, AUTO);
    set(&mut h, CONTRAST);
    let contrast = theme(&h);
    assert!(contrast.0 == AUTO && contrast.1 != usual.1);
    assert!(h.query_by_label(SAID).is_some() && h.state_mut().take_colors().is_none(), "it is said, and nothing is kept");
    set(&mut h, Device::default());
    assert_eq!((theme(&h), h.query_by_label(SAID).is_some()), (usual, false));

    set(&mut h, CONTRAST);
    pick(&mut h, "CrewCraft");
    set(&mut h, CONTRAST);
    assert_eq!((theme(&h), h.query_by_label(SAID).is_some()), (("CrewCraft", usual.1), false), "the person's own choice stays");
    h.state_mut().take_colors();
    pick(&mut h, AUTO);
    assert_eq!((theme(&h), h.query_by_label(SAID).is_some()), (contrast, true), "and can be taken back");
    assert_eq!(h.state_mut().take_colors(), Some(Choice::default()));
}

#[test]
fn a_chosen_theme_that_is_gone_leaves_it_to_the_device() {
    let mut h = dialog(Choice { theme: Some("not-there".into()), ..Choice::default() });
    set(&mut h, CONTRAST);
    assert!(theme(&h).0 == AUTO && h.query_by_label(SAID).is_some());
}

#[test]
fn with_less_motion_nothing_fades_or_glides_also_after_a_choice() {
    let motion = |h: &Harness<'_, Window>| {
        let style = h.ctx.global_style();
        (style.animation_time, style.scroll_animation.duration.max)
    };
    let mut h = dialog(Choice::default());
    // The test harness stops all motion itself, until the look is set again.
    set(&mut h, Device::default());
    let usual = motion(&h);
    assert!(usual.0 > 0.0 && usual.1 > 0.0);
    set(&mut h, Device { less_motion: true, ..Device::default() });
    assert_eq!(motion(&h), (0.0, 0.0));
    pick(&mut h, "High contrast");
    for mode in ["Light", "Dark"] {
        pick(&mut h, mode);
        assert_eq!(motion(&h), (0.0, 0.0), "{mode}");
    }
    set(&mut h, Device::default());
    assert_eq!(motion(&h), usual);
}
