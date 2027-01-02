//! The app's handles on the Java side: the JVM (for the Android Keystore, T403) and the activity that started it
//! (for the link it was opened with, T405). android-activity records the JVM in `ndk-context` (whose "context" is the
//! Application, not the activity) and hands out the activity through `AndroidApp::activity_as_ptr`; turning those
//! raw pointers into `jni` handles is the crate's unsafe code besides `android_main` itself.
//!
//! Owns: those two conversions, reading the launch intent's data, reading what Android covers of the window (T408),
//! leaving the app with the back button (T411), opening a page in the browser (T414a), and seeing that the activity is destroyed and ending the process then
//! (T409). Called by: `keystore`, `shell`, `files`, `sound`. Calls: the
//! JVM through the `jni` crate.

#[cfg(not(feature = "selftest"))]
use std::ffi::c_void;

use jni::JavaVM;
#[cfg(not(feature = "selftest"))]
use jni::objects::{JObject, JString};
#[cfg(not(feature = "selftest"))]
use jni::{Env, jni_sig, jni_str};
#[cfg(not(feature = "selftest"))]
use winit::platform::android::activity::AndroidApp;

/// The process's JVM, or `None` if android-activity recorded none.
#[expect(unsafe_code, reason = "the JVM pointer comes from ndk-context, which android-activity sets before android_main runs")]
pub fn java_vm() -> Option<JavaVM> {
    let vm = ndk_context::android_context().vm();
    if vm.is_null() {
        return None;
    }
    // SAFETY: `vm` is the process's `JavaVM*`, valid for the life of the process; android-activity recorded it in
    // ndk-context when the activity was created, before calling `android_main`.
    Some(unsafe { JavaVM::from_raw(vm.cast()) })
}

/// `activity` (from `AndroidApp::activity_as_ptr`) as a handle in `env`, or `None` if it is null. The self-test build
/// does not read the launch link, so it leaves this out.
#[cfg(not(feature = "selftest"))]
#[expect(unsafe_code, reason = "the activity reference comes from android-activity's AndroidApp::activity_as_ptr")]
pub fn activity<'local>(env: &Env<'local>, activity: *mut c_void) -> Option<JObject<'local>> {
    if activity.is_null() {
        return None;
    }
    // SAFETY: `activity` is the JNI global reference to the running `NativeActivity` that android-activity holds for
    // the life of the activity (`ANativeActivity::clazz`). A `JObject` made from it is not deleted when dropped.
    Some(unsafe { JObject::from_raw(env, activity.cast()) })
}

/// Run `ask` with the activity. The log names the step and a JNI failure or a Java exception class, never a file.
#[cfg(not(feature = "selftest"))]
pub fn with_activity<T>(app: &AndroidApp, step: &str, ask: impl FnOnce(&mut Env<'_>, &JObject<'_>) -> jni::errors::Result<Option<T>>) -> Option<T> {
    let vm = java_vm()?;
    let done = vm.attach_current_thread(|env| -> jni::errors::Result<Option<T>> {
        let Some(activity) = activity(env, app.activity_as_ptr()) else { return Ok(None) };
        ask(env, &activity)
    });
    done.unwrap_or_else(|error| {
        log::warn!("CrewCraft could not {step}: {error}");
        None
    })
}

/// What Android covers of the activity's window: the insets of `getWindow().getDecorView().getRootWindowInsets()`.
/// `None` before the window is attached. The `getSystemWindowInset` calls are the one set that every version since
/// Android 10 has. They count the bars and, in a window that resizes for the keyboard (which `NativeActivity` asks
/// for), the keyboard; from Android 11 also a camera cutout (before that Android keeps the window clear of one).
#[cfg(not(feature = "selftest"))]
pub fn covered(vm: &JavaVM, activity_ptr: *mut c_void) -> Option<crate::Covered> {
    let read = vm.attach_current_thread(|env| -> jni::errors::Result<Option<crate::Covered>> {
        let Some(activity) = activity(env, activity_ptr) else { return Ok(None) };
        let window = env.call_method(&activity, jni_str!("getWindow"), jni_sig!("()Landroid/view/Window;"), &[])?.l()?;
        let view = env.call_method(&window, jni_str!("getDecorView"), jni_sig!("()Landroid/view/View;"), &[])?.l()?;
        let insets = env.call_method(&view, jni_str!("getRootWindowInsets"), jni_sig!("()Landroid/view/WindowInsets;"), &[])?.l()?;
        if insets.is_null() {
            return Ok(None);
        }
        Ok(Some(crate::Covered {
            top: env.call_method(&insets, jni_str!("getSystemWindowInsetTop"), jni_sig!("()I"), &[])?.i()?,
            left: env.call_method(&insets, jni_str!("getSystemWindowInsetLeft"), jni_sig!("()I"), &[])?.i()?,
            right: env.call_method(&insets, jni_str!("getSystemWindowInsetRight"), jni_sig!("()I"), &[])?.i()?,
            bottom: env.call_method(&insets, jni_str!("getSystemWindowInsetBottom"), jni_sig!("()I"), &[])?.i()?,
        }))
    });
    // Asked before every frame, so a failure is not logged each time; the layout then uses the whole window.
    read.unwrap_or(None)
}

