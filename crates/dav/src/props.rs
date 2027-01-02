//! What a program asks about a folder or a file, and the answer it gets.

use std::time::Duration;

use chrono::{DateTime, Datelike, Timelike, Utc};

use crate::locks::Lock;
use crate::tree::Node;
use crate::xml::{Element, elements, escaped};

const DAV: &str = "DAV:";
/// Windows asks to keep times and attributes of a file with properties in a namespace of its own that starts with this.
const WINDOWS: &str = "urn:schemas-microsoft-com:";

/// What to say about each thing.
pub(crate) enum Wanted {
    All,
    Names,
    These(Vec<(String, String)>),
}

/// What a PROPFIND asks for; everything when it does not say.
pub(crate) fn wanted(text: &str) -> Option<Wanted> {
    if text.trim().is_empty() {
        return Some(Wanted::All);
    }
    let all = elements(text)?;
    if !is(all.first()?, "propfind") {
        return None;
    }
    let mut kinds = all.iter().filter(|element| element.within.len() == 1);
    if kinds.any(|element| is(element, "propname")) {
        return Some(Wanted::Names);
    }
    if all.iter().any(|element| element.within.len() == 1 && is(element, "allprop")) {
        return Some(Wanted::All);
    }
    Some(Wanted::These(all.into_iter().filter(|element| element.within == ["propfind", "prop"]).map(|element| element.name).collect()))
}

/// The properties a PROPPATCH sets or takes away.
pub(crate) fn changed(text: &str) -> Option<Vec<(String, String)>> {
    let all = elements(text)?;
    let is_change =
        |within: &[String]| matches!(within, [top, way, prop] if top == "propertyupdate" && (way == "set" || way == "remove") && prop == "prop");
    is(all.first()?, "propertyupdate").then(|| all.into_iter().filter(|element| is_change(&element.within)).map(|element| element.name).collect())
}

/// Whether a LOCK asks for the one kind there is: to write, and nobody else.
pub(crate) fn asks_exclusive(text: &str) -> bool {
    elements(text).is_some_and(|all| {
        let has = |name: &str| all.iter().any(|element| is(element, name));
        is(&all[0], "lockinfo") && has("exclusive") && has("write")
    })
}

fn is(element: &Element, name: &str) -> bool {
    element.name.0 == DAV && element.name.1 == name
}

const KNOWN: [&str; 9] = [
    "displayname",
    "resourcetype",
    "getcontentlength",
    "getcontenttype",
    "getetag",
    "getlastmodified",
    "creationdate",
    "supportedlock",
    "lockdiscovery",
];

/// The property `name` of `node`, as it stands in its element. `None` when it has none.
fn value(name: &str, node: &Node, lock: Option<&Lock>, address: &str) -> Option<String> {
    let file = node.file.as_ref();
    Some(match name {
        "displayname" => escaped(&node.name),
        "resourcetype" => {
            if file.is_none() {
                "<D:collection/>".to_owned()
            } else {
                String::new()
            }
        }
        "getcontentlength" => file?.size.to_string(),
        "getcontenttype" => file.map(|_| "application/octet-stream".to_owned())?,
        "getetag" => escaped(&etag(&file?.tag)),
        "getlastmodified" => http_date(node.changed_ms),
        "creationdate" => {
            let at = date(node.changed_ms);
            format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z", at.year(), at.month(), at.day(), at.hour(), at.minute(), at.second())
        }
        "supportedlock" => "<D:lockentry><D:lockscope><D:exclusive/></D:lockscope><D:locktype><D:write/></D:locktype></D:lockentry>".to_owned(),
        "lockdiscovery" => lock.map(|lock| active(lock, address)).unwrap_or_default(),
        _ => return None,
    })
}

