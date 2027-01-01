//! The page: everything that happens comes through one queue ([`Act`]) and is dealt with in turn; then the parts of
//! `page/index.html` are made to show how things stand.
//!
//! The code of the link is taken out of the address at once, so that it shows in no history and in no shared screen.

use std::cell::RefCell;
use std::rc::Rc;

use futures_channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use futures_util::StreamExt;
use futures_util::future::{Either, select};
use js_sys::Promise;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::{JsFuture, spawn_local};
use web_sys::{
    AnalyserNode, AudioContext, Document, Element, HtmlAudioElement, HtmlButtonElement, HtmlElement, HtmlInputElement, HtmlMediaElement,
    HtmlMeterElement, HtmlOptionElement, HtmlSelectElement, MediaDeviceInfo, MediaDeviceKind, MediaStreamAudioSourceNode, MediaStreamTrack,
    MessageEvent, RequestInit, Response, Window, Worker, WorkerOptions, WorkerType,
};

use crate::call::{Connection, capture, stream_of};
use crate::frames::{Kind, Seen};
use crate::js;
use crate::visit::{Ask, Do, Ending, Event, Request, Stage, Trouble, Visit, behind};
use crate::worker::{Said, Told};

/// From how loud somebody counts as speaking, and for how many ticks after.
const SPEAKING: u8 = 6;
const SPEAKING_TICKS: u32 = 4;
/// How often the clock is looked at, and how many of these make a second.
const TICK_MS: i32 = 200;
const TICKS: u32 = 5;
/// An answer that takes longer does not come: the server holds one for 25 seconds at most.
const ANSWER_MS: i32 = 40_000;
/// A picture that is turned off goes at the latest after this many ticks.
const ENDING_TICKS: u32 = 3;

/// Something that happened.
pub enum Act {
    Visit(Event),
    /// Of the connection with this number.
    Media(u32, Event),
    Connect(u32),
    Worker(Told),
    Press(Button),
    Got(Kind, Option<MediaStreamTrack>),
    /// A camera was unplugged, or the browser's own button ended a shared screen.
    Stopped(Kind),
    Choose(Kind),
    Devices(Vec<MediaDeviceInfo>),
    Tick,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Code,
    Knock,
    Mic,
    Camera,
    Screen,
    Leave,
}

/// Where whatever happens is put.
#[derive(Clone)]
pub struct Acts(UnboundedSender<Act>);

impl Acts {
    pub fn push(&self, act: Act) {
        // Fails only when the page is gone.
        let _ = self.0.unbounded_send(act);
    }

    /// Put `act` there each time `name` happens to `of`, which does nothing else then.
    fn on(&self, of: &web_sys::EventTarget, name: &str, act: impl Fn() -> Act + 'static) {
        let acts = self.clone();
        let heard = Closure::<dyn FnMut(web_sys::Event)>::new(move |event: web_sys::Event| {
            event.prevent_default();
            acts.push(act());
        });
        let _ = of.add_event_listener_with_callback(name, heard.as_ref().unchecked_ref());
        // For as long as the page is there.
        heard.forget();
    }
}

/// The parts of the page, by their ids.
struct Parts(Document);

impl Parts {
    fn get<T: JsCast>(&self, id: &str) -> Option<T> {
        self.0.get_element_by_id(id)?.dyn_into().ok()
    }

    /// Said again only when it changed: a screen reader reads some of these out.
    fn text(&self, id: &str, text: &str) {
        if let Some(part) = self.get::<Element>(id).filter(|part| part.text_content().as_deref() != Some(text)) {
            part.set_text_content(Some(text));
        }
    }

    fn show(&self, id: &str, shown: bool) {
        if let Some(part) = self.get::<HtmlElement>(id).filter(|part| part.hidden() == shown) {
            part.set_hidden(!shown);
        }
    }

    fn enable(&self, id: &str, enabled: bool) {
        if let Some(part) = self.get::<HtmlButtonElement>(id) {
            part.set_disabled(!enabled);
        }
    }

    fn value(&self, id: &str) -> String {
        self.get::<HtmlInputElement>(id)
            .map(|part| part.value())
            .or_else(|| self.get::<HtmlSelectElement>(id).map(|part| part.value()))
            .unwrap_or_default()
    }

    fn play(&self, id: &str, track: Option<&MediaStreamTrack>) {
        if let Some(part) = self.get::<HtmlMediaElement>(id) {
            part.set_src_object(track.and_then(stream_of).as_ref());
        }
    }
}

const SECTIONS: [&str; 7] = ["loading", "unsupported", "no-code", "door", "waiting", "call", "over"];

/// How loud a track is. What it listens to is kept with it: a browser may drop what nobody holds.
struct Level(AnalyserNode, MediaStreamAudioSourceNode);

impl Drop for Level {
    fn drop(&mut self) {
        // Fails only when it was not connected.
        let _ = self.1.disconnect();
    }
}