/// How far the phone is turned, clockwise and in degrees, as far as its screen turns with it: `Display.getRotation()`
/// counts quarter turns of the picture, which go the other way.
#[cfg(not(feature = "selftest"))]
pub fn turned(app: &AndroidApp) -> Option<u32> {
    let quarters = with_activity(app, "see how the phone is turned", |env, activity| {
        let windows = env.call_method(activity, jni_str!("getWindowManager"), jni_sig!("()Landroid/view/WindowManager;"), &[])?.l()?;
        let display = env.call_method(&windows, jni_str!("getDefaultDisplay"), jni_sig!("()Landroid/view/Display;"), &[])?.l()?;
        env.call_method(&display, jni_str!("getRotation"), jni_sig!("()I"), &[])?.i().map(Some)
    })?;
    Some(360 - 90 * u32::try_from(quarters.rem_euclid(4)).ok()?)
}

/// The Android version in which a person can choose the contrast of colors.
#[cfg(not(feature = "selftest"))]
const CONTRAST_SDK: i32 = 34;

/// What the phone is set to, as far as the window follows it.
#[cfg(not(feature = "selftest"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    /// Dark colors.
    pub night: bool,
    /// The size of text (`fontScale`), the contrast and the animations.
    pub device: crewcraft::ios::Device,
}

/// The phone's settings (`getResources().getConfiguration()`). `AndroidApp::config` says only what they were when the app
/// started: it reads the activity's first assets, which Android replaces when a setting changes.
#[cfg(not(feature = "selftest"))]
pub fn settings(app: &AndroidApp) -> Option<Settings> {
    const NIGHT_MASK: i32 = 0x30;
    const NIGHT_YES: i32 = 0x20;
    with_activity(app, "read the phone's settings", |env, activity| {
        let resources = env.call_method(activity, jni_str!("getResources"), jni_sig!("()Landroid/content/res/Resources;"), &[])?.l()?;
        let set = env.call_method(&resources, jni_str!("getConfiguration"), jni_sig!("()Landroid/content/res/Configuration;"), &[])?.l()?;
        let night = env.get_field(&set, jni_str!("uiMode"), jni_sig!("I"))?.i()? & NIGHT_MASK == NIGHT_YES;
        let scale = env.get_field(&set, jni_str!("fontScale"), jni_sig!("F"))?.f()?;
        // Whether Android moves anything: "Remove animations" says no.
        let moves =
            env.call_static_method(jni_str!("android/animation/ValueAnimator"), jni_str!("areAnimatorsEnabled"), jni_sig!("()Z"), &[])?.z()?;
        let high_contrast = AndroidApp::sdk_version() >= CONTRAST_SDK && {
            let name = env.new_string("uimode")?;
            let look = env
                .call_method(activity, jni_str!("getSystemService"), jni_sig!("(Ljava/lang/String;)Ljava/lang/Object;"), &[(&name).into()])?
                .l()?;
            // 0 is the usual contrast, 0.5 medium and 1 high.
            env.call_method(&look, jni_str!("getContrast"), jni_sig!("()F"), &[])?.f()? > 0.75
        };
        let text_size = Some((scale * 100.0).round() as u16);
        let device = crewcraft::ios::Device { text_size, high_contrast, less_motion: !moves };
        Ok(Some(Settings { night, device }))
    })
}

