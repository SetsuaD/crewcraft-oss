//! What a guest's visit goes through, from the link to the end of the call: where it stands, what is asked of the guest
//! entrance next (docs/MEETINGS.md "Browser guest lobby"), and the keys of the call. Whoever calls it does what
//! [`Visit::on`] says and tells it what came of that.
//!
//! The code and the proof are held here and nowhere else, and go when the visit is over.

use std::collections::{BTreeMap, VecDeque};
use std::fmt;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use crewcraft_call_crypto::{CallCrypto, Send};
use crewcraft_proto::guest::GuestCode;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use zeroize::{Zeroize, Zeroizing};

/// Asked again after this, when the server could not be asked or had no time: a little longer each time.
const AGAIN_MS: u32 = 1_000;
const AGAIN_AT_MOST_MS: u32 = 15_000;
/// After "too many requests".
const LATER_MS: u32 = 5_000;
/// How often a meeting that is not open yet is looked at: it may open sooner than planned.
const SOON_MS: u64 = 60_000;
/// How often a goodbye is tried.
const GOODBYES: u32 = 4;

/// Where the visit stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// There is no code, or one that is good for nothing.
    NoCode,
    /// The meeting is being looked for.
    Looking,
    /// It is there, and guests may come later: `Meeting::opens`.
    Soon,
    /// It is there, and the guest may ask to be let in.
    Door,
    /// The guest is asking.
    Knocking,
    /// Until somebody lets them in.
    Waiting,
    /// They are in, and there is no call.
    Early,
    Call,
    Over(Ending),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ending {
    Left,
    Declined,
    Removed,
    /// The link does not work any more.
    Closed,
}

/// What stands in the way just now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trouble {
    /// No meeting for this code.
    BadCode,
    BadName,
    /// The server cannot be reached.
    Offline,
    /// It has too much to do.
    Busy,
    /// Nobody knows whether the guest's question arrived.
    Unclear,
    /// The call has as many people as it can take.
    Full,
    /// The media server cannot do anything with what this browser offers.
    NoMedia,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ask {
    Lookup,
    Knock,
    Events,
    Offer,
    Key,
    Seal,
    Leave,
}

/// Something to send to the server, after `after_ms`.
#[derive(Clone, PartialEq, Eq)]
pub struct Request {
    pub ask: Ask,
    pub body: String,
    /// For the `Authorization` header; empty before there is one.
    pub proof: String,
    pub after_ms: u32,
    /// How often it was sent before.
    tries: u32,
    /// The call and the connection it is about.
    call: Option<u64>,
    connection: u32,
}

impl Request {
    pub fn route(&self) -> &'static str {
        match self.ask {
            Ask::Lookup => "/v1/guest/lookup",
            Ask::Knock => "/v1/guest/knock",
            Ask::Events => "/v1/guest/events",
            Ask::Offer => "/v1/guest/offer",
            Ask::Key => "/v1/guest/key",
            Ask::Seal => "/v1/guest/seal",
            Ask::Leave => "/v1/guest/leave",
        }
    }
}

impl fmt::Debug for Request {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Request").field("ask", &self.ask).field("after_ms", &self.after_ms).finish_non_exhaustive()
    }
}

impl Drop for Request {
    fn drop(&mut self) {
        self.body.zeroize();
        self.proof.zeroize();
    }
}

/// The sender keys of a call, for whoever encrypts: base64, as they go to the worker.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Keys {
    pub mine: Option<(u64, String)>,
    /// By person, as the server names them to a guest.
    pub others: BTreeMap<String, BTreeMap<u64, String>>,
}

impl fmt::Debug for Keys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Keys").field("mine", &self.mine.as_ref().map(|(kid, _)| kid)).field("others", &self.others.len()).finish()
    }
}

pub enum Event {
    /// The page was opened with this after the `#`, or somebody typed it: a code, or a link with one.
    Code(String),
    Knock(String),
    /// Status 0 when no answer came.
    Answered {
        request: Request,
        status: u16,
        body: String,
    },
    /// This browser's WebRTC offer, for the connection that was asked for last.
    Offer(String),
    /// Sound and pictures go through, or no longer do.
    Connected,
    Lost,
    Leave,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Do {
    Send(Request),
    /// Make a new connection to the media server after so long and say what it offers. Any other ends.
    Connect(u32),
    /// The media server's answer to the offer.
    Accept(String),
    /// These keys instead of any before.
    Use(Keys),
    /// The call is over.
    Disconnect,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Meeting {
    pub title: String,
    pub host_name: String,
    /// While it is not open.
    pub opens: Option<Opens>,
}

/// When guests may come in, and how long that was from the answer: the clock here may be wrong.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Opens {
    pub at_ms: u64,
    in_ms: u64,
}

#[derive(Deserialize)]
struct Knocked {
    proof: String,
}

#[derive(Deserialize)]
struct Answer {
    answer: String,
}

#[derive(Deserialize)]
struct Told {
    cursor: String,
    state: String,
    me: String,
    call: Option<ToldCall>,
}

#[derive(Deserialize)]
struct ToldCall {
    id: u64,
    key: Option<String>,
    group: u8,
    people: Vec<Person>,
    keys: Vec<ToldKey>,
}

/// Somebody else in the call.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Person {
    pub id: String,
    pub name: String,
    key: String,
    /// In another small group than the guest: neither hears the other.
    pub apart: bool,
}

