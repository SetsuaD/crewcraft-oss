//! Functions of the browser that `web-sys` does not declare without a compiler flag of its own: the encoded transforms of
//! WebRTC. And whether this is the page or the program beside it.

use js_sys::{Array, ArrayBuffer, Function, Object, Promise, Reflect, Uint8Array};
use wasm_bindgen::{JsCast, JsValue};
use web_sys::{DedicatedWorkerGlobalScope, Worker};

pub fn beside_the_page() -> bool {
    js_sys::global().is_instance_of::<DedicatedWorkerGlobalScope>()
}

/// Leave word in the browser's console of something that went wrong, for whoever looks into it.
pub fn note(what: &str, error: &JsValue) {
    web_sys::console::warn_2(&what.into(), error);
}

pub fn get(of: &JsValue, name: &str) -> JsValue {
    Reflect::get(of, &name.into()).unwrap_or(JsValue::UNDEFINED)
}

pub fn set(of: &JsValue, name: &str, value: &JsValue) {
    // Fails only for something that takes no new values, which none of these are.
    let _ = Reflect::set(of, &name.into(), value);
}

/// An object with these values.
pub fn object(values: &[(&str, JsValue)]) -> Object {
    let object = Object::new();
    values.iter().for_each(|(name, value)| set(&object, name, value));
    object
}

/// Call a function of `of` that takes nothing and gives a promise. Nobody waits for it.
pub fn ask(of: &JsValue, name: &str) {
    let Ok(function) = get(of, name).dyn_into::<Function>() else { return };
    if let Ok(Ok(promise)) = function.call0(of).map(JsCast::dyn_into::<Promise>) {
        // What becomes of it shows in what arrives.
        wasm_bindgen_futures::spawn_local(async move {
            let _ = wasm_bindgen_futures::JsFuture::from(promise).await;
        });
    }
}

fn transform() -> Option<Function> {
    get(&js_sys::global(), "RTCRtpScriptTransform").dyn_into().ok()
}

/// Whether this browser can hand frames to a program of the page. Without that there is no encryption end to end, and
/// then there is no call (docs/plans/EXTERNAL-MEETINGS.md, decision D3).
pub fn can_encrypt() -> bool {
    transform().is_some()
}

/// Send what passes `of`, an `RTCRtpSender` or `RTCRtpReceiver`, through `worker`, which is told `options`.
pub fn pass_through(of: &JsValue, worker: &Worker, options: &JsValue) -> Result<(), JsValue> {
    let made = Reflect::construct(&transform().ok_or(JsValue::NULL)?, &Array::of2(worker, options))?;
    Reflect::set(of, &"transform".into(), &made).map(|_| ())
}

/// The bytes of an encoded frame.
pub fn data(frame: &JsValue) -> Vec<u8> {
    get(frame, "data").dyn_into::<ArrayBuffer>().map(|data| Uint8Array::new(&data).to_vec()).unwrap_or_default()
}

pub fn set_data(frame: &JsValue, bytes: &[u8]) {
    set(frame, "data", &Uint8Array::from(bytes).buffer());
}
