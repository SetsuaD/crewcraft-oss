//! The device's own emoji font (task T642), which the window draws emoji with before any other font of the device.
//!
//! What the bundled Inter lacks, `eframe` looks for among the device's fonts (its `system_fonts`), the plain ones first. On
//! Linux those often have a few emoji of their own, without colors, so the emoji font is looked for here, once. That reads
//! the list of the fonts, which can take seconds the first time, so it happens beside the window.
//!
//! Android keeps the flags of countries in a font of their own.

use eframe::egui::{Context, FontData};
use fontique::{Collection, CollectionOptions, GenericFamily, QueryFamily, QueryStatus, SourceCache, SourceCacheOptions};

/// Two of these letters are the flag of a country.
const FLAG_LETTER: char = '\u{1F1E9}';

/// Look for the emoji font on a thread of its own and give it to the window. Without one nothing changes.
pub fn find_emoji_font(context: &Context) {
    let context = context.clone();
    let look = move || {
        let fonts = emoji_fonts();
        if !fonts.is_empty() {
            crewcraft_desktop_ui::add_emoji_fonts(&context, fonts);
            context.request_repaint();
        }
    };
    // Without the thread, emoji come from whichever font has them.
    drop(std::thread::Builder::new().name("emoji-font".into()).spawn(look));
}

/// The font with the faces, and the one with the flags where that is another.
fn emoji_fonts() -> Vec<FontData> {
    let mut fonts = Collection::new(CollectionOptions { shared: false, system_fonts: true });
    let mut files = SourceCache::new(SourceCacheOptions::default());
    let mut query = fonts.query(&mut files);
    query.set_families([QueryFamily::Generic(GenericFamily::Emoji), QueryFamily::Named("Noto Color Emoji Flags")]);
    let (mut found, mut wanted) = (Vec::new(), ['\u{1F600}', FLAG_LETTER].as_slice());
    query.matches_with(|font| {
        let Some(characters) = font.charmap() else { return QueryStatus::Continue };
        let has = |character: &char| characters.map(*character).is_some_and(|glyph| glyph != 0);
        let lacks = wanted.iter().position(|character| !has(character)).unwrap_or(wanted.len());
        if lacks > 0 {
            found.push(FontData::from_blob(font.blob.clone().into_raw_parts().0, font.index));
            wanted = &wanted[lacks..];
        }
        if wanted.is_empty() { QueryStatus::Stop } else { QueryStatus::Continue }
    });
    found
}
