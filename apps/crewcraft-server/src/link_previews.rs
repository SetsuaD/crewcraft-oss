//! What is behind the links in messages (task T579, REQUIREMENTS 2.1): the title of a page and what it says of itself, read
//! by the server, and only at the sites that `previews.toml` in the data directory lists.
//!
//! Owns: that file's format, which address may be looked at, the pages known so far (kept in memory only), the few threads
//! that read them, and what of a page's HTML is its title and text. Called by: `main` (`load`), `stored_device_auth` (a
//! signed-in person's app asks). Calls: `crewcraft-https` (`page`), `identity_config` (the files that settings name).
//!
//! What keeps this from reaching where it should not:
//! - only `https`, only a host on the list, with the port it is listed with; a redirect is followed only to such an address,
//!   three times at most;
//! - only addresses on the public internet, unless the file says otherwise;
//! - only the first 256 KiB of a page, within ten seconds, on at most four threads; so much waits, and no more;
//! - the page hears nothing about who reads the message. Nothing of the person or their device is sent.
//!
//! ```toml
//! [previews]
//! hosts = "example.org, *.example.org, wiki.example.org:8443"
//! private-addresses = "yes"       # optional: also hosts that are not on the public internet
//! ca-bundle = "previews-ca.pem"   # optional: trust only these CAs (default: public roots)
//! ```

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

use crewcraft_https::{Client, Page, site};
use crewcraft_proto::link_previews::{Looked, Preview};
use crewcraft_strict_toml as toml;

use crate::identity_config::{MAX_FILE_BYTES, bad, file_name, https_client, invalid, read_settings};
use crate::import_teams::decode_entities;

/// The settings file's name in the data directory.
pub const PREVIEWS_FILE: &str = "previews.toml";
/// How long a page is taken to say the same, and how long one that could not be read is left alone.
pub const FRESH_MS: u64 = 24 * 3_600_000;
pub const AGAIN_MS: u64 = 10 * 60_000;
/// How many pages are known at once.
const MAX_KNOWN: usize = 2000;
/// How many wait to be read: for everybody, and for one person. The app asks again for the others.
const MAX_WAITING: usize = 200;
const MAX_WAITING_FOR_ONE: usize = 50;
const THREADS: usize = 4;
/// How long a page may take to connect and for each read, and altogether; and how much of it is read.
const PATIENCE: Duration = Duration::from_secs(5);
const ALTOGETHER: Duration = Duration::from_secs(10);
const MAX_PAGE: usize = 256 * 1024;
const MAX_REDIRECTS: usize = 3;
/// How much of a title and of a text is shown, in characters.
const TITLE_CHARS: usize = 200;
const TEXT_CHARS: usize = 300;

/// One entry of the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Host {
    /// In lower case.
    pub name: String,
    /// Any name that ends in `.name`, and not `name` itself.
    pub below: bool,
    pub port: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviewsConfig {
    pub hosts: Vec<Host>,
    pub private_addresses: bool,
    pub ca_bundle: Option<String>,
}

/// Read `previews.toml`.
pub fn parse(text: &str) -> Result<PreviewsConfig, toml::Error> {
    let doc = toml::parse(text, MAX_FILE_BYTES)?;
    doc.check_sections(&["previews"], &[])?;
    let section = doc.require("previews")?;
    section.check_keys("previews", &["hosts", "private-addresses", "ca-bundle"])?;
    let (hosts, line) = section.req_str("previews", "hosts")?;
    let hosts = hosts.split(',').map(|entry| host(entry.trim())).collect::<Option<Vec<_>>>();
    let private_addresses = match section.opt_str("private-addresses")? {
        None | Some(("no", _)) => false,
        Some(("yes", _)) => true,
        Some((_, line)) => return Err(bad(line, "private-addresses", "\"yes\" or \"no\"")),
    };
    Ok(PreviewsConfig {
        hosts: hosts.ok_or_else(|| bad(line, "hosts", "sites with commas between them, such as \"example.org, *.example.org\""))?,
        private_addresses,
        ca_bundle: file_name(section, "ca-bundle")?,
    })
}

