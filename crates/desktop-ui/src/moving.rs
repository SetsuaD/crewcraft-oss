//! Moving pictures under messages (task T640): an attached GIF, animated WebP or animated PNG plays where its preview is.
//!
//! Owns: the pictures that can move, which of them play, and the Play and Pause button. One frame is decoded at a time,
//! just before it is shown, so a long picture costs no more memory than its file. Only what is on the screen moves. It
//! stops by itself after `RUN_SECONDS`, so a chat left open does not keep the computer busy, and it does not start by
//! itself where the device asks for less motion.
//! Called by: `Window::prepare_previews` before each frame, and the message rows in `lib.rs`, which draw the button.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Cursor;
use std::sync::Arc;

use egui::{Id, Ui};
use image::codecs::{gif::GifDecoder, png::PngDecoder, webp::WebPDecoder};
use image::{AnimationDecoder, Frame, Frames, ImageDecoder, ImageFormat, Limits};

use crate::{FileChip, Window, drawable, scaled_down, small, text_width};

/// How long a picture plays before it waits to be asked again.
const RUN_SECONDS: f64 = 30.0;
/// The largest picture that moves, in pixels: a frame of it is decoded between two frames of the window.
const MAX_PIXELS: u64 = 1_000_000;
/// The most bytes of files kept to play from. What comes after that stays still.
const MAX_KEPT: usize = 64 * 1024 * 1024;
/// How long a frame stays whose file gives no time, or one too short to see. Browsers do the same.
const USUAL_WAIT: f64 = 0.1;
const SHORTEST_WAIT: f64 = 0.02;

/// Which moving pictures play now, for the rows of the conversation. One that is not in it cannot move.
pub(crate) type Playing = BTreeMap<[u8; 16], bool>;

#[derive(Default)]
pub(crate) struct Moving(BTreeMap<[u8; 16], Clip>);

struct Clip {
    bytes: Arc<[u8]>,
    frames: Frames<'static>,
    /// The frame to show next, and how long it stays.
    coming: (egui::ColorImage, f64),
    /// How long the frame that is shown stays, and until when, once it was seen.
    wait: f64,
    until: Option<f64>,
    /// Which frame is shown, for tests.
    shown: usize,
    /// Play or Pause, when it was pressed.
    chosen: Option<bool>,
    /// For how long it has played.
    ran: f64,
}

/// The frames of a picture that can move, from its first.
fn frames(bytes: &Arc<[u8]>) -> Option<Frames<'static>> {
    fn within(decoder: &mut impl ImageDecoder) -> Option<()> {
        let (width, height) = decoder.dimensions();
        if u64::from(width) * u64::from(height) > MAX_PIXELS {
            return None;
        }
        let mut limits = Limits::default();
        limits.max_alloc = Some(64 * 1024 * 1024);
        decoder.set_limits(limits).ok()
    }
    let file = Cursor::new(bytes.clone());
    match image::guess_format(bytes).ok()? {
        ImageFormat::Gif => {
            let mut decoder = GifDecoder::new(file).ok()?;
            within(&mut decoder)?;
            Some(decoder.into_frames())
        }
        ImageFormat::WebP => {
            let mut decoder = WebPDecoder::new(file).ok().filter(WebPDecoder::has_animation)?;
            within(&mut decoder)?;
            Some(decoder.into_frames())
        }
        ImageFormat::Png => {
            let mut decoder = PngDecoder::new(file).ok()?;
            within(&mut decoder)?;
            if !decoder.is_apng().ok()? {
                return None;
            }
            Some(decoder.apng().ok()?.into_frames())
        }
        _ => None,
    }
}

/// A frame as it is drawn, and for how many seconds. In `full` size where the picture is looked at (T644).
fn ready(frame: Frame, full: bool) -> (egui::ColorImage, f64) {
    let (top, bottom) = frame.delay().numer_denom_ms();
    let wait = f64::from(top) / f64::from(bottom.max(1)) / 1000.0;
    let image = frame.into_buffer().into();
    (if full { drawable(image) } else { scaled_down(image) }, if wait < SHORTEST_WAIT { USUAL_WAIT } else { wait })
}

impl Clip {
    /// `None` for a picture with a single frame.
    fn new(bytes: &[u8]) -> Option<Self> {
        let bytes: Arc<[u8]> = bytes.into();
        let mut frames = frames(&bytes)?;
        let (_, wait) = ready(frames.next()?.ok()?, false);
        let coming = ready(frames.next()?.ok()?, false);
        Some(Self { bytes, frames, coming, wait, until: None, shown: 0, chosen: None, ran: 0.0 })
    }

