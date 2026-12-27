//! How many messages wait, where a person sees it without opening the window (task T490, REQUIREMENTS 2.7).
//!
//! Owns: the app icon with the count painted on it, and putting the count on the window's title and icon, the Windows
//! taskbar and the macOS Dock. Called by: `app::DesktopApp` each frame, with `Window::unread`; `tray` paints its own
//! icon with `icon`. Not here: the count itself (`Window::unread` leaves out muted and hidden rooms), and the
//! count on a Linux dock, which goes over the tray's D-Bus connection (`tray::sni`).

use eframe::egui::{Context, ViewportCommand};

/// The window icon's width and height. The system makes it smaller where it shows it.
const WINDOW_ICON: u32 = 64;
/// Red that white reads on (5.6:1). The icon is outside the window, so no theme reaches it.
const RED: [u8; 3] = [0xC4, 0x31, 0x4B];

/// What the icon says about `count` messages, or nothing.
pub fn mark(count: u32) -> Option<String> {
    match count {
        0 => None,
        1..=9 => Some(count.to_string()),
        _ => Some("9+".to_owned()),
    }
}

/// The window's title with `count` messages waiting.
pub fn title(count: u32) -> String {
    if count == 0 { "CrewCraft".to_owned() } else { format!("({count}) CrewCraft") }
}

/// Three by five pixels each, one row after the other from the top, the left pixel first.
fn glyph(c: char) -> [u8; 5] {
    match c {
        '1' => [0b010, 0b110, 0b010, 0b010, 0b111],
        '2' => [0b111, 0b001, 0b111, 0b100, 0b111],
        '3' => [0b111, 0b001, 0b111, 0b001, 0b111],
        '4' => [0b101, 0b101, 0b111, 0b001, 0b001],
        '5' => [0b111, 0b100, 0b111, 0b001, 0b111],
        '6' => [0b111, 0b100, 0b111, 0b101, 0b111],
        '7' => [0b111, 0b001, 0b010, 0b010, 0b010],
        '8' => [0b111, 0b101, 0b111, 0b101, 0b111],
        '9' => [0b111, 0b101, 0b111, 0b001, 0b111],
        '+' => [0b000, 0b010, 0b111, 0b010, 0b000],
        _ => [0; 5],
    }
}

/// The app icon as `size`×`size` RGBA with `count` in a red disc at its lower right. `size` is 32 or a multiple of it.
/// `None` when the icon cannot be decoded.
pub fn icon(size: u32, count: u32) -> Option<Vec<u8>> {
    let mut rgba = crate::tray::icon_rgba(size)?;
    let Some(mark) = mark(count) else { return Some(rgba) };
    let side = usize::try_from(size).ok()?;
    // Everything is laid out on 32 by 32 and drawn `unit` times as large.
    let unit = side / 32;
    let (radius, middle) = (11 * unit, side - 11 * unit);
    for y in middle - radius..side {
        for x in middle - radius..side {
            // How much of the pixel the disc covers, on four by four points in it.
            let covered = (0..16).filter(|point| inside(x * 8 + point % 4 * 2 + 1, y * 8 + point / 4 * 2 + 1, middle * 8, radius * 8)).count();
            blend(&mut rgba, (y * side + x) * 4, RED, covered);
        }
    }
    let scale = if mark.len() == 1 { 3 * unit } else { 2 * unit };
    let width = (mark.len() * 4 - 1) * scale;
    let (left, top) = (middle - width / 2, middle - 5 * scale / 2);
    for (at, c) in mark.chars().enumerate() {
        for (row, bits) in glyph(c).into_iter().enumerate() {
            for column in (0..3).filter(|column| bits & (0b100 >> column) != 0) {
                for (dy, dx) in (0..scale * scale).map(|point| (point / scale, point % scale)) {
                    let (x, y) = (left + (at * 4 + column) * scale + dx, top + row * scale + dy);
                    blend(&mut rgba, (y * side + x) * 4, [255; 3], 16);
                }
            }
        }
    }
    Some(rgba)
}

fn inside(x: usize, y: usize, middle: usize, radius: usize) -> bool {
    x.abs_diff(middle).pow(2) + y.abs_diff(middle).pow(2) <= radius.pow(2)
}

/// Lay `color` over the pixel at `at`, covering `sixteenths` of it.
fn blend(rgba: &mut [u8], at: usize, color: [u8; 3], sixteenths: usize) {
    let Some(pixel) = rgba.get_mut(at..at + 4) else { return };
    let share = |new: u8, old: u8| u8::try_from((usize::from(new) * sixteenths + usize::from(old) * (16 - sixteenths)) / 16).unwrap_or(u8::MAX);
    for (old, new) in pixel.iter_mut().zip(color.into_iter().chain([u8::MAX])) {
        *old = share(new, *old);
    }
}