/// `example.org`, `*.example.org` or either with `:port`.
fn host(entry: &str) -> Option<Host> {
    let (name, port) = match entry.split_once(':') {
        Some((name, port)) => (name, port.parse().ok().filter(|port| *port != 0)?),
        None => (entry, 443),
    };
    let (name, below) = name.strip_prefix("*.").map_or((name, false), |name| (name, true));
    let part = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-');
    // `*.org` would be nearly everybody.
    (name.split('.').all(part) && name.len() <= 253 && (!below || name.contains('.'))).then(|| Host { name: name.to_ascii_lowercase(), below, port })
}

/// What is known of a page, and since when.
struct Known {
    at_ms: u64,
    preview: Option<Preview>,
}

#[derive(Default)]
struct State {
    known: BTreeMap<String, Known>,
    /// What waits to be read, for whom, and when it was asked for.
    waiting: VecDeque<(String, String, u64)>,
    reading: BTreeSet<String>,
    threads: usize,
}

struct Inner {
    client: Client,
    hosts: Vec<Host>,
    private_addresses: bool,
    state: Mutex<State>,
}

/// Looks behind links.
pub struct LinkPreviews(Arc<Inner>);

/// As the data directory `dir` says, or `None` without `previews.toml`.
pub fn load(dir: &Path) -> io::Result<Option<LinkPreviews>> {
    let Some(text) = read_settings(dir, PREVIEWS_FILE)? else { return Ok(None) };
    let config = parse(&text).map_err(|e| invalid(format!("{PREVIEWS_FILE}: {e}")))?;
    let client = https_client(dir, PREVIEWS_FILE, &config.ca_bundle, &None)?.with_limits(PATIENCE, MAX_PAGE);
    let PreviewsConfig { hosts, private_addresses, .. } = config;
    Ok(Some(LinkPreviews(Arc::new(Inner { client, hosts, private_addresses, state: Mutex::default() }))))
}

impl LinkPreviews {
    /// What is known of `addresses`, in that order, for `person`. What is not known yet is read by other threads: this never
    /// waits for a page.
    pub fn look(&self, person: &str, addresses: &[String], now_ms: u64) -> Vec<Looked> {
        let mut state = self.0.state();
        let mut own = state.waiting.iter().filter(|(_, of, _)| of == person).count();
        let mut rows = Vec::with_capacity(addresses.len());
        for address in addresses {
            let Some(address) = self.0.allowed(address) else {
                rows.push(Looked::Nothing);
                continue;
            };
            let known = state.known.get(address);
            let lasts = known.map_or(0, |known| if known.preview.is_some() { FRESH_MS } else { AGAIN_MS });
            let fresh = known.is_some_and(|known| now_ms.saturating_sub(known.at_ms) < lasts);
            // What it said before is shown until it is read again.
            rows.push(match known.map(|known| &known.preview) {
                Some(Some(preview)) => Looked::Found(preview.clone()),
                Some(None) if fresh => Looked::Nothing,
                _ => Looked::Waiting,
            });
            let asked = state.reading.contains(address) || state.waiting.iter().any(|(waiting, ..)| waiting == address);
            if !fresh && !asked && own < MAX_WAITING_FOR_ONE && state.waiting.len() < MAX_WAITING {
                own += 1;
                state.waiting.push_back((address.to_owned(), person.to_owned(), now_ms));
            }
        }
        while state.threads < THREADS.min(state.reading.len() + state.waiting.len()) {
            let inner = Arc::clone(&self.0);
            if thread::Builder::new().name("link-previews".into()).spawn(move || inner.read_waiting()).is_err() {
                break;
            }
            state.threads += 1;
        }
        rows
    }
}

