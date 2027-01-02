//! A call's sound on an Android phone, and asking for its camera (Android only). Tasks T455, T456 and T461.
//!
//! Owns: Android's answer to `crewcraft::phone_sound::PhoneSound`. The microphone is a permission the person gives while
//! the app runs, the first time a call wants it. During a call the app holds the audio focus, so that music in another
//! app stops. The devices are AAudio's, which `crewcraft-sound` opens.
//!
//! Android gives an app that is not in front nothing from the microphone, unless it has a service that says so in a
//! notification (T456). The service starts once the app may listen, which is always while it is in front, and ends with
//! the call. Until then the screen is kept on, because the call would end soon after it goes off.
//!
//! The camera is asked for when the person first turns it on in a call. If the microphone is wanted at the same time, one
//! question waits for the answer to the other.
//!
//! Called by: the threads of a call, through `crewcraft::phone_sound`. Calls: Android through `jni` (`jvm` for the
//! activity) and the app's own classes (`xtask/src/dex.rs`).

use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crewcraft::phone_sound::{PhoneSound, Questions, Wanted};
use jni::errors::Result as JniResult;
use jni::objects::{Global, JObject, JValue};
use jni::{Env, jni_sig, jni_str};
use winit::platform::android::activity::AndroidApp;

use crate::jvm::with_activity;

const RECORD_AUDIO: &str = "android.permission.RECORD_AUDIO";
const CAMERA: &str = "android.permission.CAMERA";
const POST_NOTIFICATIONS: &str = "android.permission.POST_NOTIFICATIONS";
/// The first Android that asks the person whether an app may show notifications.
const ASKS_FOR_NOTIFICATIONS_SDK: i32 = 33;
/// `PackageManager.PERMISSION_GRANTED`.
const GRANTED: i32 = 0;
/// Which question an answer belongs to; nothing reads it, the permission itself is looked at.
const QUESTION: i32 = 1;
/// `AudioManager.STREAM_VOICE_CALL`.
const VOICE_CALL: i32 = 0;
/// `AudioManager.AUDIOFOCUS_GAIN_TRANSIENT`: others stop for a while, and go on afterwards.
const FOR_A_WHILE: i32 = 2;
/// `PowerManager.PARTIAL_WAKE_LOCK`: the phone works on when the screen is off.
const AWAKE: i32 = 1;
/// `PowerManager.SCREEN_DIM_WAKE_LOCK`: the screen stays on, and may get darker.
const SCREEN_ON: i32 = 6;
/// The service's class, as the manifest names it.
const CALL_SERVICE: &str = "io.github.setsuad.crewcraft.CallService";
/// The notification's channel and number.
const CHANNEL: &str = "calls";
const NOTICE: i32 = 1;
/// `NotificationManager.IMPORTANCE_LOW`: it is there, without a sound.
const QUIET: i32 = 2;
/// `PendingIntent.FLAG_IMMUTABLE`.
const IMMUTABLE: i32 = 0x400_0000;
/// How often, and how many times, to look whether Android has started the service and may show its notification: the
/// person is asked for that in their first call.
const LOOK: Duration = Duration::from_millis(200);
const LOOKS: u32 = 300;

/// What the app holds during a call.
#[derive(Default)]
struct Held {
    in_call: bool,
    /// Whether the service was started.
    service: bool,
    /// What keeps the screen or the phone on.
    ///
    /// Not `AndroidApp::set_window_flags`: that waits for a lock the app's main loop holds while it runs, and stops the
    /// app for good when it is called from another thread.
    awake: Option<Global<JObject<'static>>>,
    /// The permissions to ask for.
    questions: Questions<&'static str>,
}

pub struct SystemSound {
    app: AndroidApp,
    held: Mutex<Held>,
}

impl SystemSound {
    pub fn new(app: AndroidApp) -> Self {
        Self { app, held: Mutex::default() }
    }