/// Have the icons in the status and navigation bars drawn for dark colors behind them, or for light ones; whether Android
/// was asked. `View.setSystemUiVisibility` is the one way that every version since Android 10 has. It belongs to Android's
/// main thread, so the activity does it there: its `run` (xtask/src/dex.rs) sets what its field `bars` holds.
#[cfg(not(feature = "selftest"))]
pub fn set_bars(app: &AndroidApp, dark: bool) -> bool {
    const LIGHT_STATUS_BAR: i32 = 0x2000;
    const LIGHT_NAVIGATION_BAR: i32 = 0x10;
    let flags = if dark { 0 } else { LIGHT_STATUS_BAR | LIGHT_NAVIGATION_BAR };
    let asked = with_activity(app, "set the colors of Android's bars", |env, activity| {
        env.set_field(activity, jni_str!("bars"), jni_sig!("I"), flags.into())?;
        env.call_method(activity, jni_str!("runOnUiThread"), jni_sig!("(Ljava/lang/Runnable;)V"), &[activity.into()])?.v().map(Some)
    });
    asked.is_some()
}

/// Put the app behind whatever was used before it, as Android does for the back button on an app's first screen
/// (`Activity.moveTaskToBack`). It keeps running.
#[cfg(not(feature = "selftest"))]
pub fn leave(vm: &JavaVM, activity_ptr: *mut c_void) {
    let left = vm.attach_current_thread(|env| -> jni::errors::Result<()> {
        let Some(activity) = activity(env, activity_ptr) else { return Ok(()) };
        env.call_method(&activity, jni_str!("moveTaskToBack"), jni_sig!("(Z)Z"), &[true.into()])?;
        Ok(())
    });
    if let Err(error) = left {
        log::warn!("CrewCraft could not go to the background: {error}");
    }
}

/// Open `url` in the phone's browser (`ACTION_VIEW`), over the app (T414a). Callable from any thread. Never logged:
/// a sign-in page's address holds that sign-in's state.
#[cfg(not(feature = "selftest"))]
pub fn open_page(vm: &JavaVM, activity_ptr: *mut c_void, url: &str) -> std::io::Result<()> {
    let opened = vm.attach_current_thread(|env| -> jni::errors::Result<bool> {
        let Some(activity) = activity(env, activity_ptr) else { return Ok(false) };
        let address = env.new_string(url)?;
        let class = env.find_class(jni_str!("android/net/Uri"))?;
        let page = env.call_static_method(&class, jni_str!("parse"), jni_sig!("(Ljava/lang/String;)Landroid/net/Uri;"), &[(&address).into()])?.l()?;
        let view = env.new_string("android.intent.action.VIEW")?;
        let signature = jni_sig!("(Ljava/lang/String;Landroid/net/Uri;)V");
        let intent = env.new_object(jni_str!("android/content/Intent"), signature, &[(&view).into(), (&page).into()])?;
        env.call_method(&activity, jni_str!("startActivity"), jni_sig!("(Landroid/content/Intent;)V"), &[(&intent).into()])?.v()?;
        Ok(true)
    });
    match opened {
        Ok(true) => Ok(()),
        Ok(false) => Err(std::io::Error::other("the app has no window to open a page from")),
        // No browser, for example. The error names a JNI failure or a Java exception class.
        Err(error) => {
            log::warn!("CrewCraft could not open a page in the browser: {error}");
            Err(std::io::Error::other("Android could not open the page"))
        }
    }
}

/// Whether Android is destroying, or has destroyed, the activity (`Activity.isDestroyed`, true from just before its
/// `onDestroy` runs).
#[cfg(not(feature = "selftest"))]
pub fn destroyed(vm: &JavaVM, activity_ptr: *mut c_void) -> bool {
    let read = vm.attach_current_thread(|env| -> jni::errors::Result<bool> {
        let Some(activity) = activity(env, activity_ptr) else { return Ok(false) };
        env.call_method(&activity, jni_str!("isDestroyed"), jni_sig!("()Z"), &[])?.z()
    });
    read.unwrap_or(false)
}