#[derive(Deserialize)]
struct ToldKey {
    from: String,
    kid: u64,
    sealed: String,
}

/// Everything there is to know of a visit.
#[derive(Default)]
pub struct Visit {
    stage: Option<Stage>,
    trouble: Option<Trouble>,
    code: Zeroizing<String>,
    proof: Zeroizing<String>,
    meeting: Option<Meeting>,
    cursor: String,
    crypto: Option<CallCrypto>,
    people: Vec<Person>,
    group: u8,
    /// The keys given out last.
    used: Keys,
    /// Keys for the server, one request after the other: it takes sealed ones only from somebody in the call, which they
    /// are with a key of their own. The first is on its way.
    posts: VecDeque<Request>,
    connected: bool,
    /// The connections there were: an answer for one before is of no use.
    connection: u32,
    /// There was a call, and it is over.
    had_call: bool,
    /// Connections that were lost since one worked.
    lost: u32,
}

/// The code in what somebody opened or pasted: a whole link, or the code alone, however it is spaced.
fn code_in(text: &str) -> Option<String> {
    let last = text.rsplit_once('#').map_or(text, |(_, last)| last);
    let code: String = last.chars().filter(|letter| !letter.is_whitespace() && *letter != '-').map(|letter| letter.to_ascii_uppercase()).collect();
    GuestCode(code.clone()).is_valid().then_some(code)
}

/// What the addresses of requests begin with, on a page at `path`: the gate of the link it was opened with.
pub fn behind(path: &str) -> &str {
    if path.starts_with("/m/") { path } else { "" }
}

fn key_of(text: &str) -> Option<[u8; 32]> {
    URL_SAFE_NO_PAD.decode(text).ok()?.try_into().ok()
}

fn wait_ms(tries: u32) -> u32 {
    AGAIN_MS.saturating_mul(1 << tries.min(8)).min(AGAIN_AT_MOST_MS)
}

impl Visit {
    pub fn stage(&self) -> Stage {
        self.stage.unwrap_or(Stage::NoCode)
    }

    pub fn trouble(&self) -> Option<Trouble> {
        self.trouble
    }

    pub fn meeting(&self) -> Option<&Meeting> {
        self.meeting.as_ref()
    }

    /// Who else is in the call.
    pub fn people(&self) -> &[Person] {
        &self.people
    }

    /// The small group the guest is in, 0 for none.
    pub fn group(&self) -> u8 {
        self.group
    }

    pub fn connected(&self) -> bool {
        self.connected
    }

    pub fn had_call(&self) -> bool {
        self.had_call
    }

    fn at(&mut self, stage: Stage, trouble: Option<Trouble>) {
        (self.stage, self.trouble) = (Some(stage), trouble);
    }

    fn request(&self, ask: Ask, body: &Value) -> Request {
        let call = self.crypto.as_ref().map(CallCrypto::call);
        Request { ask, body: body.to_string(), proof: self.proof.to_string(), after_ms: 0, tries: 0, call, connection: self.connection }
    }

    fn ask(&self, ask: Ask, body: &Value) -> Do {
        Do::Send(self.request(ask, body))
    }

    pub fn on(&mut self, event: Event) -> Vec<Do> {
        match event {
            Event::Code(text) => self.look(&text),
            Event::Knock(name) => self.knock(&name),
            Event::Answered { request, status, body } => self.answered(request, status, &body),
            Event::Offer(offer) if self.stage() == Stage::Call => vec![self.ask(Ask::Offer, &json!({ "offer": offer }))],
            Event::Connected if self.stage() == Stage::Call => {
                (self.connected, self.lost, self.trouble) = (true, 0, None);
                Vec::new()
            }
            Event::Lost if self.stage() == Stage::Call => {
                self.connected = false;
                self.lost += 1;
                self.connection += 1;
                vec![Do::Connect(wait_ms(self.lost - 1))]
            }
            Event::Offer(_) | Event::Connected | Event::Lost => Vec::new(),
            Event::Leave => self.leave(),
        }
    }

