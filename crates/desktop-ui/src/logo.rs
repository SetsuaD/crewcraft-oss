//! The organization's logo (task T655, REQUIREMENTS 2.19), beside its name in the title bar and above the sign-in page.
//!
//! Owns: making the logo that a server keeps from an image file (`logo_file`), and drawing one. Called by: `lib.rs`, the page where
//! an administrator sets it (`server_look`), and the app, which gives the window the server's. What a logo may be is
//! `crewcraft_proto::server_look`'s.
//!
//! It stands beside the organization's name, so it has no name of its own for a screen reader.

use crewcraft_client_core::server_look::{MAX_LOGO, MAX_LOGO_HEIGHT, MAX_LOGO_WIDTH, is_logo};
use egui::{ColorImage, Context, Rect, Sense, TextureHandle, TextureOptions, Ui, Vec2, vec2};
use image::codecs::png::PngEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, ExtendedColorType, ImageEncoder as _, Rgba, RgbaImage};

use crate::{Window, decode_image};

/// How high it is beside the name in the title bar, in points.
const IN_BAR: f32 = 20.0;
/// Above the sign-in page.
const AT_SIGN_IN: f32 = 48.0;
/// The widest it is drawn, as a part of what is there.
const MOST_OF: f32 = 0.5;

/// The image file `bytes` as a logo: upright, as large as a logo may be and never enlarged, see-through where it was. Nothing else
/// of the file is kept. `None` for what is not an image, or a very large one.
pub fn logo_file(bytes: &[u8]) -> Option<Vec<u8>> {
    let (mut image, turn) = decode_image(bytes)?;
    image.apply_orientation(turn);
    let pixels = premultiplied(image);
    // A picture that is a large file all the same, such as a photo, is made smaller.
    [1.0, 0.75, 0.5, 0.35, 0.25, 0.15].into_iter().find_map(|part| {
        let fits = (MAX_LOGO_WIDTH as f32 / pixels.width() as f32).min(MAX_LOGO_HEIGHT as f32 / pixels.height() as f32).min(1.0);
        let side = |pixels: u32| ((pixels as f32 * fits * part).round() as u32).max(1);
        let mut small = image::imageops::resize(&pixels, side(pixels.width()), side(pixels.height()), FilterType::Triangle);
        for Rgba([red, green, blue, alpha]) in small.pixels_mut() {
            for channel in [red, green, blue] {
                *channel = (u32::from(*channel) * 255 / u32::from(*alpha).max(1)).min(255) as u8;
            }
        }
        let mut file = Vec::new();
        PngEncoder::new(&mut file).write_image(&small, small.width(), small.height(), ExtendedColorType::Rgba8).ok()?;
        (file.len() <= MAX_LOGO).then_some(file)
    })
}

/// Its pixels with the colors multiplied by how much is seen of them, or what is under a see-through part would show at its edge
/// once it is scaled.
fn premultiplied(image: DynamicImage) -> RgbaImage {
    let mut pixels = image.into_rgba8();
    for Rgba([red, green, blue, alpha]) in pixels.pixels_mut() {
        for channel in [red, green, blue] {
            *channel = (u32::from(*channel) * u32::from(*alpha) / 255) as u8;
        }
    }
    pixels
}

/// A logo that can be drawn.
pub(crate) struct Logo {
    /// See [`premultiplied`].
    pixels: RgbaImage,
    /// Scaled to the heights it was drawn in, in pixels of the screen.
    drawn: Vec<(u32, TextureHandle)>,
}

impl Logo {
    /// The logo a server sent; `None` when it is none that this app can read.
    pub(crate) fn read(bytes: &[u8]) -> Option<Self> {
        // Its size is checked first, so that a small file cannot need much memory.
        let (image, _) = is_logo(bytes).then(|| decode_image(bytes)).flatten()?;
        Some(Self { pixels: premultiplied(image), drawn: Vec::new() })
    }

    /// How large it is drawn `height` points high, where there are `wide` points for it.
    pub(crate) fn size(&self, height: f32, wide: f32) -> Vec2 {
        let across = height * self.pixels.width() as f32 / self.pixels.height() as f32;
        let part = (wide / across).min(1.0);
        vec2(across, height) * part
    }

    fn texture(&mut self, ctx: &Context, size: Vec2) -> &TextureHandle {
        let pixels = |points: f32| ((points * ctx.pixels_per_point()).round() as u32).max(1);
        let high = pixels(size.y);
        let at = self.drawn.iter().position(|(there, _)| *there == high).unwrap_or_else(|| {
            let small = image::imageops::resize(&self.pixels, pixels(size.x), high, FilterType::Triangle);
            let image = ColorImage::from_rgba_premultiplied([small.width() as usize, small.height() as usize], &small);
            // The size of the window's text goes through a few steps; older ones are not drawn again soon.
            self.drawn.truncate(7);
            self.drawn.insert(0, (high, ctx.load_texture("logo", image, TextureOptions::LINEAR)));
            0
        });
        &self.drawn[at].1
    }

    pub(crate) fn draw(&mut self, ui: &mut Ui, height: f32, wide: f32) -> Rect {
        let size = self.size(height, wide);
        let (place, _) = ui.allocate_exact_size(size, Sense::empty());
        if ui.is_rect_visible(place) {
            egui::Image::new(self.texture(ui.ctx(), size)).paint_at(ui, place);
        }
        place
    }
}

impl Window {
    /// Show the logo `file` beside the organization's name; none, or one that cannot be read, shows the name alone.
    pub fn set_logo(&mut self, file: Option<&[u8]>) {
        self.logo = file.and_then(Logo::read);
    }

    /// Whether a logo stands beside the name.
    pub fn has_logo(&self) -> bool {
        self.logo.is_some()
    }

    /// How wide the logo is in a title bar that is `bar` points wide.
    pub(crate) fn logo_width(&self, bar: f32) -> f32 {
        self.logo.as_ref().map_or(0.0, |logo| logo.size(IN_BAR, bar * MOST_OF / 2.0).x)
    }

    pub(crate) fn logo_in_bar(&mut self, ui: &mut Ui) {
        if let Some(logo) = &mut self.logo {
            let wide = ui.available_width() * MOST_OF / 2.0;
            logo.draw(ui, IN_BAR, wide);
        }
    }

    pub(crate) fn logo_at_sign_in(&mut self, ui: &mut Ui) {
        if let Some(logo) = &mut self.logo {
            let wide = ui.available_width() * MOST_OF;
            logo.draw(ui, AT_SIGN_IN, wide);
            ui.add_space(4.0);
        }
    }
}
