//! Draws a message's words with their formatting, and its links (task T473). What they are comes from `text::formatted`;
//! which words name the reader, from `mentions::named`. Called by the feed's bubbles in `lib.rs`; opens nothing itself.

use std::ops::Range;

use crewcraft_theme::{Color, contrast_ratio};
use egui::epaint::text::VariationCoords;
use egui::text_selection::LabelSelectionState;
use egui::{
    Color32, CursorIcon, Galley, Label, Margin, Popup, PopupKind, Pos2, Rect, Response, Role, Sense, Stroke, StrokeKind, TextFormat, TextStyle, Ui,
    WidgetInfo,
};

use crate::text::Formatted;

/// The least contrast of text against what is behind it (WCAG 2.2 AA).
const READABLE: f64 = 4.5;
/// How bold bold is, on the font's own scale (400 is the normal weight).
const BOLD: f32 = 700.0;

/// What a person did to a message's words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Did {
    Clicked,
    Opened(String),
}

/// Whether `words` need more than one plain format.
pub(crate) fn is_plain(words: &Formatted, named: &[Range<usize>]) -> bool {
    words.formats.is_empty() && words.links.is_empty() && named.is_empty()
}

fn solid(color: Color32) -> Color {
    Color { r: color.r(), g: color.g(), b: color.b() }
}

/// Draw `words` in a bubble filled with `fill`: a label that can be clicked, and in it each link as a control of its own.
pub(crate) fn words_ui(ui: &mut Ui, words: &Formatted, named: &[Range<usize>], fill: Color32) -> (Response, Option<Did>) {
    let label = Label::new(job(ui, words, named, fill)).wrap().sense(Sense::click());
    let (at, galley, response) = label.layout_in_ui(ui);
    response.widget_info(|| WidgetInfo::labeled(Role::Label, ui.is_enabled(), galley.text()));
    let color = ui.visuals().text_color();
    let underline = if response.has_focus() { Stroke::new(1.0, color) } else { Stroke::NONE };
    LabelSelectionState::label_text_selection(ui, &response, at, galley.clone(), color, underline);
    let mut did = (response.clicked() || response.secondary_clicked()).then_some(Did::Clicked);
    for (index, link) in words.links.iter().enumerate() {
        did = link_ui(
            ui,
            response.id.with(("link", index)),
            &places(&galley, at, &words.text, &link.range),
            &words.text[link.range.clone()],
            &link.address,
        )
        .or(did);
    }
    (response, did)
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

/// The words in their formats. Colours come from the theme; one that could not be read on `fill` gives way to the
/// text's own, and a link is underlined in any case.
fn job(ui: &Ui, words: &Formatted, named: &[Range<usize>], fill: Color32) -> egui::text::LayoutJob {
    let visuals = ui.visuals();
    let plain = TextFormat::simple(TextStyle::Body.resolve(ui.style()), visuals.text_color());
    let readable = |color: Color32, on: Color32| if contrast_ratio(solid(color), solid(on)) >= READABLE { color } else { plain.color };
    let code = [visuals.extreme_bg_color, visuals.faint_bg_color].into_iter().find(|color| *color != fill).unwrap_or(fill);
    let mut cuts: Vec<usize> = [0, words.text.len()].into();
    let ranges = words.formats.iter().map(|(range, _)| range).chain(words.links.iter().map(|link| &link.range)).chain(named);
    cuts.extend(ranges.flat_map(|range| [range.start, range.end]));
    cuts.sort_unstable();
    cuts.dedup();
    let mut job = egui::text::LayoutJob::default();
    for cut in cuts.windows(2) {
        let &[start, end] = cut else { continue };
        let format = words.formats.iter().find(|(range, _)| range.contains(&start)).map(|(_, format)| *format).unwrap_or_default();
        let mut drawn = plain.clone();
        let mut behind = fill;
        if format.bold {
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
        job.append(&words.text[start..end], 0.0, drawn);
    }
    job
}