/// One section of the connection for others' voices.
struct Voice {
    level: Option<Level>,
    person: Option<String>,
    /// So many ticks more they count as speaking.
    speaks: u32,
}

struct Page {
    window: Window,
    parts: Parts,
    acts: Acts,
    visit: Visit,
    worker: Option<Worker>,
    /// What is to be told to the worker once it listens.
    early: Vec<Said>,
    ready: bool,
    connection: Option<Connection>,
    /// The number of the last connection asked for.
    connections: u32,
    microphone: Option<MediaStreamTrack>,
    muted: bool,
    camera: Option<MediaStreamTrack>,
    screen: Option<MediaStreamTrack>,
    /// Pictures that were turned off: they go when the others were told, or after so many ticks.
    ending: Vec<(Kind, MediaStreamTrack, u32)>,
    asking: Vec<Kind>,
    /// The browser gave none.
    refused: Option<Kind>,
    sound: Option<AudioContext>,
    /// How loud the microphone is.
    level: Option<Level>,
    voices: Vec<Voice>,
    tiles: Vec<Seen>,
    ticks: u32,
    section: &'static str,
}

/// Wait.
async fn sleep(window: &Window, millis: i32) {
    let promise = js_sys::Promise::new(&mut |done, _| {
        let _ = window.set_timeout_with_callback_and_timeout_and_arguments_0(&done, millis);
    });
    let _ = JsFuture::from(promise).await;
}

/// Send `request` now. A page that is closing gets no later.
fn ask(window: &Window, request: &Request) -> Promise {
    let init = RequestInit::new();
    init.set_method("POST");
    init.set_body(&JsValue::from_str(&request.body));
    let mut headers = vec![("Content-Type", "application/json".into())];
    if !request.proof.is_empty() {
        headers.push(("Authorization", format!("Bearer {}", request.proof).into()));
    }
    init.set_headers(&js::object(&headers));
    // A goodbye goes out although the page is closing.
    js::set(&init, "keepalive", &(request.ask == Ask::Leave).into());
    let path = window.location().pathname().unwrap_or_default();
    window.fetch_with_str_and_init(&format!("{}{}", behind(&path), request.route()), &init)
}

async fn answer(asked: Promise) -> Option<(u16, String)> {
    let response: Response = JsFuture::from(asked).await.ok()?.dyn_into().ok()?;
    let body = JsFuture::from(response.text().ok()?).await.ok()?.as_string()?;
    Some((response.status(), body))
}

/// The name a sentence begins with, for whom `kind` is of.
fn picture_of(name: &str, kind: Kind) -> String {
    if kind == Kind::Screen { format!("{name}: screen") } else { name.to_owned() }
}

fn thing(kind: Kind) -> &'static str {
    match kind {
        Kind::Voice => "microphone",
        Kind::Camera => "camera",
        Kind::Screen => "screen",
    }
}

impl Page {
    fn new(window: Window, document: Document, acts: Acts) -> Self {
        Self {
            window,
            parts: Parts(document),
            acts,
            visit: Visit::default(),
            worker: None,
            early: Vec::new(),
            ready: false,
            connection: None,
            connections: 0,
            microphone: None,
            muted: false,
            camera: None,
            screen: None,
            ending: Vec::new(),
            asking: Vec::new(),
            refused: None,
            sound: None,
            level: None,
            voices: Vec::new(),
            tiles: Vec::new(),
            ticks: 0,
            section: "loading",
        }
    }

    /// The program beside the page: this one, once more.
    fn start_worker(&mut self) {
        let about = WorkerOptions::new();
        about.set_type(WorkerType::Module);
        let Some(program) = self.parts.get::<Element>("app").and_then(|part| part.get_attribute("src")) else { return };
        let Ok(worker) = Worker::new_with_options(&program, &about) else { return };
        let acts = self.acts.clone();
        let heard = Closure::<dyn FnMut(MessageEvent)>::new(move |event: MessageEvent| {
            if let Some(told) = event.data().as_string().and_then(|text| serde_json::from_str(&text).ok()) {
                acts.push(Act::Worker(told));
            }
        });
        worker.set_onmessage(Some(heard.as_ref().unchecked_ref()));
        heard.forget();
        self.worker = Some(worker);
    }

    fn say(&mut self, said: Said) {
        if !self.ready {
            self.early.push(said);
        } else if let (Some(worker), Ok(text)) = (&self.worker, serde_json::to_string(&said)) {
            let _ = worker.post_message(&text.into());
        }
    }

    /// Look for a code in the address, and take it out.
    fn code(&self) -> Option<String> {
        let location = self.window.location();
        let code = location.hash().ok().filter(|hash| hash.len() > 1)?;
        let path = location.pathname().ok()?;
        let _ = self.window.history().ok()?.replace_state_with_url(&JsValue::NULL, "", Some(&path));
        Some(code)
    }