/// One thing's part of the answer to a PROPFIND.
pub(crate) fn about(address: &str, node: &Node, lock: Option<&Lock>, wanted: &Wanted) -> String {
    let (mut found, mut missing) = (String::new(), String::new());
    let mut add = |name: &str, with_value: bool| match value(name, node, lock, address) {
        Some(value) if with_value && !value.is_empty() => found.push_str(&format!("<D:{name}>{value}</D:{name}>")),
        Some(_) => found.push_str(&format!("<D:{name}/>")),
        None => {}
    };
    match wanted {
        Wanted::All => KNOWN.iter().for_each(|name| add(name, true)),
        Wanted::Names => KNOWN.iter().for_each(|name| add(name, false)),
        Wanted::These(names) => {
            for (space, name) in names {
                if space == DAV && value(name, node, lock, address).is_some() {
                    add(name, true);
                } else {
                    missing.push_str(&empty(space, name));
                }
            }
        }
    }
    let mut out = format!("<D:response><D:href>{address}</D:href>");
    if !found.is_empty() || missing.is_empty() {
        out.push_str(&part(&found, 200));
    }
    if !missing.is_empty() {
        out.push_str(&part(&missing, 404));
    }
    out.push_str("</D:response>");
    out
}

/// What came of each property that a PROPPATCH named. No property is kept. To Windows, which gives each file that it copies
/// its times and attributes and gives up on the file when it may not, we say it was; anybody else is told.
pub(crate) fn about_changes(address: &str, names: &[(String, String)]) -> String {
    let mut out = format!("<D:response><D:href>{address}</D:href>");
    for status in [200, 403] {
        let props: String =
            names.iter().filter(|(space, _)| space.starts_with(WINDOWS) == (status == 200)).map(|(space, name)| empty(space, name)).collect();
        if !props.is_empty() {
            out.push_str(&part(&props, status));
        }
    }
    out.push_str("</D:response>");
    out
}

fn part(props: &str, status: u16) -> String {
    format!("<D:propstat><D:prop>{props}</D:prop><D:status>HTTP/1.1 {status} {}</D:status></D:propstat>", crate::http::words(status))
}

fn empty(space: &str, name: &str) -> String {
    if space == DAV { format!("<D:{name}/>") } else { format!("<{name} xmlns=\"{}\"/>", escaped(space)) }
}

pub(crate) fn many(responses: &str) -> String {
    format!("<?xml version=\"1.0\" encoding=\"utf-8\"?><D:multistatus xmlns:D=\"DAV:\">{responses}</D:multistatus>")
}

/// What a program that got `lock` is told.
pub(crate) fn locked(lock: &Lock, address: &str) -> String {
    let active = active(lock, address);
    format!("<?xml version=\"1.0\" encoding=\"utf-8\"?><D:prop xmlns:D=\"DAV:\"><D:lockdiscovery>{active}</D:lockdiscovery></D:prop>")
}

fn active(lock: &Lock, address: &str) -> String {
    let depth = if lock.deep { "infinity" } else { "0" };
    format!(
        "<D:activelock><D:locktype><D:write/></D:locktype><D:lockscope><D:exclusive/></D:lockscope><D:depth>{depth}</D:depth>\
         <D:timeout>{}</D:timeout><D:locktoken><D:href>{}</D:href></D:locktoken><D:lockroot><D:href>{address}</D:href></D:lockroot></D:activelock>",
        lasts(lock.lasts),
        lock.token
    )
}

fn lasts(time: Duration) -> String {
    format!("Second-{}", time.as_secs())
}

pub(crate) fn etag(tag: &str) -> String {
    format!("\"{tag}\"")
}

fn date(ms: u64) -> DateTime<Utc> {
    i64::try_from(ms).ok().and_then(DateTime::from_timestamp_millis).unwrap_or_default()
}

/// As HTTP writes a time.
pub(crate) fn http_date(ms: u64) -> String {
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let at = date(ms);
    let month = MONTHS.get(at.month0() as usize).copied().unwrap_or_default();
    format!("{}, {:02} {month} {:04} {:02}:{:02}:{:02} GMT", at.weekday(), at.day(), at.year(), at.hour(), at.minute(), at.second())
}