    /// The picture to show now, and what comes after it: the first frame again after the last one, or after one that
    /// cannot be read. `None` when there is nothing more to show.
    fn advance(&mut self, full: bool) -> Option<egui::ColorImage> {
        let next = match self.frames.next() {
            Some(Ok(frame)) => Some(frame),
            _ => {
                self.frames = frames(&self.bytes)?;
                self.frames.next()?.ok()
            }
        };
        let (image, wait) = std::mem::replace(&mut self.coming, ready(next?, full));
        self.wait = wait;
        self.shown += 1;
        Some(image)
    }
}

/// Where the rows say which moving pictures they drew.
fn seen() -> Id {
    Id::unique("moving pictures seen")
}

impl Moving {
    /// Keep `bytes` to play from, when they are a picture that moves.
    pub(crate) fn add(&mut self, file: [u8; 16], bytes: &[u8]) {
        let kept: usize = self.0.values().map(|clip| clip.bytes.len()).sum();
        if kept + bytes.len() <= MAX_KEPT
            && let Some(clip) = Clip::new(bytes)
        {
            self.0.insert(file, clip);
        }
    }

    pub(crate) fn forget(&mut self, file: &[u8; 16]) {
        self.0.remove(file);
    }

    pub(crate) fn clear(&mut self) {
        self.0.clear();
    }

    /// With `less_motion` a picture plays only when it is asked to.
    pub(crate) fn playing(&self, less_motion: bool) -> Playing {
        self.0.iter().map(|(file, clip)| (*file, clip.chosen.unwrap_or(!less_motion))).collect()
    }

    /// Put the next frame into the texture of each picture that was on the screen, plays, and has shown the last frame long
    /// enough. A late one goes on with its next frame: nothing is skipped to catch up. `viewed` is looked at in full.
    pub(crate) fn go_on(
        &mut self,
        ctx: &egui::Context,
        less_motion: bool,
        viewed: Option<[u8; 16]>,
        mut texture: impl FnMut(&[u8; 16]) -> Option<egui::TextureHandle>,
    ) {
        let drawn = ctx.data_mut(|data| data.remove_temp::<BTreeSet<[u8; 16]>>(seen())).unwrap_or_default();
        let now = ctx.input(|input| input.time);
        let mut soonest = f64::INFINITY;
        self.0.retain(|file, clip| {
            if !drawn.contains(file) || !clip.chosen.unwrap_or(!less_motion) {
                clip.until = None;
                return true;
            }
            let mut until = *clip.until.get_or_insert(now + clip.wait);
            if now >= until {
                let (Some(mut texture), Some(image)) = (texture(file), clip.advance(viewed == Some(*file))) else { return false };
                texture.set(image, egui::TextureOptions::LINEAR);
                clip.ran += clip.wait;
                until = now + clip.wait;
                clip.until = Some(until);
                if clip.ran >= RUN_SECONDS {
                    clip.chosen = Some(false);
                }
            }
            soonest = soonest.min(until - now);
            true
        });
        if soonest.is_finite() {
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(soonest));
        }
    }
}

/// The picture of `file` is on the screen.
pub(crate) fn drawn(ui: &Ui, file: [u8; 16]) {
    ui.data_mut(|data| data.get_temp_mut_or_default::<BTreeSet<[u8; 16]>>(seen()).insert(file));
}

/// Play or Pause for `chip`, when it can move. Whether it was pressed.
pub(crate) fn button(ui: &mut Ui, playing: &Playing, chip: &FileChip) -> bool {
    let Some(plays) = playing.get(&chip.file) else { return false };
    let word = if *plays { "Pause" } else { "Play" };
    let button = ui.add(small(ui, word));
    ui.ctx().accesskit_node_builder(button.id, |node| node.set_label(format!("{word} {}", chip.name)));
    button.clicked()
}

/// The width the button takes beside `chip`.
pub(crate) fn width(ui: &Ui, playing: &Playing, chip: &FileChip) -> f32 {
    if playing.contains_key(&chip.file) { text_width(ui, "Pause") + 30.0 } else { 0.0 }
}

impl Window {
    /// Play a moving picture, or stop it where it is.
    pub(crate) fn play_or_pause(&mut self, file: [u8; 16]) {
        let less_motion = self.less_motion();
        if let Some(clip) = self.moving.0.get_mut(&file) {
            clip.chosen = Some(!clip.chosen.unwrap_or(!less_motion));
            clip.ran = 0.0;
        }
    }