impl Inner {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `address` without the part that only a browser uses, if it is of a site on the list.
    fn allowed<'a>(&self, address: &'a str) -> Option<&'a str> {
        let address = address.split('#').next()?;
        let (name, port) = site(address).ok()?;
        let listed = |host: &Host| {
            let named = if host.below { name.strip_suffix(&host.name).is_some_and(|rest| rest.ends_with('.')) } else { name == host.name };
            named && host.port == port
        };
        self.hosts.iter().any(listed).then_some(address)
    }

    /// Read what waits, until nothing does.
    fn read_waiting(&self) {
        loop {
            let (address, now_ms) = {
                let mut state = self.state();
                let Some((address, _, now_ms)) = state.waiting.pop_front() else {
                    state.threads -= 1;
                    return;
                };
                state.reading.insert(address.clone());
                (address, now_ms)
            };
            let preview = self.read(&address);
            let mut state = self.state();
            state.reading.remove(&address);
            state.known.insert(address, Known { at_ms: now_ms, preview });
            if state.known.len() > MAX_KNOWN
                && let Some(oldest) = state.known.iter().min_by_key(|(_, known)| known.at_ms).map(|(address, _)| address.clone())
            {
                state.known.remove(&oldest);
            }
        }
    }

    /// What the page at `address` says of itself, where its site sends the reader on included.
    fn read(&self, address: &str) -> Option<Preview> {
        let mut address = address.to_owned();
        for _ in 0..=MAX_REDIRECTS {
            let page = self.client.page(&address, self.private_addresses, ALTOGETHER).ok()?;
            match page.status {
                200 => return preview(&page),
                301 | 302 | 303 | 307 | 308 => {
                    let next = moved(&address, &page.location?)?;
                    address = self.allowed(&next)?.to_owned();
                }
                _ => return None,
            }
        }
        None
    }
}

/// Where `location` leads from `address`: another address, another host, or another path of the same site.
fn moved(address: &str, location: &str) -> Option<String> {
    if location.starts_with("https://") {
        return Some(location.to_owned());
    }
    if location.starts_with("//") {
        return Some(format!("https:{location}"));
    }
    let path = Some(location).filter(|location| location.starts_with('/'))?;
    let after = address.strip_prefix("https://")?;
    let site = &after[..after.find(['/', '?']).unwrap_or(after.len())];
    Some(format!("https://{site}{path}"))
}

/// The title of `page` and what it says of itself. A page in another encoding than UTF-8 has none.
fn preview(page: &Page) -> Option<Preview> {
    let kind = page.content_type.as_deref()?.split(';').next()?.trim().to_ascii_lowercase();
    if !matches!(kind.as_str(), "text/html" | "application/xhtml+xml") {
        return None;
    }
    let html = match std::str::from_utf8(&page.start) {
        Ok(html) => html,
        // Cut in the middle of a character.
        Err(error) if error.error_len().is_none() => std::str::from_utf8(&page.start[..error.valid_up_to()]).ok()?,
        Err(_) => return None,
    };
    let head = head(html);
    // What a page says for being shared is about this page; its title often names the site too.
    let title = [&head.shared_title, &head.title].map(|words| shown(words, TITLE_CHARS)).into_iter().find(|words| !words.is_empty())?;
    let text = [&head.shared_text, &head.text].map(|words| shown(words, TEXT_CHARS)).into_iter().find(|words| !words.is_empty()).unwrap_or_default();
    Some(Preview { title, text })
}

/// What the head of a page says, as it is written there.
#[derive(Default)]
struct Head {
    title: String,
    shared_title: String,
    text: String,
    shared_text: String,
}

fn head(html: &str) -> Head {
    let mut found = Head::default();
    // The same length, so what is found in one is at the same place in the other.
    let lower = html.to_ascii_lowercase();
    let mut at = 0;
    while let Some(open) = lower[at..].find('<').map(|open| at + open) {
        if lower[open..].starts_with("<!--") {
            let Some(end) = lower[open + 4..].find("-->") else { break };
            at = open + 4 + end + 3;
            continue;
        }
        let tag = &lower[open + 1..];
        let slash = usize::from(tag.starts_with('/'));
        let name = &tag[..tag[slash..].find(|c: char| !c.is_ascii_alphanumeric()).map_or(tag.len(), |end| slash + end)];
        let (attributes, end) = attributes(html, open + 1 + name.len());
        at = end;
        match name {
            "body" | "/head" => break,
            // What stands in these is not read as HTML, or is not about the page.
            "title" | "script" | "style" | "noscript" | "template" | "svg" => {
                let Some(close) = lower[at..].find(&format!("</{name}")).map(|close| at + close) else { break };
                if name == "title" && found.title.is_empty() {
                    found.title = html[at..close].to_owned();
                }
                at = close;
            }
            "meta" => {
                let value = |name: &str| attributes.iter().find(|(of, _)| of == name).map(|(_, value)| value.as_str()).unwrap_or_default();
                let place = match value(if value("property").is_empty() { "name" } else { "property" }).to_ascii_lowercase().as_str() {
                    "og:title" => &mut found.shared_title,
                    "og:description" => &mut found.shared_text,
                    "description" => &mut found.text,
                    _ => continue,
                };
                if place.is_empty() {
                    *place = value("content").to_owned();
                }
            }
            _ => {}
        }
    }
    found
}

