//! The program beside the page. The browser passes it every encoded frame on its way to the network or from it, and
//! `frames` encrypts or opens it. A frame that cannot be is dropped here: nothing goes out in the clear, and nothing is
//! played that nobody in the call sent.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use serde::{Deserialize, Serialize};
use wasm_bindgen::closure::Closure;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::{JsFuture, spawn_local};
use web_sys::{DedicatedWorkerGlobalScope, MessageEvent, ReadableStream, ReadableStreamDefaultReader, WritableStream, WritableStreamDefaultWriter};

use crate::frames::{Frames, Kind, Seen};
use crate::js;
use crate::visit::Keys;

/// What the page says.
#[derive(Serialize, Deserialize)]
pub enum Said {
    Use(Keys),
    /// This picture ends: its next frame is the word that there is no more of it.
    End(Kind),
    /// Look at the clock.
    Tick,
}

/// What the page is told.
#[derive(Serialize, Deserialize)]
pub enum Told {
    /// Frames may come.
    Ready,
    Ended(Kind),
    Seen(Seen),
    /// The voices of this section are now that person's.
    Hears {
        section: u32,
        person: String,
    },
}

/// What a stream of frames is, which the page says when it sets it up.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub enum Way {
    Out(Kind),
    Voice(u32),
    /// A section for pictures.
    Picture(u32),
}

#[derive(Default)]
struct State {
    frames: Frames,
    /// Whose voice came last, by section.
    voices: BTreeMap<u32, String>,
    ending: Vec<Kind>,
    /// The transformers of this person's pictures.
    pictures: Vec<(Kind, JsValue)>,
}

impl State {
    /// What goes on in place of a frame with these `bytes`, if anything does.
    fn turn(&mut self, way: Way, bytes: &[u8], transformer: &JsValue, scope: &DedicatedWorkerGlobalScope) -> Option<Vec<u8>> {
        match way {
            Way::Out(kind) => {
                let ends = self.ending.iter().position(|ending| *ending == kind);
                if let Some(at) = ends {
                    self.ending.swap_remove(at);
                    tell(scope, &Told::Ended(kind));
                }
                self.frames.seal(kind, if ends.is_some() { &[] } else { bytes })
            }
            Way::Voice(section) => {
                let (person, voice) = self.frames.hear(bytes)?;
                if self.voices.get(&section).is_none_or(|before| before != person) {
                    self.voices.insert(section, person.to_owned());
                    tell(scope, &Told::Hears { section, person: person.to_owned() });
                }
                Some(voice)
            }
            Way::Picture(section) => {
                let opened = self.frames.look(section, bytes, js_sys::Date::now());
                if opened.keyframe {
                    js::ask(transformer, "sendKeyFrameRequest");
                }
                opened.seen.into_iter().for_each(|seen| tell(scope, &Told::Seen(seen)));
                opened.frame
            }
        }
    }
}

pub fn start() {
    let Ok(scope) = js_sys::global().dyn_into::<DedicatedWorkerGlobalScope>() else { return };
    let state = Rc::new(RefCell::new(State::default()));

    let (of, told) = (state.clone(), scope.clone());
    let message = Closure::<dyn FnMut(MessageEvent)>::new(move |event: MessageEvent| {
        let Some(said) = event.data().as_string().and_then(|text| serde_json::from_str(&text).ok()) else { return };
        let mut state = of.borrow_mut();
        match said {
            Said::Use(keys) => {
                if state.frames.set(&keys) {
                    state.pictures.iter().for_each(|(_, of)| js::ask(of, "generateKeyFrame"));
                }
            }
            Said::End(kind) => state.ending.push(kind),
            Said::Tick => state.frames.over(js_sys::Date::now()).into_iter().for_each(|seen| tell(&told, &Told::Seen(seen))),
        }
    });
    scope.set_onmessage(Some(message.as_ref().unchecked_ref()));
    message.forget();

    let told = scope.clone();
    let transform = Closure::<dyn FnMut(JsValue)>::new(move |event: JsValue| {
        let transformer = js::get(&event, "transformer");
        let way = js::get(&transformer, "options").as_string().and_then(|text| serde_json::from_str(&text).ok());
        let (Some(way), Ok(from), Ok(to)) = (way, js::get(&transformer, "readable").dyn_into(), js::get(&transformer, "writable").dyn_into()) else {
            return;
        };
        if let Way::Out(kind @ (Kind::Camera | Kind::Screen)) = way {
            let mut state = state.borrow_mut();
            state.pictures.retain(|(other, _)| *other != kind);
            state.pictures.push((kind, transformer.clone()));
        }
        if let Way::Voice(section) = way {
            // A new connection's.
            state.borrow_mut().voices.remove(&section);
        }
        spawn_local(pass(state.clone(), told.clone(), transformer, way, from, to));
    });
    js::set(&scope, "onrtctransform", transform.as_ref());
    transform.forget();
    tell(&scope, &Told::Ready);
}

fn tell(scope: &DedicatedWorkerGlobalScope, told: &Told) {
    if let Ok(text) = serde_json::to_string(told) {
        // Fails only for what cannot be copied, which text can.
        let _ = scope.post_message(&text.into());
    }
}

/// Everything that goes one way through one section, until the connection ends.
async fn pass(
    state: Rc<RefCell<State>>,
    scope: DedicatedWorkerGlobalScope,
    transformer: JsValue,
    way: Way,
    from: ReadableStream,
    to: WritableStream,
) {
    let (Ok(from), Ok(to)) = (ReadableStreamDefaultReader::new(&from), WritableStreamDefaultWriter::new(&to)) else { return };
    while let Ok(next) = JsFuture::from(from.read()).await {
        if js::get(&next, "done").is_truthy() {
            break;
        }
        let frame = js::get(&next, "value");
        let made = state.borrow_mut().turn(way, &js::data(&frame), &transformer, &scope);
        if let Some(made) = made {
            js::set_data(&frame, &made);
            if JsFuture::from(to.write_with_chunk(&frame)).await.is_err() {
                break;
            }
        }
    }
}