    /// How many frames of the moving picture `file` followed the first one, and whether it plays.
    pub fn picture_moves(&self, file: &[u8; 16]) -> Option<(usize, bool)> {
        self.moving.0.get(file).map(|clip| (clip.shown, clip.chosen.unwrap_or(!self.less_motion())))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;
    use image::codecs::gif::GifEncoder;
    use image::{Delay, Rgba, RgbaImage};

    #[test]
    fn the_frames_come_in_turn_and_from_the_first_again() {
        let mut bytes = Vec::new();
        let mut encoder = GifEncoder::new(&mut bytes);
        for (at, wait) in [(0, 500), (1, 0), (2, 50)] {
            let mut color = [0, 0, 0, 255];
            color[at] = 255;
            let delay = Delay::from_numer_denom_ms(wait, 1);
            encoder.encode_frame(Frame::from_parts(RgbaImage::from_pixel(640, 480, Rgba(color)), 0, 0, delay)).unwrap();
        }
        drop(encoder);
        let mut clip = Clip::new(&bytes).unwrap();
        assert!((clip.wait - 0.5).abs() < 0.001);
        let mut seen = Vec::new();
        for _ in 0..4 {
            let image = clip.advance(false).unwrap();
            assert_eq!(image.resolution(), [320, 240], "as large as the picture that stands there");
            seen.push((image.pixels()[0].to_array().iter().position(|part| *part == 255).unwrap(), (clip.wait * 1000.0).round() as u32));
        }
        assert_eq!(seen, [(1, 100), (2, 50), (0, 500), (1, 100)], "a frame without a time gets the usual one");
    }

    const RED: [u8; 4] = [255, 0, 0, 255];
    const BLUE: [u8; 4] = [0, 0, 255, 255];

    fn still(color: [u8; 4], format: ImageFormat) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        RgbaImage::from_pixel(8, 8, Rgba(color)).write_to(&mut out, format).unwrap();
        out.into_inner()
    }

    /// An animated WebP of a red and a blue frame, each for 200 ms.
    fn webp() -> Vec<u8> {
        let chunk = |name: &[u8], data: &[u8]| [name, &(data.len() as u32).to_le_bytes(), data].concat();
        let mut file = [b"WEBP".to_vec(), chunk(b"VP8X", &[2, 0, 0, 0, 7, 0, 0, 7, 0, 0]), chunk(b"ANIM", &[0; 6])].concat();
        for color in [RED, BLUE] {
            // What stands before the frame: where, 8 by 8 pixels, how long. Then the picture, without its file header.
            let head = [0, 0, 0, 0, 0, 0, 7, 0, 0, 7, 0, 0, 200, 0, 0, 2];
            file.extend(chunk(b"ANMF", &[&head, &still(color, ImageFormat::WebP)[12..]].concat()));
        }
        chunk(b"RIFF", &file)
    }

    /// The same as an animated PNG.
    fn png() -> Vec<u8> {
        fn chunk(name: &[u8], data: &[u8]) -> Vec<u8> {
            let body = [name, data].concat();
            let mut check = u32::MAX;
            for byte in &body {
                check ^= u32::from(*byte);
                for _ in 0..8 {
                    check = if check & 1 == 1 { (check >> 1) ^ 0xedb8_8320 } else { check >> 1 };
                }
            }
            [&(data.len() as u32).to_be_bytes()[..], &body, &(!check).to_be_bytes()].concat()
        }
        let of = |number: u32| [&number.to_be_bytes()[..], &[0, 0, 0, 8, 0, 0, 0, 8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 200, 3, 232, 0, 0]].concat();
        let pixels = |color| {
            let file = still(color, ImageFormat::Png);
            let at = file.windows(4).position(|name| name == b"IDAT").unwrap();
            let length = u32::from_be_bytes(file[at - 4..at].try_into().unwrap()) as usize;
            file[at + 4..at + 4 + length].to_vec()
        };
        let mut file = still(RED, ImageFormat::Png)[..33].to_vec();
        file.extend(chunk(b"acTL", &[0, 0, 0, 2, 0, 0, 0, 0]));
        file.extend([chunk(b"fcTL", &of(0)), chunk(b"IDAT", &pixels(RED))].concat());
        file.extend([chunk(b"fcTL", &of(1)), chunk(b"fdAT", &[&2u32.to_be_bytes()[..], &pixels(BLUE)].concat())].concat());
        file.extend(chunk(b"IEND", &[]));
        file
    }

    #[test]
    fn webp_and_png_move_too() {
        for (name, bytes) in [("webp", webp()), ("png", png())] {
            let mut clip = Clip::new(&bytes).unwrap_or_else(|| panic!("{name}"));
            assert!((clip.wait - 0.2).abs() < 0.001, "{name}");
            let colors: Vec<_> = (0..3).map(|_| clip.advance(false).unwrap().pixels()[0].to_array()).collect();
            assert_eq!(colors, [BLUE, RED, BLUE], "{name}");
        }
        assert!(Clip::new(&still(RED, ImageFormat::Png)).is_none() && Clip::new(&still(RED, ImageFormat::WebP)).is_none());
    }
}