    fn listen(&self) {
        let (acts, parts) = (&self.acts, &self.parts);
        for (id, name, button) in [
            ("code-form", "submit", Button::Code),
            ("name-form", "submit", Button::Knock),
            ("door-mic", "click", Button::Mic),
            ("mic", "click", Button::Mic),
            ("door-camera", "click", Button::Camera),
            ("camera", "click", Button::Camera),
            ("screen", "click", Button::Screen),
            ("waiting-leave", "click", Button::Leave),
            ("leave", "click", Button::Leave),
        ] {
            if let Some(part) = parts.get::<HtmlElement>(id) {
                acts.on(&part, name, move || Act::Press(button));
            }
        }
        for (id, kind) in [("mic-choice", Kind::Voice), ("camera-choice", Kind::Camera)] {
            if let Some(part) = parts.get::<HtmlElement>(id) {
                acts.on(&part, "change", move || Act::Choose(kind));
            }
        }
        for choice in ["light", "auto", "dark"] {
            let Some(part) = parts.get::<HtmlInputElement>(&format!("theme-{choice}")) else { continue };
            let root = parts.0.document_element();
            let document = parts.0.clone();
            if root.as_ref().and_then(|root| root.get_attribute("data-theme")).as_deref() == Some(choice) {
                part.set_checked(true);
            }
            let chosen = Closure::<dyn FnMut()>::new(move || {
                if let Some(root) = &root {
                    // Auto follows the device, as a page without the word does.
                    let _ = if choice == "auto" { root.remove_attribute("data-theme") } else { root.set_attribute("data-theme", choice) };
                }
                // The server writes it into the page next time, so that it never shows in the other colours first.
                js::set(&document, "cookie", &format!("theme={choice}; Path=/; Max-Age=31536000; SameSite=Strict; Secure").into());
            });
            let _ = part.add_event_listener_with_callback("change", chosen.as_ref().unchecked_ref());
            chosen.forget();
        }
        let (window, back) = (self.window.clone(), self.window.clone());
        // Gone back to, the page would be as it was left: over, with nothing to say.
        let shown = Closure::<dyn FnMut(JsValue)>::new(move |event: JsValue| {
            if js::get(&event, "persisted").is_truthy() {
                let _ = back.location().reload();
            }
        });
        let _ = window.add_event_listener_with_callback("pageshow", shown.as_ref().unchecked_ref());
        shown.forget();
        let ticking = self.acts.clone();
        let tick = Closure::<dyn FnMut()>::new(move || ticking.push(Act::Tick));
        let _ = window.set_interval_with_callback_and_timeout_and_arguments_0(tick.as_ref().unchecked_ref(), TICK_MS);
        tick.forget();
    }

    fn visit(&mut self, event: Event) {
        let waited = self.visit.stage() == Stage::Waiting;
        for wanted in self.visit.on(event) {
            match wanted {
                Do::Send(request) => self.send(request),
                Do::Connect(after) => {
                    self.connection = None;
                    self.connections += 1;
                    let (window, acts, number) = (self.window.clone(), self.acts.clone(), self.connections);
                    spawn_local(async move {
                        sleep(&window, i32::try_from(after).unwrap_or(i32::MAX)).await;
                        acts.push(Act::Connect(number));
                    });
                }
                Do::Accept(answer) => {
                    if let Some(connection) = &self.connection {
                        connection.accept(&answer, &self.acts);
                    }
                }
                Do::Use(keys) => self.say(Said::Use(keys)),
                Do::Disconnect => {
                    self.connection = None;
                    self.connections += 1;
                    self.tiles.clear();
                    self.voices.clear();
                }
            }
        }
        if waited && matches!(self.visit.stage(), Stage::Early | Stage::Call) {
            self.chime();
        }
        if matches!(self.visit.stage(), Stage::Over(_)) {
            for track in [self.microphone.take(), self.camera.take(), self.screen.take()].into_iter().flatten() {
                track.stop();
            }
            self.ending.drain(..).for_each(|(_, track, _)| track.stop());
            self.level = None;
        }
    }

    fn send(&self, request: Request) {
        let (window, acts) = (self.window.clone(), self.acts.clone());
        let now = (request.after_ms == 0).then(|| ask(&window, &request));
        spawn_local(async move {
            let asked = match now {
                Some(asked) => asked,
                None => {
                    sleep(&window, i32::try_from(request.after_ms).unwrap_or(i32::MAX)).await;
                    ask(&window, &request)
                }
            };
            let answered = Box::pin(answer(asked));
            let (status, body) = match select(answered, Box::pin(sleep(&window, ANSWER_MS))).await {
                Either::Left((answered, _)) => answered.unwrap_or_default(),
                Either::Right(_) => Default::default(),
            };
            acts.push(Act::Visit(Event::Answered { request, status, body }));
        });
    }

