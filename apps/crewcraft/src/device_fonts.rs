//! The device's own emoji font (task T642), which the window draws emoji with before any other font of the device.
//!
//! What the bundled Inter lacks, `eframe` looks for among the device's fonts (its `system_fonts`), the plain ones first. On
//! Linux those often have a few emoji of their own, without colors, so the emoji font is looked for here, once. That reads
//! the list of the fonts, which can take seconds the first time, so it happens beside the window.

use eframe::egui::{Context, FontData};
use fontique::{Collection, CollectionOptions, GenericFamily, QueryFamily, QueryStatus, SourceCache, SourceCacheOptions};

/// Look for the emoji font on a thread of its own and give it to the window. Without one nothing changes.
pub fn find_emoji_font(context: &Context) {
    let context = context.clone();
    let look = move || {
        if let Some(font) = emoji_font() {
            crewcraft_desktop_ui::add_emoji_font(&context, font);
            context.request_repaint();
        }
    };
    // Without the thread, emoji come from whichever font has them.
    drop(std::thread::Builder::new().name("emoji-font".into()).spawn(look));
}

fn emoji_font() -> Option<FontData> {
    let mut fonts = Collection::new(CollectionOptions { shared: false, system_fonts: true });
    let mut files = SourceCache::new(SourceCacheOptions::default());
    let mut query = fonts.query(&mut files);
    query.set_families([QueryFamily::Generic(GenericFamily::Emoji)]);
    let mut found = None;
    query.matches_with(|font| {
        let has = font.charmap().and_then(|characters| characters.map('\u{1F600}')).is_some_and(|glyph| glyph != 0);
        if !has {
            return QueryStatus::Continue;
        }
        found = Some(FontData::from_blob(font.blob.clone().into_raw_parts().0, font.index));
        QueryStatus::Stop
    });
    found
}
