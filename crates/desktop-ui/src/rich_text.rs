//! Draws a message's words with their formatting, and its links (tasks T473, T474), and its titles (T537). What they are
//! comes from `text::formatted`; which words name the reader, from `mentions::named`. Called by the feed's bubbles in
//! `lib.rs`; opens nothing itself.

use std::ops::Range;
use std::sync::Arc;

use crewcraft_theme::{Color, contrast_ratio};
use egui::cache::{ComputerMut, FrameCache};
use egui::epaint::text::VariationCoords;
use egui::text::LayoutJob;
use egui::text_selection::LabelSelectionState;
use egui::{
    Align2, Color32, CursorIcon, Galley, Label, Margin, Popup, PopupKind, Pos2, Rect, Response, Role, Sense, Stroke, StrokeKind, TextFormat,
    TextStyle, Ui, Vec2, WidgetInfo,
};

use crate::emoji;
use crate::text::{Block, Formatted, Kind, formatted};

/// The least contrast of text against what is behind it (WCAG 2.2 AA).
const READABLE: f64 = 4.5;
/// How bold bold is, on the font's own scale (400 is the normal weight).
const BOLD: f32 = 700.0;
/// How far in an item of a list is for each step, and the space between its mark and its words.
const ITEM_INDENT: f32 = 24.0;
const MARK_GAP: f32 = 6.0;
const QUOTE_INDENT: f32 = 12.0;
const CODE_MARGIN: f32 = 6.0;
const BANNER_MARGIN: f32 = 8.0;

/// What a person did to a message's words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Did {
    Clicked,
    Opened(String),
}

/// Whether `words` are one piece of text without any format, and without emoji, which have a font of their own.
pub(crate) fn is_plain(words: &Formatted, named: &[Range<usize>]) -> bool {
    let one = matches!(words.blocks[..], [Block { kind: Kind::Lines, .. }]);
    one && words.formats.is_empty() && words.links.is_empty() && named.is_empty() && !emoji::any(&words.text)
}

/// Reads messages, keeping what it read for as long as they are on the screen.
#[derive(Default)]
struct Reader;

impl ComputerMut<&str, Arc<Formatted>> for Reader {
    fn compute(&mut self, html: &str) -> Arc<Formatted> {
        Arc::new(formatted(html))
    }
}

/// The words of a message that is drawn in every frame.
pub(crate) fn words_of(ui: &Ui, html: &str) -> Arc<Formatted> {
    ui.memory_mut(|memory| memory.caches.cache::<FrameCache<Arc<Formatted>, Reader>>().get(html).clone())
}

fn solid(color: Color32) -> Color {
    Color { r: color.r(), g: color.g(), b: color.b() }
}

/// Draw `words` in a bubble filled with `fill`: a label that can be clicked, and in it each link as a control of its own.
pub(crate) fn words_ui(ui: &mut Ui, words: &Formatted, named: &[Range<usize>], fill: Color32) -> (Response, Option<Did>) {
    match &words.blocks[..] {
        [only] if only.kind == Kind::Lines => {
            let label = Label::new(job(ui, words, named, only, fill)).wrap().sense(Sense::click());
            let (at, galley, response) = label.layout_in_ui(ui);
            response.widget_info(|| WidgetInfo::labeled(Role::Label, ui.is_enabled(), &words.text));
            let did = galley_ui(ui, words, &only.range, &galley, at, &response, response.has_focus());
            (response, did)
        }
        blocks => blocks_ui(ui, words, blocks, named, fill),
    }
}

/// One block, laid out: what is drawn, how far in, and how far down.
struct Placed<'a> {
    block: &'a Block,
    galley: Arc<Galley>,
    indent: f32,
    top: f32,
}