    /// Hold a wake lock of this kind, or none, instead of the one held.
    fn keep(&self, held: &mut Held, kind: Option<i32>) {
        let new = kind.and_then(|kind| with_activity(&self.app, "keep the phone on", |env, activity| stay_on(env, activity, kind).map(Some)));
        if let Some(old) = std::mem::replace(&mut held.awake, new) {
            with_activity(&self.app, "let the phone sleep", |env, _| env.call_method(&old, jni_str!("release"), jni_sig!("()V"), &[])?.v().map(Some));
        }
    }

    fn held(&self) -> MutexGuard<'_, Held> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether the app has `permission`. If not, the person is asked for it, and for a second one with it, when it is time.
    fn may(&self, step: &str, permission: &'static str, second: Option<&str>, ask: bool) -> bool {
        let allowed = with_activity(&self.app, step, |env, activity| {
            let allowed = permitted(env, activity, permission)?;
            let free = in_focus(env, activity)?;
            if !allowed && self.held().questions.now(permission, ask, free, Instant::now()) {
                request(env, activity, permission, second)?;
            }
            Ok(Some(allowed))
        });
        allowed.unwrap_or(false)
    }

    /// Let the call go on when the app is not in front any more. Android allows it only to an app that is in front and
    /// may use the microphone.
    fn go_on_behind(&self, held: &mut Held) {
        let started = with_activity(&self.app, "start the service of a call", |env, activity| start_service(env, activity).map(Some));
        if started != Some(true) {
            return;
        }
        held.service = true;
        self.keep(held, Some(AWAKE));
        // Android's main thread starts it, some time later; nothing of the call waits for that.
        let app = self.app.clone();
        std::thread::spawn(move || {
            let mut listens = false;
            for _ in 0..LOOKS {
                std::thread::sleep(LOOK);
                // `None` is a failure, which is in the log.
                match with_activity(&app, "show that a call is on", |env, activity| show(env, activity, listens).map(Some)) {
                    Some(Shown::NotYet) => {}
                    Some(Shown::Unseen) => listens = true,
                    Some(Shown::Seen) | None => return,
                }
            }
            if !listens {
                log::warn!("CrewCraft: Android did not start the service of a call");
            }
        });
    }
}

impl PhoneSound for SystemSound {
    fn in_call(&self, on: bool) {
        with_activity(&self.app, "take or give back the audio focus", |env, activity| focus(env, activity, on).map(Some));
        let mut held = self.held();
        held.in_call = on;
        if !on {
            held.questions.clear();
        }
        self.keep(&mut held, on.then_some(SCREEN_ON));
        if !on && std::mem::take(&mut held.service) {
            with_activity(&self.app, "end the service of a call", |env, activity| {
                let intent = service_intent(env, activity)?;
                env.call_method(activity, jni_str!("stopService"), jni_sig!("(Landroid/content/Intent;)Z"), &[(&intent).into()])?.z().map(Some)
            });
        }
    }

    /// The others are quiet meanwhile. No service: a voice message is recorded only while the app is in front.
    fn recording(&self, on: bool) {
        with_activity(&self.app, "take or give back the audio focus", |env, activity| focus(env, activity, on).map(Some));
        let mut held = self.held();
        if !on {
            held.questions.clear();
        }
        self.keep(&mut held, on.then_some(SCREEN_ON));
    }

    fn may_listen(&self, ask: bool) -> bool {
        // The notification says that the app listens, and leads back to the call.
        let notices = (AndroidApp::sdk_version() >= ASKS_FOR_NOTIFICATIONS_SDK).then_some(POST_NOTIFICATIONS);
        let allowed = self.may("ask for the microphone", RECORD_AUDIO, notices, ask);
        let mut held = self.held();
        if allowed && held.in_call && !held.service {
            self.go_on_behind(&mut held);
        }
        allowed
    }

    fn may_see(&self, ask: bool) -> bool {
        self.may("ask for the camera", CAMERA, None, ask)
    }

    fn unanswered(&self, what: Wanted) -> bool {
        let permission = match what {
            Wanted::Microphone => RECORD_AUDIO,
            Wanted::Camera => CAMERA,
        };
        let free = with_activity(&self.app, "see whether a question is open", |env, activity| in_focus(env, activity).map(Some));
        self.held().questions.unanswered(permission, free.unwrap_or(true), Instant::now())
    }
}

