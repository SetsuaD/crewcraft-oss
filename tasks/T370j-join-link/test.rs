//! T370j: the guest join link (docs/plans/EXTERNAL-MEETINGS.md section 3.1), `https://<host>/m/<gate>#<code>`. The
//! gate sits in the path, where the server can check it before answering; the code sits in the fragment, which a
//! browser never sends to a server. The app builds links, and the browser client and the helper read them back.
#![allow(clippy::unwrap_used, clippy::panic)]

use crewcraft_client_core::invitation::link::JoinLink;
use crewcraft_proto::guest::GuestCode;

const HOST: &str = "meet.example.org";
/// 43 unpadded Base64url characters, using both of the URL-safe symbols.
const GATE: &str = "AbCdEfGhIjKlMnOpQrStUvWxYz0123456789-_ABCDE";
const CODE: &str = "ABCDEFGHIJKLMNOPQRSTUVWX";

fn code() -> GuestCode {
    GuestCode(CODE.to_owned())
}

#[test]
fn a_link_is_built_and_read_back() {
    assert_eq!(GATE.len(), 43);
    let link = JoinLink::new(HOST, 443, GATE, &code()).unwrap();
    let text = link.to_string();
    assert!(text.starts_with("https://meet.example.org/m/"), "{text}");
    assert!(text.ends_with(&format!("#{CODE}")), "the code must be the fragment: {text}");
    assert!(!text.contains(":443"), "the default port is left out: {text}");
    assert!(text.contains(GATE));
    let path_and_host = text.split('#').next().unwrap();
    assert!(!path_and_host.contains(CODE), "the code must not be in the part a browser sends: {text}");

    let back = JoinLink::parse(&text).unwrap();
    assert_eq!(back, link);
    assert_eq!(back.host(), HOST);
    assert_eq!(back.port(), 443);
    assert_eq!(back.gate(), GATE);
    assert_eq!(back.code(), &code());
}

#[test]
fn another_port_is_written_and_read() {
    let link = JoinLink::new(HOST, 8443, GATE, &code()).unwrap();
    let text = link.to_string();
    assert!(text.starts_with("https://meet.example.org:8443/m/"), "{text}");
    assert_eq!(JoinLink::parse(&text).unwrap().port(), 8443);
}

#[test]
fn a_pasted_link_is_forgiven_its_case_and_whitespace() {
    // Mail programs and people change case and add spaces and line ends; the scheme, the host and a Base32 code are
    // all case-insensitive. The gate is not: Base64url is case-sensitive.
    let pasted = format!("  HTTPS://Meet.Example.ORG/m/{GATE}#{}\r\n", CODE.to_lowercase());
    let link = JoinLink::parse(&pasted).unwrap();
    assert_eq!(link.host(), HOST);
    assert_eq!(link.code(), &code());
    assert_eq!(link.gate(), GATE);
}

#[test]
fn anything_else_is_refused() {
    let good = format!("https://{HOST}/m/{GATE}#{CODE}");
    assert!(JoinLink::parse(&good).is_ok());
    let refused = [
        format!("http://{HOST}/m/{GATE}#{CODE}"),
        format!("ftp://{HOST}/m/{GATE}#{CODE}"),
        format!("https://guest@{HOST}/m/{GATE}#{CODE}"),
        format!("https://{HOST}/m/{GATE}?next=1#{CODE}"),
        format!("https://{HOST}/m/{GATE}"),
        format!("https://{HOST}/m/{GATE}#"),
        format!("https://{HOST}/m/{GATE}/#{CODE}"),
        format!("https://{HOST}/m/{GATE}/extra#{CODE}"),
        format!("https://{HOST}/x/{GATE}#{CODE}"),
        format!("https://{HOST}/m/#{CODE}"),
        format!("https://{HOST}/m/{}#{CODE}", &GATE[1..]),
        format!("https://{HOST}/m/{GATE}A#{CODE}"),
        format!("https://{HOST}/m/{}+#{CODE}", &GATE[1..]),
        format!("https://{HOST}/m/{GATE}#{}", &CODE[1..]),
        format!("https://{HOST}/m/{GATE}#{CODE}A"),
        format!("https://{HOST}/m/{GATE}#{}1", &CODE[1..]),
        format!("https://{HOST}:0/m/{GATE}#{CODE}"),
        format!("https://{HOST}:99999/m/{GATE}#{CODE}"),
        format!("https://{HOST}:/m/{GATE}#{CODE}"),
        format!("https://{HOST}:+443/m/{GATE}#{CODE}"),
        format!("https:///m/{GATE}#{CODE}"),
        format!("https://meet example.org/m/{GATE}#{CODE}"),
        format!("https://meet.example.org\u{0}/m/{GATE}#{CODE}"),
        format!("https://{HOST}/m/{GATE}#{CODE}#{CODE}"),
        String::new(),
    ];
    for link in refused {
        assert!(JoinLink::parse(&link).is_err(), "{link:?} was accepted");
    }
}

#[test]
fn bad_parts_cannot_build_a_link() {
    assert!(JoinLink::new("", 443, GATE, &code()).is_err());
    assert!(JoinLink::new("meet example.org", 443, GATE, &code()).is_err());
    assert!(JoinLink::new("meet.example.org/evil", 443, GATE, &code()).is_err());
    assert!(JoinLink::new("user@example.org", 443, GATE, &code()).is_err());
    assert!(JoinLink::new(HOST, 0, GATE, &code()).is_err());
    assert!(JoinLink::new(HOST, 443, &GATE[1..], &code()).is_err());
    assert!(JoinLink::new(HOST, 443, &GATE.replace('-', "+"), &code()).is_err());
    assert!(JoinLink::new(HOST, 443, GATE, &GuestCode("ABC".to_owned())).is_err());
    assert!(JoinLink::new(HOST, 443, GATE, &GuestCode(CODE.to_lowercase())).is_err());
}

#[test]
fn a_link_never_shows_its_code_in_debug_output() {
    let link = JoinLink::new(HOST, 443, GATE, &code()).unwrap();
    let shown = format!("{link:?}");
    assert!(!shown.contains(CODE), "Debug showed the code: {shown}");
}