/// Lines, lists, quotes and code under one another. To the keyboard and a screen reader they are one message.
fn blocks_ui(ui: &mut Ui, words: &Formatted, blocks: &[Block], named: &[Range<usize>], fill: Color32) -> (Response, Option<Did>) {
    let (code, banner) = (code_color(ui, fill), banner_color(ui, fill));
    // The word over an announcement's headline.
    let word_font = TextStyle::Small.resolve(ui.style());
    let word_height = ui.fonts_mut(|fonts| fonts.row_height(&word_font));
    let (mut placed, mut size): (Vec<Placed<'_>>, _) = (Vec::new(), Vec2::ZERO);
    for block in blocks {
        let (indent, around) = match block.kind {
            Kind::Lines | Kind::Title => (0.0, 0.0),
            Kind::Quote => (QUOTE_INDENT, 0.0),
            Kind::Code => (CODE_MARGIN, CODE_MARGIN),
            Kind::Item(steps) => (ITEM_INDENT * (steps as f32 + 1.0), 0.0),
            Kind::Announcement => (QUOTE_INDENT, BANNER_MARGIN),
        };
        let above = if block.kind == Kind::Announcement { word_height } else { 0.0 };
        let behind = match block.kind {
            Kind::Code => code,
            Kind::Announcement => banner,
            _ => fill,
        };
        let mut job = job(ui, words, named, block, behind);
        job.wrap.max_width = (ui.available_width() - indent - around).max(1.0);
        let galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
        let items = matches!(block.kind, Kind::Item(_)) && placed.last().is_some_and(|last| matches!(last.block.kind, Kind::Item(_)));
        let top = if placed.is_empty() { 0.0 } else { size.y + if items { 2.0 } else { 6.0 } };
        // The band of an announcement goes over the whole message.
        let wide = if block.kind == Kind::Announcement { ui.available_width() } else { indent + galley.size().x + around };
        size = Vec2::new(size.x.max(wide), top + above + galley.size().y + 2.0 * around);
        placed.push(Placed { block, galley, indent, top: top + around + above });
    }
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Label, ui.is_enabled(), &words.text));
    let visuals = ui.visuals();
    let mut did = (response.clicked() || response.secondary_clicked()).then_some(Did::Clicked);
    for Placed { block, galley, indent, top } in &placed {
        let at = rect.min + Vec2::new(*indent, *top);
        let place = Rect::from_min_size(at, galley.size());
        match block.kind {
            Kind::Lines | Kind::Title => {}
            Kind::Quote => {
                let bar = Rect::from_min_max(egui::pos2(rect.left(), place.top()), egui::pos2(rect.left() + 3.0, place.bottom()));
                ui.painter().rect_filled(bar, 1.5, visuals.weak_text_color());
            }
            Kind::Code => {
                let all = Rect::from_x_y_ranges(rect.x_range(), place.y_range()).expand2(Vec2::new(0.0, CODE_MARGIN));
                ui.painter().rect_filled(all, 4.0, code);
            }
            Kind::Announcement => {
                let mut band = Rect::from_x_y_ranges(rect.x_range(), place.y_range()).expand2(Vec2::new(0.0, BANNER_MARGIN));
                band.min.y -= word_height;
                ui.painter().rect_filled(band, 4.0, banner);
                let bar = band.with_max_x(band.left() + 4.0);
                ui.painter().rect_filled(bar, 2.0, visuals.selection.stroke.color);
                let says = words.text[block.mark.clone()].trim_end_matches([':', ' ']);
                ui.painter().text(place.left_top(), Align2::LEFT_BOTTOM, says, word_font.clone(), visuals.text_color());
            }
            Kind::Item(_) => {
                let mark = words.text[block.mark.clone()].trim_end();
                let font = TextStyle::Body.resolve(ui.style());
                ui.painter().text(place.left_top() - Vec2::new(MARK_GAP, 0.0), Align2::RIGHT_TOP, mark, font, visuals.text_color());
            }
        }
        // Selecting text needs a place of its own for each piece.
        let sense = if ui.input(|input| input.has_touch_screen()) { Sense::CLICK } else { Sense::CLICK | Sense::DRAG };
        let piece = ui.interact(place, response.id.with(("block", block.range.start)), sense);
        if matches!(block.kind, Kind::Title | Kind::Announcement) {
            // A screen reader goes from heading to heading.
            piece.widget_info(|| WidgetInfo::labeled(Role::Heading, ui.is_enabled(), &words.text[block.mark.start..block.range.end]));
        }
        did = galley_ui(ui, words, &block.range, galley, at, &piece, response.has_focus()).or(did);
    }
    (response, did)
}

/// Draw the text of the bytes `range`, which `response` is for, with its links.
fn galley_ui(ui: &Ui, words: &Formatted, range: &Range<usize>, galley: &Arc<Galley>, at: Pos2, response: &Response, focused: bool) -> Option<Did> {
    let color = ui.visuals().text_color();
    let underline = if focused { Stroke::new(1.0, color) } else { Stroke::NONE };
    LabelSelectionState::label_text_selection(ui, response, at, galley.clone(), color, underline);
    let mut did = (response.clicked() || response.secondary_clicked()).then_some(Did::Clicked);
    for (index, link) in words.links.iter().enumerate().filter(|(_, link)| range.contains(&link.range.start)) {
        let inside = link.range.start - range.start..link.range.end - range.start;
        let places = places(galley, at, &words.text[range.clone()], &inside);
        did = link_ui(ui, response.id.with(("link", index)), &places, &words.text[link.range.clone()], &link.address).or(did);
    }
    did
}

/// What is behind code on `fill`.
fn code_color(ui: &Ui, fill: Color32) -> Color32 {
    let visuals = ui.visuals();
    [visuals.extreme_bg_color, visuals.faint_bg_color].into_iter().find(|color| *color != fill).unwrap_or(fill)
}

/// What is behind the headline of an announcement in a message filled with `fill`.
fn banner_color(ui: &Ui, fill: Color32) -> Color32 {
    let accent = ui.visuals().selection.bg_fill;
    if accent == fill { code_color(ui, fill) } else { accent }
}