/// Whether the app's window has the focus, which it has not while Android's question is on the screen.
fn in_focus(env: &mut Env<'_>, activity: &JObject<'_>) -> JniResult<bool> {
    env.call_method(activity, jni_str!("hasWindowFocus"), jni_sig!("()Z"), &[])?.z()
}

fn permitted(env: &mut Env<'_>, activity: &JObject<'_>, permission: &str) -> JniResult<bool> {
    let permission = env.new_string(permission)?;
    let signature = jni_sig!("(Ljava/lang/String;)I");
    Ok(env.call_method(activity, jni_str!("checkSelfPermission"), signature, &[(&permission).into()])?.i()? == GRANTED)
}

/// Ask the person for one permission, or two at once. A later look at them has the answer.
fn request(env: &mut Env<'_>, activity: &JObject<'_>, permission: &str, second: Option<&str>) -> JniResult<()> {
    let permission = env.new_string(permission)?;
    let strings = env.find_class(jni_str!("java/lang/String"))?;
    let wanted = env.new_object_array(1 + i32::from(second.is_some()), strings, &permission)?;
    if let Some(second) = second {
        let second = env.new_string(second)?;
        wanted.set_element(env, 1, &second)?;
    }
    let signature = jni_sig!("([Ljava/lang/String;I)V");
    env.call_method(activity, jni_str!("requestPermissions"), signature, &[(&wanted).into(), QUESTION.into()])?.v()
}

/// Keep the phone on until what this gives is released, or the process ends.
fn stay_on(env: &mut Env<'_>, activity: &JObject<'_>, kind: i32) -> JniResult<Global<JObject<'static>>> {
    let (service, name) = (env.new_string("power")?, env.new_string("CrewCraft:call")?);
    let signature = jni_sig!("(Ljava/lang/String;)Ljava/lang/Object;");
    let manager = env.call_method(activity, jni_str!("getSystemService"), signature, &[(&service).into()])?.l()?;
    let signature = jni_sig!("(ILjava/lang/String;)Landroid/os/PowerManager$WakeLock;");
    let lock = env.call_method(&manager, jni_str!("newWakeLock"), signature, &[kind.into(), (&name).into()])?.l()?;
    env.call_method(&lock, jni_str!("acquire"), jni_sig!("()V"), &[])?.v()?;
    env.new_global_ref(&lock)
}

fn service_intent<'local>(env: &mut Env<'local>, activity: &JObject<'_>) -> JniResult<JObject<'local>> {
    let intent = env.new_object(jni_str!("android/content/Intent"), jni_sig!("()V"), &[])?;
    let class = env.new_string(CALL_SERVICE)?;
    let signature = jni_sig!("(Landroid/content/Context;Ljava/lang/String;)Landroid/content/Intent;");
    env.call_method(&intent, jni_str!("setClassName"), signature, &[activity.into(), (&class).into()])?.l()
}

/// Ask Android to start the service of a call; `false` when it does not know it. The class leaves itself in the
/// activity's `call` once it runs; what an earlier call left there is taken away first.
fn start_service(env: &mut Env<'_>, activity: &JObject<'_>) -> JniResult<bool> {
    let class = env.get_object_class(activity)?;
    env.set_static_field(&class, jni_str!("call"), jni_sig!("Landroid/app/Service;"), (&JObject::null()).into())?;
    let intent = service_intent(env, activity)?;
    let signature = jni_sig!("(Landroid/content/Intent;)Landroid/content/ComponentName;");
    let started = env.call_method(activity, jni_str!("startService"), signature, &[(&intent).into()])?.l()?;
    Ok(!started.is_null())
}

/// How far the service of a call is.
enum Shown {
    /// It does not run.
    NotYet,
    /// Android lets it listen, but shows nothing: the person has not allowed notifications.
    Unseen,
    Seen,
}