    fn connect(&mut self, number: u32) {
        let Some(worker) = self.worker.as_ref().filter(|_| number == self.connections) else { return };
        if !self.ready {
            // It listens in a moment.
            let (window, acts) = (self.window.clone(), self.acts.clone());
            spawn_local(async move {
                sleep(&window, 50).await;
                acts.push(Act::Connect(number));
            });
            return;
        }
        let connection = match Connection::new(number, worker, &self.acts) {
            Ok(connection) => connection,
            Err(error) => {
                js::note("there is no connection", &error);
                return self.visit(Event::Lost);
            }
        };
        connection.send(Kind::Voice, self.microphone.as_ref());
        connection.send(Kind::Camera, self.camera.as_ref());
        connection.send(Kind::Screen, self.screen.as_ref());
        self.tiles.clear();
        let mut heard = Vec::new();
        // The others' voices. They play by themselves: this person pressed a button on the page.
        if let Some(voices) = self.parts.get::<Element>("voices") {
            voices.set_text_content(None);
            for track in connection.voices() {
                let Ok(player) = HtmlAudioElement::new() else { continue };
                player.set_autoplay(true);
                player.set_src_object(stream_of(&track).as_ref());
                let _ = voices.append_child(&player);
                let level = self.listen_to(&track);
                heard.push(Voice { level, person: None, speaks: 0 });
            }
        }
        self.voices = heard;
        self.connection = Some(connection);
    }

    fn sound(&mut self) -> Option<&AudioContext> {
        if self.sound.is_none() {
            self.sound = AudioContext::new().ok();
        }
        let sound = self.sound.as_ref()?;
        // Made while nobody pressed anything, it waits.
        js::ask(sound, "resume");
        Some(sound)
    }

    fn listen_to(&mut self, track: &MediaStreamTrack) -> Option<Level> {
        level_of(self.sound()?, track)
    }

    /// Two short notes: the guest was let in, and may be looking at something else.
    fn chime(&mut self) {
        let Some(sound) = self.sound() else { return };
        for (after, pitch) in [(0.0, 660.0), (0.18, 880.0)] {
            // Without it the page still says so.
            let _ = note(sound, sound.current_time() + after, pitch);
        }
    }

    /// Say in the list who speaks. Nothing of it is read out by itself.
    fn mark_speaking(&self) {
        if self.voices.is_empty() {
            return;
        }
        let Some(list) = self.parts.get::<Element>("people") else { return };
        let items = list.children();
        for (at, person) in self.visit.people().iter().enumerate() {
            let speaks = self.voices.iter().any(|voice| voice.speaks > 0 && voice.person.as_ref() == Some(&person.id));
            // The first is this person.
            if let Some(item) = u32::try_from(at + 1).ok().and_then(|at| items.item(at)) {
                let _ = item.toggle_attribute_with_force("data-speaking", speaks);
            }
        }
    }

    fn ask_for(&mut self, kind: Kind, device: Option<String>) {
        if self.asking.contains(&kind) {
            return;
        }
        self.asking.push(kind);
        self.refused = None;
        let acts = self.acts.clone();
        spawn_local(async move { acts.push(Act::Got(kind, capture(kind, device).await)) });
    }

    fn slot(&mut self, kind: Kind) -> &mut Option<MediaStreamTrack> {
        match kind {
            Kind::Voice => &mut self.microphone,
            Kind::Camera => &mut self.camera,
            Kind::Screen => &mut self.screen,
        }
    }

    fn got(&mut self, kind: Kind, track: Option<MediaStreamTrack>) {
        self.asking.retain(|other| *other != kind);
        let Some(track) = track else {
            // Whoever closes the window that asks which screen changed their mind.
            self.refused = (kind != Kind::Screen).then_some(kind);
            return;
        };
        if matches!(self.visit.stage(), Stage::Over(_)) {
            return track.stop();
        }
        self.acts.on(&track, "ended", move || Act::Stopped(kind));
        self.ending.retain(|(other, _, _)| *other != kind);
        if let Some(connection) = &self.connection {
            connection.send(kind, Some(&track));
        }
        if kind == Kind::Voice {
            track.set_enabled(!self.muted);
            self.level = self.listen_to(&track);
        }
        if let Some(before) = self.slot(kind).replace(track) {
            before.stop();
        }
        let (window, acts) = (self.window.clone(), self.acts.clone());
        spawn_local(async move {
            let Some(devices) = window.navigator().media_devices().ok().and_then(|devices| devices.enumerate_devices().ok()) else { return };
            let Ok(all) = JsFuture::from(devices).await else { return };
            acts.push(Act::Devices(js_sys::Array::from(&all).iter().filter_map(|one| one.dyn_into().ok()).collect()));
        });
    }

    /// Turn a picture off. The others are told first.
    fn end(&mut self, kind: Kind) {
        let Some(track) = self.slot(kind).take() else { return };
        if self.connection.is_some() && self.visit.connected() {
            self.say(Said::End(kind));
            self.ending.push((kind, track, ENDING_TICKS));
        } else {
            self.ended(kind, &track);
        }
    }