/// One link: a control over each line it is on, of which the first is the one the keyboard and a screen reader meet.
fn link_ui(ui: &Ui, id: egui::Id, places: &[Rect], words: &str, address: &str) -> Option<Did> {
    let (first, others) = places.split_first()?;
    let link = ui.interact(*first, id, Sense::click());
    link.widget_info(|| WidgetInfo::labeled(Role::Link, ui.is_enabled(), words));
    if link.gained_focus() {
        link.scroll_to_me(None);
    }
    let focused = link.has_focus();
    let mut link = link.on_hover_text(address);
    if focused {
        // Where it goes, for who does not use a pointer; it must not take the clicks on what it covers.
        let goes = Popup::from_response(&link).kind(PopupKind::Tooltip).sense(Sense::hover()).interactable(false);
        goes.show(|ui| ui.label(address));
        for place in places {
            ui.painter().rect_stroke(place.expand(1.0), 2.0, Stroke::new(2.0, ui.visuals().selection.stroke.color), StrokeKind::Outside);
        }
    }
    for (line, place) in others.iter().enumerate() {
        link = link.union(ui.interact(*place, id.with(line), Sense::CLICK).on_hover_text(address));
    }
    if link.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    // The other button, or a long touch, is for the message: one that is only a link could not be chosen otherwise.
    if link.secondary_clicked() { Some(Did::Clicked) } else { link.clicked().then(|| Did::Opened(address.to_owned())) }
}

/// Where the bytes `range` of `text` are drawn: one place for each line they are on.
fn places(galley: &Galley, at: Pos2, text: &str, range: &Range<usize>) -> Vec<Rect> {
    let from = text[..range.start].chars().count();
    let to = from + text[range.clone()].chars().count();
    let (mut places, mut before) = (Vec::new(), 0);
    for placed in &galley.rows {
        let on_line = |char: usize| char.clamp(before, before + placed.row.glyphs.len()) - before;
        let glyphs = placed.row.glyphs.get(on_line(from)..on_line(to)).unwrap_or_default();
        if let Some(place) = glyphs.iter().map(egui::epaint::text::Glyph::logical_rect).reduce(Rect::union) {
            places.push(place.translate(at.to_vec2() + placed.pos.to_vec2()));
        }
        before += placed.char_count_including_newline().0;
    }
    places
}

/// The words of `block` in their formats. Colours come from the theme; one that could not be read on `fill`
/// gives way to the text's own, and a link is underlined in any case.
fn job(ui: &Ui, words: &Formatted, named: &[Range<usize>], block: &Block, fill: Color32) -> LayoutJob {
    let (visuals, range) = (ui.visuals(), &block.range);
    let title = matches!(block.kind, Kind::Title | Kind::Announcement);
    let style = if title { TextStyle::Heading } else { TextStyle::Body };
    let plain = TextFormat::simple(style.resolve(ui.style()), visuals.text_color());
    let readable = |color: Color32, on: Color32| if contrast_ratio(solid(color), solid(on)) >= READABLE { color } else { plain.color };
    let code = code_color(ui, fill);
    let ranges = words.formats.iter().map(|(range, _)| range).chain(words.links.iter().map(|link| &link.range)).chain(named);
    let mut cuts: Vec<usize> = ranges.flat_map(|range| [range.start, range.end]).filter(|cut| range.contains(cut)).collect();
    cuts.extend([range.start, range.end]);
    cuts.sort_unstable();
    cuts.dedup();
    // The device's emoji font has rows of its own height.
    let row = ui.fonts_mut(|fonts| fonts.row_height(&plain.font_id));
    let mut job = LayoutJob::default();
    for cut in cuts.windows(2) {
        let &[start, end] = cut else { continue };
        let format = words.formats.iter().find(|(range, _)| range.contains(&start)).map(|(_, format)| *format).unwrap_or_default();
        let mut drawn = plain.clone();
        let mut behind = fill;
        if format.bold || title {
            drawn.coords = VariationCoords::new([(b"wght", BOLD)]);
        }
        drawn.italics = format.italic;
        if format.code {
            behind = code;
            drawn.background = code;
            drawn.background_margin = Margin::symmetric(2, 0);
        }
        if named.iter().any(|range| range.contains(&start)) {
            drawn.color = readable(visuals.strong_text_color(), behind);
            drawn.underline = Stroke::new(1.0, drawn.color);
        }
        if words.links.iter().any(|link| link.range.contains(&start)) {
            drawn.color = readable(visuals.hyperlink_color, behind);
            drawn.underline = Stroke::new(1.0, drawn.color);
        }
        if format.struck {
            drawn.strikethrough = Stroke::new(1.0, drawn.color);
        }
        for (is_emoji, part) in emoji::runs(&words.text[start..end]) {
            let mut drawn = drawn.clone();
            if is_emoji {
                drawn.font_id.family = emoji::family();
                drawn.line_height = Some(row);
            }
            job.append(part, 0.0, drawn);
        }
    }
    job
}