/// Opens the app again if Android is destroying the activity only to start a new one in its place
/// (`isChangingConfigurations`). Call it right before [`end_process`]: Android does not bring back an activity whose
/// process ends while it is in use. The new one starts without the link the old one may have been opened with.
#[cfg(not(feature = "selftest"))]
pub fn reopen_if_replaced(vm: &JavaVM, activity_ptr: *mut c_void) {
    let reopened = vm.attach_current_thread(|env| -> jni::errors::Result<()> {
        let Some(activity) = activity(env, activity_ptr) else { return Ok(()) };
        if !env.call_method(&activity, jni_str!("isChangingConfigurations"), jni_sig!("()Z"), &[])?.z()? {
            return Ok(());
        }
        let component = env.call_method(&activity, jni_str!("getComponentName"), jni_sig!("()Landroid/content/ComponentName;"), &[])?.l()?;
        let class = env.find_class(jni_str!("android/content/Intent"))?;
        let signature = jni_sig!("(Landroid/content/ComponentName;)Landroid/content/Intent;");
        let intent = env.call_static_method(&class, jni_str!("makeRestartActivityTask"), signature, &[(&component).into()])?.l()?;
        let context = env.call_method(&activity, jni_str!("getApplicationContext"), jni_sig!("()Landroid/content/Context;"), &[])?.l()?;
        env.call_method(&context, jni_str!("startActivity"), jni_sig!("(Landroid/content/Intent;)V"), &[(&intent).into()])?.v()
    });
    if let Err(error) = reopened {
        log::warn!("CrewCraft could not open again after a change of settings: {error}");
    }
}

/// Ends this process the way Android apps do (`Process.killProcess(Process.myPid())`): at once, without the C
/// library's exit handlers, which could take things away from the system's threads that still run in it.
#[cfg(not(feature = "selftest"))]
pub fn end_process(vm: &JavaVM) -> ! {
    let ended = vm.attach_current_thread(|env| -> jni::errors::Result<()> {
        let process = env.find_class(jni_str!("android/os/Process"))?;
        let pid = env.call_static_method(&process, jni_str!("myPid"), jni_sig!("()I"), &[])?.i()?;
        env.call_static_method(&process, jni_str!("killProcess"), jni_sig!("(I)V"), &[pid.into()])?;
        Ok(())
    });
    if let Err(error) = ended {
        log::error!("CrewCraft could not end its process: {error}");
    }
    std::process::exit(0)
}

/// The link that was opened while the app ran, once: `onNewIntent` leaves the intent in the activity's own field
/// (xtask/src/dex.rs). `None` when there is no new one, or it has no link.
#[cfg(not(feature = "selftest"))]
pub fn link_opened(app: &AndroidApp) -> Option<String> {
    with_activity(app, "read the link it was opened with", |env, activity| {
        let intent = env.get_field(activity, jni_str!("opened"), jni_sig!("Landroid/content/Intent;"))?.l()?;
        if intent.is_null() {
            return Ok(None);
        }
        env.set_field(activity, jni_str!("opened"), jni_sig!("Landroid/content/Intent;"), (&JObject::null()).into())?;
        data(env, &intent)
    })
}

/// The link an intent has.
#[cfg(not(feature = "selftest"))]
fn data(env: &mut Env<'_>, intent: &JObject<'_>) -> jni::errors::Result<Option<String>> {
    let data = env.call_method(intent, jni_str!("getDataString"), jni_sig!("()Ljava/lang/String;"), &[])?.l()?;
    if data.is_null() {
        return Ok(None);
    }
    let data = env.cast_local::<JString>(data)?;
    data.try_to_string(env).map(Some)
}

/// `Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY`.
#[cfg(not(feature = "selftest"))]
const FROM_HISTORY: i32 = 0x0010_0000;

/// The link the activity was started with (`getIntent().getDataString()`), when the app opens it ([`crate::opens`]);
/// otherwise `None`.
#[cfg(not(feature = "selftest"))]
pub fn launch_link(vm: &JavaVM, activity_ptr: *mut c_void) -> Option<String> {
    let read = vm.attach_current_thread(|env| -> jni::errors::Result<Option<String>> {
        let Some(activity) = activity(env, activity_ptr) else {
            log::warn!("CrewCraft: no activity handle, so the launch link cannot be read");
            return Ok(None);
        };
        let intent = env.call_method(&activity, jni_str!("getIntent"), jni_sig!("()Landroid/content/Intent;"), &[])?.l()?;
        if intent.is_null() {
            return Ok(None);
        }
        // Android starts a task anew, or brings back an activity whose process it had ended.
        let from_history = env.call_method(&intent, jni_str!("getFlags"), jni_sig!("()I"), &[])?.i()? & FROM_HISTORY != 0;
        let restored = env.get_field(&activity, jni_str!("restored"), jni_sig!("Landroid/os/Bundle;"))?.l()?;
        let again = from_history || !restored.is_null();
        Ok(data(env, &intent)?.filter(|link| crate::opens(link, again)))
    });
    // The error names a JNI failure or a Java exception class, never the link.
    read.unwrap_or_else(|error| {
        log::warn!("CrewCraft could not read the launch link: {error}");
        None
    })
}