    fn look(&mut self, text: &str) -> Vec<Do> {
        if !matches!(self.stage(), Stage::NoCode | Stage::Over(_)) {
            return Vec::new();
        }
        *self = Self::default();
        let Some(code) = code_in(text) else {
            self.trouble = (!text.trim().is_empty()).then_some(Trouble::BadCode);
            return Vec::new();
        };
        self.code = code.into();
        self.at(Stage::Looking, None);
        vec![self.ask(Ask::Lookup, &json!({ "code": *self.code }))]
    }

    fn knock(&mut self, name: &str) -> Vec<Do> {
        if self.stage() != Stage::Door {
            return Vec::new();
        }
        self.at(Stage::Knocking, None);
        vec![self.ask(Ask::Knock, &json!({ "code": *self.code, "name": name.trim() }))]
    }

    fn leave(&mut self) -> Vec<Do> {
        if matches!(self.stage(), Stage::Over(_)) {
            return Vec::new();
        }
        let goodbye = (!self.proof.is_empty()).then(|| self.ask(Ask::Leave, &json!({})));
        let mut out = self.over(Ending::Left);
        out.extend(goodbye);
        out
    }

    /// The end of the visit: the code, the proof and the keys go.
    fn over(&mut self, ending: Ending) -> Vec<Do> {
        let had = self.crypto.is_some();
        let meeting = self.meeting.take();
        *self = Self { stage: Some(Stage::Over(ending)), meeting, ..Self::default() };
        if had { vec![Do::Disconnect, Do::Use(Keys::default())] } else { Vec::new() }
    }

    fn call_over(&mut self) -> Vec<Do> {
        self.people.clear();
        self.posts.clear();
        self.group = 0;
        (self.connected, self.lost) = (false, 0);
        if self.crypto.take().is_none() {
            return Vec::new();
        }
        self.had_call = true;
        self.used = Keys::default();
        vec![Do::Disconnect, Do::Use(Keys::default())]
    }

    /// `request` once more, later each time.
    fn again(mut request: Request, status: u16) -> Do {
        request.after_ms = if status == 429 { LATER_MS } else { wait_ms(request.tries) };
        request.tries += 1;
        Do::Send(request)
    }

    fn answered(&mut self, mut request: Request, status: u16, body: &str) -> Vec<Do> {
        let trouble = if status == 0 { Trouble::Offline } else { Trouble::Busy };
        // It is about a visit or a call that is over.
        let of_call = matches!(request.ask, Ask::Offer | Ask::Key | Ask::Seal);
        if request.ask != Ask::Leave
            && (matches!(self.stage(), Stage::Over(_) | Stage::NoCode) || of_call && request.call != self.crypto.as_ref().map(CallCrypto::call))
        {
            return Vec::new();
        }
        match (request.ask, status) {
            (Ask::Offer, 404) => Vec::new(),
            (Ask::Offer, _) if request.connection != self.connection => Vec::new(),
            (Ask::Lookup, 200) => {
                self.meeting = serde_json::from_str(body).ok();
                let Some(opens) = self.meeting.as_ref().and_then(|meeting| meeting.opens) else {
                    self.at(Stage::Door, None);
                    return Vec::new();
                };
                self.at(Stage::Soon, None);
                request.tries = 0;
                request.after_ms = u32::try_from(opens.in_ms.clamp(1_000, SOON_MS)).unwrap_or(LATER_MS);
                vec![Do::Send(request)]
            }
            (Ask::Lookup, 400 | 404) => {
                self.code.zeroize();
                self.at(Stage::NoCode, Some(Trouble::BadCode));
                Vec::new()
            }
            (Ask::Knock, 201) => {
                let Ok(Knocked { proof }) = serde_json::from_str(body) else {
                    self.at(Stage::Door, Some(Trouble::Unclear));
                    return Vec::new();
                };
                self.proof = proof.into();
                self.code.zeroize();
                self.at(Stage::Waiting, None);
                vec![self.ask(Ask::Events, &json!({ "cursor": "" }))]
            }
            // Asking twice would put them at the door twice: they decide.
            (Ask::Knock, status) => {
                let trouble = match status {
                    0 => Trouble::Unclear,
                    400 => Trouble::BadName,
                    404 => {
                        self.code.zeroize();
                        self.at(Stage::NoCode, Some(Trouble::BadCode));
                        return Vec::new();
                    }
                    _ => Trouble::Busy,
                };
                self.at(Stage::Door, Some(trouble));
                Vec::new()
            }
            (Ask::Events, 200) => match serde_json::from_str(body) {
                Ok(told) => self.told(told),
                Err(_) => vec![Self::again(request, 503)],
            },
            (Ask::Events, 404) => self.over(Ending::Closed),
            (Ask::Offer, 200) => serde_json::from_str(body).map(|Answer { answer }| Do::Accept(answer)).into_iter().collect(),
            (Ask::Offer, 400) => {
                self.trouble = Some(Trouble::NoMedia);
                Vec::new()
            }
            (Ask::Offer, 409) => {
                self.trouble = Some(Trouble::Full);
                vec![Self::again(request, 429)]
            }
            // With 404 the call or the guest is gone, which `events` tells.
            (Ask::Key | Ask::Seal, 204 | 400 | 404) => {
                self.posts.pop_front();
                self.posts.front().cloned().map(Do::Send).into_iter().collect()
            }
            (Ask::Leave, 0 | 429 | 503) if request.tries < GOODBYES => vec![Self::again(request, status)],
            (Ask::Leave, _) => Vec::new(),
            _ => {
                if !of_call {
                    self.trouble = Some(trouble);
                }
                // Asked for news without a cursor, the server answers at once: then the trouble is over.
                if request.ask == Ask::Events {
                    request.body = json!({ "cursor": "" }).to_string();
                }
                vec![Self::again(request, status)]
            }
        }
    }