/// The count as the system shows it now.
#[derive(Default)]
pub struct Badge {
    shown: u32,
}

impl Badge {
    /// Show `count` on the window's title and icon; whether it changed.
    pub fn show(&mut self, context: &Context, count: u32) -> bool {
        if count == self.shown {
            return false;
        }
        context.send_viewport_cmd(ViewportCommand::Title(title(count)));
        if mark(count) != mark(self.shown)
            && let Some(rgba) = icon(WINDOW_ICON, count)
        {
            let icon = eframe::egui::IconData { rgba, width: WINDOW_ICON, height: WINDOW_ICON };
            context.send_viewport_cmd(ViewportCommand::Icon(Some(std::sync::Arc::new(icon))));
        }
        self.shown = count;
        true
    }
}

/// Windows keeps a second, larger icon for the taskbar.
#[cfg(windows)]
pub fn on_taskbar(frame: &eframe::Frame, count: u32) {
    use winit::platform::windows::WindowExtWindows;

    let picture = icon(WINDOW_ICON, count).and_then(|rgba| winit::window::Icon::from_rgba(rgba, WINDOW_ICON, WINDOW_ICON).ok());
    if let (Some(window), Some(picture)) = (frame.winit_window(), picture) {
        window.set_taskbar_icon(Some(picture));
    }
}

/// The Dock draws the count itself.
#[cfg(target_os = "macos")]
pub fn on_taskbar(_: &eframe::Frame, count: u32) {
    let Some(main) = objc2::MainThreadMarker::new() else { return };
    let label = (count > 0).then(|| objc2_foundation::NSString::from_str(&count.to_string()));
    objc2_app_kit::NSApplication::sharedApplication(main).dockTile().setBadgeLabel(label.as_deref());
}

/// Elsewhere the taskbar shows the window's own icon, or takes the count from the tray's connection.
#[cfg(not(any(windows, target_os = "macos")))]
pub fn on_taskbar(_: &eframe::Frame, _: u32) {}

#[cfg(test)]
mod tests {
    use super::*;

    /// The pixels of `size`×`size` that `count` changes, and how many of those are white.
    fn painted(size: u32, count: u32) -> (Vec<(usize, usize)>, usize) {
        let (plain, marked) = (icon(size, 0).unwrap(), icon(size, count).unwrap());
        assert_eq!(plain.len(), marked.len());
        let differ: Vec<usize> = (0..plain.len() / 4).filter(|at| plain[at * 4..at * 4 + 4] != marked[at * 4..at * 4 + 4]).collect();
        let white = differ.iter().filter(|at| marked[*at * 4..*at * 4 + 4] == [255; 4]).count();
        (differ.into_iter().map(|at| (at % size as usize, at / size as usize)).collect(), white)
    }

    #[test]
    fn each_count_looks_different_and_leaves_the_rest_of_the_icon() {
        for size in [32, 64] {
            let mut seen = vec![icon(size, 0).unwrap()];
            for count in 1..=10 {
                let (changed, white) = painted(size, count);
                let corner = size as usize / 4;
                assert!(changed.iter().all(|(x, y)| *x >= corner && *y >= corner), "{count}");
                assert!(white * 12 > changed.len(), "{count}: {white} white of {}", changed.len());
                let picture = icon(size, count).unwrap();
                assert!(!seen.contains(&picture), "{count}");
                seen.push(picture);
            }
            assert_eq!(icon(size, 11), icon(size, 5000));
        }
    }

    /// What `count` asks of the window: its title, and whether its icon changes.
    fn asked(badge: &mut Badge, count: u32) -> (Option<String>, bool) {
        let context = Context::default();
        let mut output = context.run_ui(eframe::egui::RawInput::default(), |ui| {
            badge.show(ui.ctx(), count);
        });
        output.textures_delta.clear();
        let commands = &output.viewport_output[&eframe::egui::ViewportId::ROOT].commands;
        let title = commands.iter().find_map(|command| if let ViewportCommand::Title(title) = command { Some(title.clone()) } else { None });
        (title, commands.iter().any(|command| matches!(command, ViewportCommand::Icon(Some(_)))))
    }

    #[test]
    fn the_window_is_told_only_what_changed() {
        let mut badge = Badge::default();
        assert_eq!(asked(&mut badge, 0), (None, false));
        assert_eq!(asked(&mut badge, 3), (Some("(3) CrewCraft".to_owned()), true));
        assert_eq!(asked(&mut badge, 3), (None, false));
        assert_eq!(asked(&mut badge, 12), (Some("(12) CrewCraft".to_owned()), true));
        assert_eq!(asked(&mut badge, 13), (Some("(13) CrewCraft".to_owned()), false), "both say 9+");
        assert_eq!(asked(&mut badge, 0), (Some("CrewCraft".to_owned()), true));
    }
}