    fn ended(&self, kind: Kind, track: &MediaStreamTrack) {
        track.stop();
        if let Some(connection) = &self.connection {
            connection.send(kind, None);
        }
    }

    fn press(&mut self, button: Button) {
        match button {
            Button::Code => self.visit(Event::Code(self.parts.value("code"))),
            Button::Knock => self.visit(Event::Knock(self.parts.value("name"))),
            Button::Mic => match &self.microphone {
                Some(track) => {
                    self.muted = !self.muted;
                    track.set_enabled(!self.muted);
                }
                None => {
                    self.muted = false;
                    self.ask_for(Kind::Voice, None);
                }
            },
            Button::Camera if self.camera.is_some() => self.end(Kind::Camera),
            Button::Camera => self.ask_for(Kind::Camera, None),
            Button::Screen if self.screen.is_some() => self.end(Kind::Screen),
            Button::Screen => self.ask_for(Kind::Screen, None),
            Button::Leave => self.visit(Event::Leave),
        }
    }

    fn told(&mut self, told: Told) {
        match told {
            Told::Ready => {
                self.ready = true;
                std::mem::take(&mut self.early).into_iter().for_each(|said| self.say(said));
            }
            Told::Ended(kind) => {
                if let Some(at) = self.ending.iter().position(|(of, _, _)| *of == kind) {
                    let (_, track, _) = self.ending.remove(at);
                    self.ended(kind, &track);
                }
            }
            Told::Hears { section, person } => {
                if let Some(voice) = self.voices.get_mut(section as usize) {
                    voice.person = Some(person);
                }
            }
            Told::Seen(seen) => {
                let section_of = |seen: &Seen| match seen {
                    Seen::Shows { section, .. } | Seen::NoRoom { section, .. } | Seen::Gone { section } => *section,
                };
                let section = section_of(&seen);
                self.tiles.retain(|tile| section_of(tile) != section);
                if self.connection.is_some() && !matches!(seen, Seen::Gone { .. }) {
                    self.tiles.push(seen);
                }
            }
        }
    }

    fn tick(&mut self) {
        self.ticks = self.ticks.wrapping_add(1);
        if self.ticks.is_multiple_of(TICKS) && self.connection.is_some() {
            self.say(Said::Tick);
        }
        self.ending.iter_mut().for_each(|(_, _, left)| *left = left.saturating_sub(1));
        while let Some(at) = self.ending.iter().position(|(_, _, left)| *left == 0) {
            let (kind, track, _) = self.ending.remove(at);
            self.ended(kind, &track);
        }
        if let (Stage::Door, Some(level), Some(meter)) = (self.visit.stage(), &self.level, self.parts.get::<HtmlMeterElement>("level")) {
            // It falls slowly, so that a short sound is seen too.
            meter.set_value((f64::from(loudest(level)) / 64.0).min(1.0).max(meter.value() * 0.8));
        }
        for voice in &mut self.voices {
            let loud = voice.level.as_ref().is_some_and(|level| loudest(level) >= SPEAKING);
            voice.speaks = if loud { SPEAKING_TICKS } else { voice.speaks.saturating_sub(1) };
        }
        self.mark_speaking();
    }

    fn act(&mut self, act: Act) {
        match act {
            Act::Visit(event) => self.visit(event),
            Act::Media(number, event) if number == self.connections => self.visit(event),
            Act::Media(..) => {}
            Act::Connect(number) => self.connect(number),
            Act::Worker(told) => self.told(told),
            Act::Press(button) => self.press(button),
            Act::Got(kind, track) => self.got(kind, track),
            Act::Stopped(kind) => {
                if self.slot(kind).as_ref().is_some_and(|track| track.ready_state() == web_sys::MediaStreamTrackState::Ended) {
                    self.end(kind);
                }
            }
            Act::Choose(kind) => {
                let id = if kind == Kind::Voice { "mic-choice" } else { "camera-choice" };
                self.ask_for(kind, Some(self.parts.value(id)));
            }
            Act::Devices(devices) => self.devices(&devices),
            Act::Tick => return self.tick(),
        }
        self.draw();
    }

    /// Offer the microphones and cameras there are. The browser names them once one of them may be used.
    fn devices(&self, devices: &[MediaDeviceInfo]) {
        for (choice, label, kind, used) in [
            ("mic-choice", "mic-label", MediaDeviceKind::Audioinput, &self.microphone),
            ("camera-choice", "camera-label", MediaDeviceKind::Videoinput, &self.camera),
        ] {
            let of_kind: Vec<_> = devices.iter().filter(|device| device.kind() == kind && !device.label().is_empty()).collect();
            let Some(list) = self.parts.get::<HtmlSelectElement>(choice) else { continue };
            self.parts.show(choice, of_kind.len() > 1 && used.is_some());
            self.parts.show(label, of_kind.len() > 1 && used.is_some());
            list.set_text_content(None);
            for device in of_kind {
                let Ok(option) = HtmlOptionElement::new_with_text_and_value(&device.label(), &device.device_id()) else { continue };
                option.set_selected(used.as_ref().is_some_and(|track| track.label() == device.label()));
                let _ = list.append_child(&option);
            }
        }
    }

