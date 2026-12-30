//! The names in an address, and an address from names.

use crate::tree::Names;

/// The names in the path of an address, from the top. `None` when one of them could not be the name of a file.
pub(crate) fn names(path: &str) -> Option<Vec<String>> {
    path.split('/').filter(|part| !part.is_empty()).map(name).collect()
}

fn name(part: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(part.len());
    let mut rest = part.bytes();
    while let Some(byte) = rest.next() {
        bytes.push(match byte {
            b'%' => {
                let mut digit = || char::from(rest.next()?).to_digit(16);
                u8::try_from(digit()? * 16 + digit()?).ok()?
            }
            byte => byte,
        });
    }
    let name = String::from_utf8(bytes).ok()?;
    let plain = !name.contains(['/', '\\']) && !name.chars().any(char::is_control);
    (plain && !matches!(name.as_str(), "" | "." | "..")).then_some(name)
}

/// `path` below `top` as it stands in an address; a folder's ends with `/`.
pub(crate) fn address(top: &str, path: &Names, folder: bool) -> String {
    format!("/{top}{}{}", encoded(path), if folder { "/" } else { "" })
}

/// Each name after a `/`.
pub(crate) fn encoded(path: &Names) -> String {
    let mut out = String::new();
    for name in path {
        out.push('/');
        for byte in name.bytes() {
            if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
                out.push(char::from(byte));
            } else {
                out.push_str(&format!("%{byte:02X}"));
            }
        }
    }
    out
}

/// Whether both lead to the same thing: names differ by more than capitals.
pub(crate) fn same(one: &Names, other: &Names) -> bool {
    one.len() == other.len() && is_in(one, other)
}

/// Whether `path` is `folder` or below it.
pub(crate) fn is_in(path: &Names, folder: &Names) -> bool {
    path.len() >= folder.len() && path.iter().zip(folder).all(|(a, b)| a == b || a.to_lowercase() == b.to_lowercase())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn names_come_back_from_an_address() {
        let path = ["Zeichnungen & Pläne", "50% #1?.pdf"].map(str::to_owned);
        assert_eq!(names(&address("top", &path, true)).unwrap()[1..], path);
        for bad in ["/a/../b", "/a/%2e%2E/b", "/a%2Fb", "/a%5cb", "/a%00", "/a%0a", "/%", "/%4", "/%zz", "/%ff"] {
            assert_eq!(names(bad), None, "{bad}");
        }
    }
}
