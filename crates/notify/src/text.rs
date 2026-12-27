//! The text of a notification, made safe for each system to draw (T348).
//!
//! Owns: turning what the app hands over into text a system shows as written. Called by `lib.rs` (`plain`), `linux`
//! (`markup`) and `windows` (`toast_xml`). A message's words are someone else's: they are never read as markup.

/// `text` with every control character, the two code points XML cannot carry, and the characters that override or
/// isolate the direction of writing turned into a space. The last can make "sender: words" read in another order.
pub(crate) fn plain(text: &str) -> String {
    let unsafe_here =
        |character: char| character.is_control() || matches!(character, '\u{fffe}' | '\u{ffff}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    text.chars().map(|character| if unsafe_here(character) { ' ' } else { character }).collect()
}

/// `text` for a notification service that reads a body as markup: shown as written, never as a tag or a link.
#[cfg(any(test, windows, all(unix, not(any(target_os = "macos", target_os = "ios", target_os = "android")))))]
pub(crate) fn markup(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            other => out.push(other),
        }
    }
    out
}

/// A Windows toast with `title` over `body`, as the XML the system takes. Both are text; neither can add an element.
#[cfg(any(test, windows))]
pub(crate) fn toast_xml(title: &str, body: &str, silent: bool) -> String {
    let text = |text: &str| markup(text).replace('"', "&quot;").replace('\'', "&apos;");
    let audio = if silent { "<audio silent=\"true\"/>" } else { "" };
    let (title, body) = (text(title), text(body));
    format!("<toast><visual><binding template=\"ToastGeneric\"><text>{title}</text><text>{body}</text></binding></visual>{audio}</toast>")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn someone_elses_words_are_text_to_every_system() {
        assert_eq!(plain("two\nlines\tand\u{7}a bell\u{ffff}"), "two lines and a bell ");
        assert_eq!(plain("é 😀 \u{200d} سلام"), "é 😀 \u{200d} سلام", "letters, emoji and right-to-left writing stay");
        assert_eq!(plain("bo\u{202e}:dias ana\u{2066}x\u{2069}"), "bo :dias ana x ", "the order of what is read cannot be overridden");
        let said = "<a href=\"https://example.org\">click</a> & 'run' </text><audio/>";
        assert_eq!(markup(said), "&lt;a href=\"https://example.org\"&gt;click&lt;/a&gt; &amp; 'run' &lt;/text&gt;&lt;audio/&gt;");
        let toast = toast_xml("Plans <&>", said, false);
        assert_eq!(toast.matches('<').count(), toast_xml("", "", false).matches('<').count(), "only the toast's own elements open or close: {toast}");
        assert!(
            toast.contains("<text>Plans &lt;&amp;&gt;</text>")
                && toast.contains("&quot;https://example.org&quot;")
                && toast.contains("&apos;run&apos;")
        );
        assert!(toast_xml("", "", true).ends_with("</visual><audio silent=\"true\"/></toast>") && !toast_xml("", "", false).contains("audio"));
    }
}