    fn draw(&mut self) {
        let stage = self.visit.stage();
        let section = match stage {
            Stage::NoCode => "no-code",
            Stage::Looking => "loading",
            Stage::Door | Stage::Knocking => "door",
            Stage::Soon | Stage::Waiting | Stage::Early => "waiting",
            Stage::Call => "call",
            Stage::Over(_) => "over",
        };
        self.words(stage);
        self.buttons();
        self.tiles();
        if section != self.section {
            self.section = section;
            SECTIONS.iter().for_each(|other| self.parts.show(other, *other == section));
            // Where the keyboard was is gone: it goes on at the top of what came.
            if let Ok(Some(heading)) = self.parts.0.query_selector(&format!("#{section} h1[tabindex]"))
                && let Ok(heading) = heading.dyn_into::<HtmlElement>()
            {
                let _ = heading.focus();
            }
        }
        // The camera is seen at the door and in the call.
        let own = self.camera.as_ref();
        for (id, here) in [("preview", section == "door"), ("own-picture", section == "call")] {
            let shown = own.filter(|_| here);
            let playing = self.parts.get::<HtmlMediaElement>(id).and_then(|part| part.src_object());
            let same = match (&playing, shown) {
                (Some(playing), Some(track)) => playing.get_track_by_id(&track.id()).is_some(),
                (None, None) => true,
                _ => false,
            };
            if !same {
                self.parts.play(id, shown);
            }
        }
        self.parts.show("preview", own.is_some());
        self.parts.show("preview-off", own.is_none());
        self.parts.show("own", own.is_some());
    }

    /// A time as the guest's own computer shows it, in English like the rest of the page.
    fn date(&self, ms: u64) -> String {
        let own = self.window.navigator().language().filter(|language| language.starts_with("en"));
        let parts =
            [("weekday", "long"), ("day", "numeric"), ("month", "long"), ("hour", "numeric"), ("minute", "2-digit"), ("timeZoneName", "short")];
        let style = js::object(&parts.map(|(part, how)| (part, how.into())));
        let date = js_sys::Date::new(&JsValue::from_f64(ms as f64));
        String::from(date.to_locale_string(own.as_deref().unwrap_or("en-GB"), &style))
    }

