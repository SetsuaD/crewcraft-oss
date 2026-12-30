//! The little XML that WebDAV has in requests: which elements stand where, each with its namespace. Text and attributes are
//! skipped. What a request has no need of, such as a document type, is refused, so nothing in it can grow or be fetched.

/// The most bytes of such a request.
pub(crate) const MAX_XML: u64 = 64 * 1024;
const MAX_DEPTH: usize = 16;

/// An element: its namespace and name, and those of what it stands in, the outermost first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Element {
    pub(crate) name: (String, String),
    pub(crate) within: Vec<String>,
}

struct Open {
    /// As it is written, to find its end.
    tag: String,
    local: String,
    /// The namespaces it names: a prefix, empty for the usual one, and what it stands for.
    spaces: Vec<(String, String)>,
}

/// Every element of `text`, in order. `None` for what is not one whole document.
pub(crate) fn elements(text: &str) -> Option<Vec<Element>> {
    let mut rest = text.trim_start_matches('\u{feff}');
    let (mut found, mut open): (Vec<Element>, Vec<Open>) = (Vec::new(), Vec::new());
    while let Some(start) = rest.find('<') {
        if open.is_empty() && !rest[..start].trim().is_empty() {
            return None;
        }
        rest = &rest[start + 1..];
        if let Some(after) = rest.strip_prefix('?') {
            rest = &after[after.find("?>")? + 2..];
        } else if let Some(after) = rest.strip_prefix("!--") {
            rest = &after[after.find("-->")? + 3..];
        } else if let Some(after) = rest.strip_prefix('/') {
            let end = after.find('>')?;
            if open.pop()?.tag != after[..end].trim_end() {
                return None;
            }
            rest = &after[end + 1..];
        } else {
            let end = tag_end(rest)?;
            let (inside, closed) = rest[..end].strip_suffix('/').map_or((&rest[..end], false), |inside| (inside, true));
            rest = &rest[end + 1..];
            // One document has one outermost element.
            if open.len() >= MAX_DEPTH || (open.is_empty() && !found.is_empty()) {
                return None;
            }
            let (tag, attributes) = inside.split_once(|c: char| c.is_ascii_whitespace()).unwrap_or((inside, ""));
            let (prefix, local) = tag.split_once(':').unwrap_or(("", tag));
            if !is_name(local) || !(prefix.is_empty() || is_name(prefix)) {
                return None;
            }
            let this = Open { tag: tag.to_owned(), local: local.to_owned(), spaces: spaces(attributes)? };
            let within = open.iter().map(|open| open.local.clone()).collect();
            open.push(this);
            let space = open.iter().rev().flat_map(|open| &open.spaces).find(|(name, _)| name == prefix).map(|(_, space)| space.clone());
            if space.is_none() && !prefix.is_empty() {
                return None;
            }
            found.push(Element { name: (space.unwrap_or_default(), local.to_owned()), within });
            if closed {
                open.pop();
            }
        }
    }
    (open.is_empty() && !found.is_empty() && rest.trim().is_empty()).then_some(found)
}

/// Where the tag that `rest` starts with ends: at the first `>` outside quotes.
fn tag_end(rest: &str) -> Option<usize> {
    let mut quote = None;
    for (at, letter) in rest.char_indices() {
        match quote {
            Some(open) if letter == open => quote = None,
            Some(_) => {}
            None if matches!(letter, '"' | '\'') => quote = Some(letter),
            None if letter == '>' => return Some(at),
            None => {}
        }
    }
    None
}

fn is_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_alphabetic() || c == '_') && name.chars().all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// The namespaces that a tag's attributes name.
fn spaces(attributes: &str) -> Option<Vec<(String, String)>> {
    let (mut found, mut rest) = (Vec::new(), attributes.trim());
    while !rest.is_empty() {
        let (name, after) = rest.split_once('=')?;
        let after = after.trim_start();
        let quote = after.chars().next().filter(|quote| matches!(quote, '"' | '\''))?;
        let (value, next) = after[1..].split_once(quote)?;
        let name = name.trim();
        let prefix = if name == "xmlns" { Some("") } else { name.strip_prefix("xmlns:") };
        if let Some(prefix) = prefix {
            // It is written back as it is, so nothing that would need a mark is taken.
            if value.contains(['<', '&', '"', '\'']) || (value.is_empty() && !prefix.is_empty()) {
                return None;
            }
            found.push((prefix.to_owned(), value.to_owned()));
        }
        rest = next.trim_start();
    }
    Some(found)
}

/// `text` as it stands between tags or in quotes.
pub(crate) fn escaped(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for letter in text.chars() {
        match letter {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            letter => out.push(letter),
        }
    }
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn elements_have_their_namespaces() {
        let text = r#"<?xml version="1.0"?><!-- a > b --><D:a xmlns:D="DAV:" x='>'><b xmlns="urn:b"><D:c/><d>text &amp; more</d></b><D:b/></D:a>"#;
        let found = elements(text).unwrap();
        let names: Vec<_> = found.iter().map(|element| (element.name.0.as_str(), element.name.1.as_str(), element.within.join("/"))).collect();
        let want = [("DAV:", "a", ""), ("urn:b", "b", "a"), ("DAV:", "c", "a/b"), ("urn:b", "d", "a/b"), ("DAV:", "b", "a")];
        assert_eq!(names, want.map(|(space, name, within)| (space, name, within.to_owned())));
    }

    #[test]
    fn what_is_not_one_plain_document_is_refused() {
        let deep = format!("{}{}", "<a>".repeat(20), "</a>".repeat(20));
        for bad in [
            "",
            "text",
            "<a>",
            "</a>",
            "<a></b>",
            "<a/><b/>",
            "<a/>text",
            "text<a/>",
            "<x:a/>",
            "<!DOCTYPE a [<!ENTITY b \"c\">]><a>&b;</a>",
            "<a xmlns=\"&b;\"/>",
            "<b:a xmlns:b=\"\"/>",
            "<a b/>",
            "<a b=c/>",
            "<a b=\"c/>",
            "<1/>",
            "<a:b:c xmlns:a=\"d\"/>",
            "<",
            "<a",
            "<?a",
            "<!--",
            deep.as_str(),
        ] {
            assert_eq!(elements(bad), None, "{bad}");
        }
    }
}