/// Make the running service one that Android lets listen, with its notification. `listens`: it does already, and only
/// the notification is missing, which Android shows when it is given again after the person's yes.
fn show(env: &mut Env<'_>, activity: &JObject<'_>, listens: bool) -> JniResult<Shown> {
    let class = env.get_object_class(activity)?;
    let service = env.get_static_field(&class, jni_str!("call"), jni_sig!("Landroid/app/Service;"))?.l()?;
    if service.is_null() {
        return Ok(Shown::NotYet);
    }
    let name = env.new_string("notification")?;
    let signature = jni_sig!("(Ljava/lang/String;)Ljava/lang/Object;");
    let manager = env.call_method(activity, jni_str!("getSystemService"), signature, &[(&name).into()])?.l()?;
    let seen = env.call_method(&manager, jni_str!("areNotificationsEnabled"), jni_sig!("()Z"), &[])?.z()?;
    if listens && !seen {
        return Ok(Shown::Unseen);
    }
    let notice = notice(env, activity, &class, &manager)?;
    let signature = jni_sig!("(ILandroid/app/Notification;)V");
    env.call_method(&service, jni_str!("startForeground"), signature, &[NOTICE.into(), (&notice).into()])?.v()?;
    Ok(if seen { Shown::Seen } else { Shown::Unseen })
}

/// The notification of a call. Touching it opens the app where it was.
fn notice<'local>(env: &mut Env<'local>, activity: &JObject<'_>, class: &JObject<'_>, manager: &JObject<'_>) -> JniResult<JObject<'local>> {
    let (id, name) = (env.new_string(CHANNEL)?, env.new_string("Calls")?);
    let signature = jni_sig!("(Ljava/lang/String;Ljava/lang/CharSequence;I)V");
    let channel = env.new_object(jni_str!("android/app/NotificationChannel"), signature, &[(&id).into(), (&name).into(), QUIET.into()])?;
    let signature = jni_sig!("(Landroid/app/NotificationChannel;)V");
    env.call_method(manager, jni_str!("createNotificationChannel"), signature, &[(&channel).into()])?.v()?;

    let signature = jni_sig!("(Landroid/content/Context;Ljava/lang/Class;)V");
    let back = env.new_object(jni_str!("android/content/Intent"), signature, &[activity.into(), class.into()])?;
    let pending = env.find_class(jni_str!("android/app/PendingIntent"))?;
    let signature = jni_sig!("(Landroid/content/Context;ILandroid/content/Intent;I)Landroid/app/PendingIntent;");
    let back =
        env.call_static_method(&pending, jni_str!("getActivity"), signature, &[activity.into(), 0.into(), (&back).into(), IMMUTABLE.into()])?.l()?;

    let icon = env.get_static_field(jni_str!("android/R$drawable"), jni_str!("stat_sys_phone_call"), jni_sig!("I"))?.i()?;
    let (title, text) = (env.new_string("You are in a call")?, env.new_string("Tap to go back to CrewCraft")?);
    let signature = jni_sig!("(Landroid/content/Context;Ljava/lang/String;)V");
    let builder = env.new_object(jni_str!("android/app/Notification$Builder"), signature, &[activity.into(), (&id).into()])?;
    env.call_method(&builder, jni_str!("setSmallIcon"), jni_sig!("(I)Landroid/app/Notification$Builder;"), &[icon.into()])?;
    let signature = jni_sig!("(Ljava/lang/CharSequence;)Landroid/app/Notification$Builder;");
    env.call_method(&builder, jni_str!("setContentTitle"), &signature, &[(&title).into()])?;
    env.call_method(&builder, jni_str!("setContentText"), &signature, &[(&text).into()])?;
    let signature = jni_sig!("(Landroid/app/PendingIntent;)Landroid/app/Notification$Builder;");
    env.call_method(&builder, jni_str!("setContentIntent"), signature, &[(&back).into()])?;
    env.call_method(&builder, jni_str!("build"), jni_sig!("()Landroid/app/Notification;"), &[])?.l()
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