    fn words(&self, stage: Stage) {
        let (title, host) = self.visit.meeting().map(|of| (of.title.as_str(), of.host_name.as_str())).unwrap_or_default();
        self.parts.text("meeting", if title.is_empty() { "Meeting" } else { title });
        let host = if host.is_empty() { "The host" } else { host };
        // Who looks at another tab reads there how it stands.
        let tab = match stage {
            Stage::NoCode | Stage::Looking => "Join a meeting".to_owned(),
            Stage::Soon => format!("Not open yet: {title}"),
            Stage::Door | Stage::Knocking => format!("Join {title}"),
            Stage::Waiting => format!("Waiting: {title}"),
            Stage::Early if self.visit.had_call() => format!("The call is over: {title}"),
            Stage::Early => format!("You are in: {title}"),
            Stage::Call => format!("In the call: {title}"),
            Stage::Over(_) => format!("Over: {title}"),
        };
        if self.parts.0.title() != tab {
            self.parts.0.set_title(&tab);
        }
        match stage {
            Stage::Door | Stage::Knocking => {
                self.parts.text("door-title", &format!("Join {title}"));
                self.parts.text("door-host", &format!("{host} invited you."));
            }
            Stage::Soon => {
                let opens = self.visit.meeting().and_then(|meeting| meeting.opens);
                let when = opens.map(|opens| self.date(opens.at_ms)).unwrap_or_default();
                self.parts.text("waiting-title", "The meeting is not open yet");
                self.parts
                    .text("waiting-text", &format!("{host} invited you to {title}. You can join from {when}. This page goes on by itself then."));
            }
            Stage::Waiting => {
                self.parts.text("waiting-title", "Waiting to be let in");
                self.parts.text("waiting-text", &format!("{host} was told that you are here. This page goes on by itself."));
            }
            Stage::Early if self.visit.had_call() => {
                self.parts.text("waiting-title", "The call is over");
                self.parts.text("waiting-text", "If it starts again, you are in it. Otherwise you can leave.");
            }
            Stage::Early => {
                self.parts.text("waiting-title", "You are in, and the call has not started");
                self.parts.text(
                    "waiting-text",
                    &format!("This page goes on by itself when {} starts it.", if host == "The host" { "the host" } else { host }),
                );
            }
            Stage::Over(ending) => {
                let (title, text) = match ending {
                    Ending::Left => ("You left the meeting", "To come back, open your invitation link again."),
                    Ending::Declined => ("You were not let in", "Ask whoever invited you if you think this is a mistake."),
                    Ending::Removed => ("You were taken out of the meeting", "Ask whoever invited you if you think this is a mistake."),
                    Ending::Closed => {
                        ("This meeting is closed", "The invitation link does not work any more. Ask whoever invited you for a new one.")
                    }
                };
                self.parts.text("over-title", title);
                self.parts.text("over-text", text);
            }
            Stage::NoCode | Stage::Looking | Stage::Call => {}
        }
        let split = match self.visit.group() {
            0 if self.visit.people().iter().any(|person| person.apart) => {
                " It is split into small groups, and you wait outside them. You are in again when everybody comes back.".to_owned()
            }
            0 => String::new(),
            group => format!(" You are in small group {group}: only the people in it hear and see you."),
        };
        let status = match stage {
            Stage::Knocking => "Asking…",
            Stage::Call if !self.visit.connected() => "Connecting…",
            Stage::Call if self.screen.is_some() => &format!("You are in the call. The others see your screen.{split}"),
            Stage::Call => &format!("You are in the call.{split}"),
            _ => "",
        };
        self.parts.text("status", status);
        let trouble = match self.visit.trouble() {
            Some(Trouble::BadCode) => "There is no open meeting for this link or code. Check it, or ask whoever invited you for a new one.",
            Some(Trouble::BadName) => "Please write your name with 1 to 60 letters.",
            Some(Trouble::Offline) => "The meeting cannot be reached. Trying again…",
            Some(Trouble::Busy) if stage == Stage::Door => "That did not work. Wait a moment, then ask again.",
            Some(Trouble::Busy) => "The meeting has too much to do. Trying again…",
            Some(Trouble::Unclear) => "It is not certain that your question arrived. If nothing happens, ask again.",
            Some(Trouble::Full) => "The call is full. You come in when somebody leaves.",
            Some(Trouble::NoMedia) => "This browser's sound and pictures do not work with this meeting. Try another browser.",
            None => match self.refused {
                Some(Kind::Voice) => "The browser gave no microphone. Allow it for this page, or check that one is plugged in.",
                Some(_) => "The browser gave no camera. Allow it for this page, or check that one is plugged in.",
                None => "",
            },
        };
        self.parts.text("trouble", trouble);
        let people = self.visit.people();
        if let Some(list) = self.parts.get::<Element>("people") {
            let called =
                |person: &crate::visit::Person| if person.apart { format!("{} (in another group)", person.name) } else { person.name.clone() };
            let now: Vec<String> = std::iter::once("You".to_owned()).chain(people.iter().map(called)).collect();
            let children = list.children();
            let before: Vec<String> = (0..children.length()).filter_map(|at| children.item(at)?.text_content()).collect();
            if before != now {
                list.set_text_content(None);
                for name in now {
                    if let Ok(item) = self.parts.0.create_element("li") {
                        item.set_text_content(Some(&name));
                        let _ = list.append_child(&item);
                    }
                }
            }
        }
    }

    fn buttons(&self) {
        let microphone = match (&self.microphone, self.muted) {
            (None, _) => "Turn on microphone",
            (Some(_), true) => "Unmute",
            (Some(_), false) => "Mute",
        };
        let camera = if self.camera.is_some() { "Turn off camera" } else { "Turn on camera" };
        for (id, text, kind) in [
            ("door-mic", microphone, Kind::Voice),
            ("mic", microphone, Kind::Voice),
            ("door-camera", camera, Kind::Camera),
            ("camera", camera, Kind::Camera),
            ("screen", if self.screen.is_some() { "Stop sharing" } else { "Share screen" }, Kind::Screen),
        ] {
            let asking = self.asking.contains(&kind).then(|| format!("Asking for your {}…", thing(kind)));
            self.parts.text(id, asking.as_deref().unwrap_or(text));
        }
        self.parts.show("level", self.microphone.is_some());
        self.parts.show("level-label", self.microphone.is_some());
        self.parts.show("screen", js::get(&js::get(&self.window.navigator(), "mediaDevices"), "getDisplayMedia").is_function());
        self.parts.show("waiting-leave", self.visit.stage() != Stage::Soon);
        self.parts.enable("knock", self.visit.stage() == Stage::Door);
    }