    fn told(&mut self, told: Told) -> Vec<Do> {
        self.cursor = told.cursor;
        if matches!(self.trouble, Some(Trouble::Offline | Trouble::Busy)) {
            self.trouble = None;
        }
        let mut out = match (told.state.as_str(), told.call) {
            ("waiting", _) => {
                self.stage = Some(Stage::Waiting);
                Vec::new()
            }
            ("admitted", None) => {
                self.at(Stage::Early, None);
                self.call_over()
            }
            ("admitted", Some(call)) => self.in_call(&told.me, call),
            ("declined", _) => return self.over(Ending::Declined),
            _ => return self.over(Ending::Removed),
        };
        out.push(self.ask(Ask::Events, &json!({ "cursor": self.cursor })));
        out
    }

    fn in_call(&mut self, me: &str, call: ToldCall) -> Vec<Do> {
        let mut out = Vec::new();
        if self.crypto.as_ref().is_none_or(|crypto| crypto.call() != call.id) {
            out = self.call_over();
            // Without random numbers there are no keys. The next news tries again.
            let Ok(crypto) = CallCrypto::new(call.id, me) else { return out };
            self.crypto = Some(crypto);
            self.at(Stage::Call, None);
            out.push(Do::Connect(0));
        }
        self.stage = Some(Stage::Call);
        (self.people, self.group) = (call.people, call.group);
        let Some(crypto) = &mut self.crypto else { return out };
        let mut keys: BTreeMap<String, [u8; 32]> = self.people.iter().filter_map(|of| Some((of.id.clone(), key_of(&of.key)?))).collect();
        keys.extend(call.key.as_deref().and_then(key_of).map(|mine| (me.to_owned(), mine)));
        let boxes = call.keys.into_iter().filter_map(|of| Some(((of.from, of.kid), URL_SAFE_NO_PAD.decode(of.sealed).ok()?))).collect();
        let sends = crypto.step(&keys, &boxes).unwrap_or_default();
        let base = |key: &[u8]| URL_SAFE_NO_PAD.encode(key);
        let others = crypto.received().into_iter().map(|(person, keys)| (person, keys.iter().map(|(kid, key)| (*kid, base(key))).collect()));
        let now = Keys { mine: Some((crypto.sending_kid(), base(crypto.sender_key()))), others: others.collect() };
        let (mut sealed, mut posts) = (Vec::new(), Vec::new());
        for send in sends {
            match send {
                Send::Publish(key) => posts.push(self.request(Ask::Key, &json!({ "key": base(&key) }))),
                Send::Seal { to, kid, sealed: key } => sealed.push(json!({ "to": to, "kid": kid, "sealed": base(&key) })),
            }
        }
        if !sealed.is_empty() {
            posts.push(self.request(Ask::Seal, &json!({ "keys": sealed })));
        }
        if self.posts.is_empty() {
            out.extend(posts.first().cloned().map(Do::Send));
        }
        self.posts.extend(posts);
        if now != self.used {
            self.used = now.clone();
            out.push(Do::Use(now));
        }
        out
    }
}
