//! The text of a notification, made safe for each system to draw (T348).
//!
//! Owns: turning what the app hands over into text a system shows as written. Called by `lib.rs` (`plain`), `linux`
//! (`markup`) and `windows` (`toast_xml`). A message's words are someone else's: they are never read as markup.

/// `text` with every control character, and the two code points XML cannot carry, turned into a space.
pub(crate) fn plain(text: &str) -> String {
    text.chars().map(|character| if character.is_control() || matches!(character, '\u{fffe}' | '\u{ffff}') { ' ' } else { character }).collect()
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
pub(crate) fn toast_xml(title: &str, body: &str) -> String {
    let text = |text: &str| markup(text).replace('"', "&quot;").replace('\'', "&apos;");
    format!("<toast><visual><binding template=\"ToastGeneric\"><text>{}</text><text>{}</text></binding></visual></toast>", text(title), text(body))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn someone_elses_words_are_text_to_every_system() {
        assert_eq!(plain("two\nlines\tand\u{7}a bell\u{ffff}"), "two lines and a bell ");
        assert_eq!(plain("é 😀 \u{200d}"), "é 😀 \u{200d}", "letters and emoji stay");
        let said = "<a href=\"https://example.org\">click</a> & 'run' </text><audio/>";
        assert_eq!(markup(said), "&lt;a href=\"https://example.org\"&gt;click&lt;/a&gt; &amp; 'run' &lt;/text&gt;&lt;audio/&gt;");
        let toast = toast_xml("Plans <&>", said);
        assert_eq!(toast.matches('<').count(), 10, "only the toast's own elements open or close: {toast}");
        assert!(
            toast.contains("<text>Plans &lt;&amp;&gt;</text>")
                && toast.contains("&quot;https://example.org&quot;")
                && toast.contains("&apos;run&apos;")
        );
    }
}