    /// One tile for each picture somebody shows. Those that stay are left alone: a new element would begin black.
    fn tiles(&self) {
        let Some(place) = self.parts.get::<Element>("tiles") else { return };
        let mut wanted = Vec::new();
        for tile in &self.tiles {
            let (Seen::Shows { section, person, kind } | Seen::NoRoom { section, person, kind }) = tile else { continue };
            let Some(name) = self.visit.people().iter().find(|of| of.id == *person).map(|of| picture_of(&of.name, *kind)) else { continue };
            let no_room = matches!(tile, Seen::NoRoom { .. });
            wanted.push((format!("tile-{section}-{}-{}{person}", thing(*kind), u8::from(no_room)), *section, *kind, name, no_room));
        }
        let children = place.children();
        for child in (0..children.length()).rev().filter_map(|at| children.item(at)) {
            if child.id().starts_with("tile-") && !wanted.iter().any(|(id, ..)| *id == child.id()) {
                child.remove();
            }
        }
        for (id, section, kind, name, no_room) in &wanted {
            if self.parts.get::<Element>(id).is_some() {
                continue;
            }
            let make = |what: &str| self.parts.0.create_element(what);
            let (Ok(tile), Ok(caption)) = (make("figure"), make("figcaption")) else { continue };
            tile.set_id(id);
            let class = match (kind, no_room) {
                (Kind::Screen, false) => "tile screen",
                (_, true) => "tile no-room",
                _ => "tile",
            };
            tile.set_class_name(class);
            caption.set_text_content(Some(name));
            if *no_room {
                if let Ok(text) = make("p") {
                    text.set_text_content(Some("Your connection is too slow for this picture. It comes when there is room."));
                    let _ = tile.append_child(&text);
                }
            } else if let (Some(track), Ok(Ok(picture))) = (
                self.connection.as_ref().and_then(|connection| connection.picture(*section)),
                make("video").map(JsCast::dyn_into::<web_sys::HtmlVideoElement>),
            ) {
                picture.set_autoplay(true);
                picture.set_muted(true);
                let _ = picture.set_attribute("playsinline", "");
                let _ = picture.set_attribute("aria-label", name);
                picture.set_src_object(stream_of(&track).as_ref());
                let _ = tile.append_child(&picture);
            }
            let _ = tile.append_child(&caption);
            // A shared screen comes first.
            let _ = if *kind == Kind::Screen { place.prepend_with_node_1(&tile) } else { place.append_with_node_1(&tile) };
        }
        self.parts.show("nobody", wanted.is_empty() && self.camera.is_none());
    }
}

/// How much of a sound is looked at: a fifth of a second or so, what was said since it was looked at before.
const WAVE: u32 = 8192;

/// The loudest of what came last, of 128.
fn loudest(Level(level, _): &Level) -> u8 {
    let mut wave = [128_u8; WAVE as usize];
    level.get_byte_time_domain_data(&mut wave);
    wave.iter().map(|at| at.abs_diff(128)).max().unwrap_or_default()
}

fn note(sound: &AudioContext, at: f64, pitch: f32) -> Result<(), JsValue> {
    let (tone, volume) = (sound.create_oscillator()?, sound.create_gain()?);
    tone.frequency().set_value(pitch);
    volume.gain().set_value(0.1);
    volume.gain().linear_ramp_to_value_at_time(0.0, at + 0.3)?;
    tone.connect_with_audio_node(&volume)?;
    volume.connect_with_audio_node(&sound.destination())?;
    tone.start_with_when(at)?;
    tone.stop_with_when(at + 0.3)
}

fn level_of(context: &AudioContext, track: &MediaStreamTrack) -> Option<Level> {
    let analyser = context.create_analyser().ok()?;
    analyser.set_fft_size(WAVE);
    let source = context.create_media_stream_source(&stream_of(track)?).ok()?;
    source.connect_with_audio_node(&analyser).ok()?;
    Some(Level(analyser, source))
}

async fn run(page: Rc<RefCell<Page>>, mut acts: UnboundedReceiver<Act>) {
    while let Some(act) = acts.next().await {
        page.borrow_mut().act(act);
    }
}

/// Say goodbye when the page closes, within the event: nothing of it runs afterwards.
fn leave_on_close(page: &Rc<RefCell<Page>>) {
    let (window, page) = (page.borrow().window.clone(), page.clone());
    // Firefox 153 breaks off the first program that hears this event, and lets the next one run.
    let first = Closure::<dyn FnMut()>::new(|| {});
    let leave = Closure::<dyn FnMut()>::new(move || {
        if let Ok(mut page) = page.try_borrow_mut() {
            page.act(Act::Press(Button::Leave));
        }
    });
    for heard in [first, leave] {
        // Fails for no event that there is.
        let _ = window.add_event_listener_with_callback("pagehide", heard.as_ref().unchecked_ref());
        heard.forget();
    }
}

pub fn start() {
    let Some((window, document)) = web_sys::window().and_then(|window| Some((window.clone(), window.document()?))) else { return };
    let (put, take) = unbounded();
    let mut page = Page::new(window, document, Acts(put));
    let code = page.code();
    page.listen();
    if !js::can_encrypt() || page.window.navigator().media_devices().is_err() {
        SECTIONS.iter().for_each(|section| page.parts.show(section, *section == "unsupported"));
        return;
    }
    page.start_worker();
    page.acts.push(Act::Visit(Event::Code(code.unwrap_or_default())));
    let page = Rc::new(RefCell::new(page));
    leave_on_close(&page);
    spawn_local(run(page, take));
}
