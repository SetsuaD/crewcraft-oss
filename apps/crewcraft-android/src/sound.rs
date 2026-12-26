//! A call's sound on an Android phone (Android only). Task T455.
//!
//! Owns: Android's answer to `crewcraft::phone_sound::PhoneSound`. The microphone is a permission the person gives while
//! the app runs, the first time a call wants it. During a call the app holds the audio focus, so that music in another
//! app stops, and keeps the screen on, without which Android soon silences the microphone. The devices are AAudio's, which `crewcraft-sound` opens. Android gives an app that is not in front nothing
//! from the microphone, and soon stops it: a call does not go on there yet.
//!
//! Called by: the threads of a call, through `crewcraft::phone_sound`. Calls: Android through `jni` (`jvm` for the
//! activity).

use std::sync::{Mutex, PoisonError};

use crewcraft::phone_sound::PhoneSound;
use jni::errors::Result as JniResult;
use jni::objects::{Global, JObject, JValue};
use jni::{Env, jni_sig, jni_str};
use winit::platform::android::activity::AndroidApp;

use crate::jvm::with_activity;

const RECORD_AUDIO: &str = "android.permission.RECORD_AUDIO";
/// `PackageManager.PERMISSION_GRANTED`.
const GRANTED: i32 = 0;
/// Which question an answer belongs to; nothing reads it, the permission itself is looked at.
const QUESTION: i32 = 1;
/// `AudioManager.STREAM_VOICE_CALL`.
const VOICE_CALL: i32 = 0;
/// `AudioManager.AUDIOFOCUS_GAIN_TRANSIENT`: others stop for a while, and go on afterwards.
const FOR_A_WHILE: i32 = 2;
/// `PowerManager.SCREEN_DIM_WAKE_LOCK`: the screen stays on, and may get darker.
const SCREEN_ON: i32 = 6;

pub struct SystemSound {
    app: AndroidApp,
    /// What keeps the screen on, in a call.
    ///
    /// Not `AndroidApp::set_window_flags`: that waits for a lock the app's main loop holds while it runs, and stops the
    /// app for good when it is called from another thread.
    screen: Mutex<Option<Global<JObject<'static>>>>,
}

impl SystemSound {
    pub fn new(app: AndroidApp) -> Self {
        Self { app, screen: Mutex::default() }
    }
}

impl PhoneSound for SystemSound {
    fn in_call(&self, on: bool) {
        with_activity(&self.app, "take or give back the audio focus", |env, activity| focus(env, activity, on).map(Some));
        let mut screen = self.screen.lock().unwrap_or_else(PoisonError::into_inner);
        *screen = with_activity(&self.app, "keep the screen on, or let it go off", |env, activity| match screen.take() {
            Some(lock) if !on => env.call_method(&lock, jni_str!("release"), jni_sig!("()V"), &[])?.v().map(|()| None),
            None if on => stay_on(env, activity).map(Some),
            as_it_is => Ok(as_it_is),
        });
    }

    fn may_listen(&self, ask: bool) -> bool {
        with_activity(&self.app, "ask for the microphone", |env, activity| {
            let permission = env.new_string(RECORD_AUDIO)?;
            let answer =
                env.call_method(activity, jni_str!("checkSelfPermission"), jni_sig!("(Ljava/lang/String;)I"), &[(&permission).into()])?.i()?;
            if ask && answer != GRANTED {
                let strings = env.find_class(jni_str!("java/lang/String"))?;
                let wanted = env.new_object_array(1, strings, &permission)?;
                let signature = jni_sig!("([Ljava/lang/String;I)V");
                env.call_method(activity, jni_str!("requestPermissions"), signature, &[(&wanted).into(), QUESTION.into()])?.v()?;
            }
            Ok(Some(answer == GRANTED))
        })
        .unwrap_or(false)
    }
}

/// Keep the screen on until what this gives is released, or the process ends.
fn stay_on(env: &mut Env<'_>, activity: &JObject<'_>) -> JniResult<Global<JObject<'static>>> {
    let (service, name) = (env.new_string("power")?, env.new_string("CrewCraft:call")?);
    let signature = jni_sig!("(Ljava/lang/String;)Ljava/lang/Object;");
    let manager = env.call_method(activity, jni_str!("getSystemService"), signature, &[(&service).into()])?.l()?;
    let signature = jni_sig!("(ILjava/lang/String;)Landroid/os/PowerManager$WakeLock;");
    let lock = env.call_method(&manager, jni_str!("newWakeLock"), signature, &[SCREEN_ON.into(), (&name).into()])?.l()?;
    env.call_method(&lock, jni_str!("acquire"), jni_sig!("()V"), &[])?.v()?;
    env.new_global_ref(&lock)
}

/// Take the audio focus, or give it back. Nobody listens for losing it: a call goes on beside whatever took it.
fn focus(env: &mut Env<'_>, activity: &JObject<'_>, on: bool) -> JniResult<()> {
    let name = env.new_string("audio")?;
    let signature = jni_sig!("(Ljava/lang/String;)Ljava/lang/Object;");
    let manager = env.call_method(activity, jni_str!("getSystemService"), signature, &[(&name).into()])?.l()?;
    let nobody = JObject::null();
    if on {
        let signature = jni_sig!("(Landroid/media/AudioManager$OnAudioFocusChangeListener;II)I");
        let asked: [JValue<'_>; 3] = [(&nobody).into(), VOICE_CALL.into(), FOR_A_WHILE.into()];
        env.call_method(&manager, jni_str!("requestAudioFocus"), signature, &asked)?.i()?;
    } else {
        let signature = jni_sig!("(Landroid/media/AudioManager$OnAudioFocusChangeListener;)I");
        env.call_method(&manager, jni_str!("abandonAudioFocus"), signature, &[(&nobody).into()])?.i()?;
    }
    Ok(())
}