/// The attributes of a tag from `at`, their names in lower case, and where the tag ends.
fn attributes(html: &str, mut at: usize) -> (Vec<(String, String)>, usize) {
    let mut found = Vec::new();
    loop {
        at += html[at..].find(|c: char| !c.is_ascii_whitespace() && c != '/').unwrap_or(html.len() - at);
        let rest = &html[at..];
        if rest.is_empty() {
            return (found, at);
        }
        if rest.starts_with('>') {
            return (found, at + 1);
        }
        // A name is at least one character, whatever it is, so that this always goes on.
        let first = rest.chars().next().map_or(1, char::len_utf8);
        let end = rest[first..].find(|c: char| c.is_ascii_whitespace() || "/>=".contains(c)).map_or(rest.len(), |end| first + end);
        let name = rest[..end].to_ascii_lowercase();
        at += end;
        let after = html[at..].trim_ascii_start();
        let Some(value) = after.strip_prefix('=').map(str::trim_ascii_start) else {
            found.push((name, String::new()));
            continue;
        };
        at = html.len() - value.len();
        let (value, long) = match value.chars().next().filter(|quote| matches!(quote, '"' | '\'')) {
            Some(quote) => {
                let inside = &value[1..];
                inside.find(quote).map_or((inside, value.len()), |end| (&inside[..end], end + 2))
            }
            None => {
                let end = value.find(|c: char| c.is_ascii_whitespace() || c == '>').unwrap_or(value.len());
                (&value[..end], end)
            }
        };
        found.push((name, value.to_owned()));
        at += long;
    }
}

/// `written` as one line of at most `most` characters, without what does not show or turns the text around it.
fn shown(written: &str, most: usize) -> String {
    let mut text = written.to_owned();
    for (name, character) in
        [("&mdash;", "—"), ("&ndash;", "–"), ("&hellip;", "…"), ("&rsquo;", "’"), ("&lsquo;", "‘"), ("&ldquo;", "“"), ("&rdquo;", "”")]
    {
        text = text.replace(name, character);
    }
    let text = decode_entities(&text);
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let line: String = line.chars().filter(|character| !character.is_control() && !crewcraft_proto::room_details::hidden(*character)).collect();
    let line = line.trim();
    if line.chars().count() <= most {
        return line.to_owned();
    }
    line.chars().take(most - 1).chain(['…']).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn any_page_is_read_to_its_end() {
        let parts = [
            "<",
            ">",
            "</",
            "/>",
            "<!--",
            "-->",
            "<title>",
            "</title>",
            "<title/",
            "<meta ",
            "name=",
            "property='",
            "og:title",
            "content",
            "=",
            "\"",
            "'",
            " ",
            "\n",
            "<script",
            "</script>",
            "<body",
            "\u{e9}",
            "\u{130}",
            "&#",
            "&hellip;",
            "x",
        ];
        let mut state = 11u64;
        for _ in 0..50_000 {
            let mut page = String::new();
            for _ in 0..14 {
                state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                page.push_str(parts[(state >> 33) as usize % parts.len()]);
            }
            let page = Page { status: 200, location: None, content_type: Some("text/html".into()), start: page.into_bytes() };
            if let Some(Preview { title, text }) = preview(&page) {
                assert!(!title.is_empty() && !title.contains(char::is_control) && !text.contains(char::is_control), "{page:?}");
            }
        }
    }
}
