//! Photos and files on an Android phone (Android only). Task T431.
//!
//! Owns: Android's answer to `crewcraft::phone_files::PhoneFiles`. Pictures come from the photo picker (Android 13 and
//! newer) or the document picker, files from the document picker; both run outside the app and hand over only what the
//! person picks, so the app asks for no permission. What they answer waits in the activity's fields
//! (`xtask/src/dex.rs`), which this module looks at while a picker is open. A received file goes to the phone's
//! Downloads folder through `MediaStore`, which needs no permission from Android 10 on. A HEIC picture from the photo
//! picker is made a JPEG (task T438), as the iPhone's picker does: not every computer opens HEIC.
//!
//! Copying runs on a thread of its own: a picked file may come from the network. Called by: `shell`. Calls: Android
//! through `jni` (`jvm` for the activity), the crate root ([`crate::free_path`], [`crate::is_heic`]).

use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use crewcraft::phone_files::{FileNews, PhoneFiles, safe_name};
use jni::errors::Result as JniResult;
use jni::objects::{JObject, JObjectArray, JString, JValue};
use jni::{Env, JavaVM, jni_sig, jni_str};
use winit::platform::android::activity::AndroidApp;

use crate::jvm::{activity, java_vm};

/// The first Android with a photo picker of its own.
const PHOTO_PICKER_SDK: i32 = 33;
/// `Activity.RESULT_OK`.
const RESULT_OK: i32 = -1;
/// How good a JPEG made of a HEIC picture is, of 100.
const JPEG_QUALITY: i32 = 92;

/// A picker that is open.
struct Picking {
    request: i32,
    photos: bool,
    most: usize,
    into: PathBuf,
}

pub struct SystemFiles {
    app: AndroidApp,
    folder: PathBuf,
    /// The number of the last request. It starts at another place in each process: Android may hand a new process the
    /// answer to a question the one before asked.
    requests: AtomicI32,
    picking: Mutex<Option<Picking>>,
    news: Arc<Mutex<Option<FileNews>>>,
}

fn unavailable() -> io::Error {
    io::Error::other("Android did not take the request")
}

/// Run `ask` with the activity. The log names the step and a JNI failure or a Java exception class, never a file.
fn with_activity<T>(app: &AndroidApp, step: &str, ask: impl FnOnce(&mut Env<'_>, &JObject<'_>) -> JniResult<Option<T>>) -> Option<T> {
    let vm: JavaVM = java_vm()?;
    let done = vm.attach_current_thread(|env| -> JniResult<Option<T>> {
        let Some(activity) = activity(env, app.activity_as_ptr()) else { return Ok(None) };
        ask(env, &activity)
    });
    done.unwrap_or_else(|error| {
        log::warn!("CrewCraft could not {step}: {error}");
        None
    })
}

impl SystemFiles {
    /// `None` when Android names no folder for passing files.
    pub fn new(app: AndroidApp) -> Option<Self> {
        let cache = with_activity(&app, "find its cache folder", |env, activity| {
            let folder = env.call_method(activity, jni_str!("getCacheDir"), jni_sig!("()Ljava/io/File;"), &[])?.l()?;
            let path = env.call_method(&folder, jni_str!("getAbsolutePath"), jni_sig!("()Ljava/lang/String;"), &[])?.l()?;
            text(env, path)
        })?;
        let start = i32::try_from(std::process::id() & 0xf_ffff).unwrap_or_default() << 8;
        let folder = Path::new(&cache).join("crewcraft-files");
        Some(Self { app, folder, requests: AtomicI32::new(start), picking: Mutex::default(), news: Arc::default() })
    }

    fn say(news: &Mutex<Option<FileNews>>, what: FileNews) {
        *news.lock().unwrap_or_else(PoisonError::into_inner) = Some(what);
    }
}

impl PhoneFiles for SystemFiles {
    fn folder(&self) -> PathBuf {
        self.folder.clone()
    }

    fn pick(&self, photos: bool, most: usize, into: &Path) -> io::Result<()> {
        let request = self.requests.fetch_add(1, Ordering::Relaxed) + 1;
        with_activity(&self.app, "show a picker", |env, activity| show_picker(env, activity, photos, most, request).map(Some))
            .ok_or_else(unavailable)?;
        *self.picking.lock().unwrap_or_else(PoisonError::into_inner) = Some(Picking { request, photos, most, into: into.to_owned() });
        Ok(())
    }

    fn keep(&self, path: &Path) -> io::Result<()> {
        let (app, news, path) = (self.app.clone(), Arc::clone(&self.news), path.to_owned());
        std::thread::Builder::new().name("save-file".to_owned()).spawn(move || {
            let saved = save(&app, &path);
            let said = if saved { Ok(Some("Saved to Downloads.".to_owned())) } else { Err("The phone could not save the file.".to_owned()) };
            Self::say(&news, FileNews::Kept(said));
        })?;
        Ok(())
    }

    fn news(&self) -> Option<FileNews> {
        let mut picking = self.picking.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(asked) = picking.as_ref()
            && let Some(mut picked) = with_activity(&self.app, "read what was picked", |env, activity| answer(env, activity, asked.request))
        {
            let over = picked.len().saturating_sub(asked.most);
            picked.truncate(asked.most);
            let (app, news, into, count) = (self.app.clone(), Arc::clone(&self.news), asked.into.clone(), picked.len());
            let photos = asked.photos;
            *picking = None;
            let copying = std::thread::Builder::new().name("copy-files".to_owned()).spawn(move || {
                let files: Vec<PathBuf> = picked
                    .iter()
                    .filter_map(|address| copy(&app, address, &into))
                    .map(|file| if photos { without_heic(&app, file, &into) } else { file })
                    .collect();
                let missed = count - files.len();
                Self::say(&news, FileNews::Picked { files, missed, over });
            });
            if copying.is_err() {
                return Some(FileNews::Picked { files: Vec::new(), missed: count, over });
            }
        }
        self.news.lock().unwrap_or_else(PoisonError::into_inner).take()
    }
}

/// A Java string as text; `None` for null.
fn text(env: &mut Env<'_>, string: JObject<'_>) -> JniResult<Option<String>> {
    if string.is_null() {
        return Ok(None);
    }
    env.cast_local::<JString>(string)?.try_to_string(env).map(Some)
}

/// `Uri.parse`.
fn parse<'local>(env: &mut Env<'local>, address: &str) -> JniResult<JObject<'local>> {
    let address = env.new_string(address)?;
    let class = env.find_class(jni_str!("android/net/Uri"))?;
    env.call_static_method(&class, jni_str!("parse"), jni_sig!("(Ljava/lang/String;)Landroid/net/Uri;"), &[(&address).into()])?.l()
}

fn resolver<'local>(env: &mut Env<'local>, activity: &JObject<'_>) -> JniResult<JObject<'local>> {
    env.call_method(activity, jni_str!("getContentResolver"), jni_sig!("()Landroid/content/ContentResolver;"), &[])?.l()
}

/// Open the picker; its answer comes with the number `request`.
fn show_picker(env: &mut Env<'_>, activity: &JObject<'_>, photos: bool, most: usize, request: i32) -> JniResult<()> {
    let photo_picker = photos && AndroidApp::sdk_version() >= PHOTO_PICKER_SDK;
    let action = env.new_string(if photo_picker { "android.provider.action.PICK_IMAGES" } else { "android.intent.action.OPEN_DOCUMENT" })?;
    let intent = env.new_object(jni_str!("android/content/Intent"), jni_sig!("(Ljava/lang/String;)V"), &[(&action).into()])?;
    if photo_picker {
        // Android refuses a limit of one; without a limit it takes one.
        if most > 1 {
            let extra = env.new_string("android.provider.extra.PICK_IMAGES_MAX")?;
            let most = i32::try_from(most).unwrap_or(i32::MAX);
            let signature = jni_sig!("(Ljava/lang/String;I)Landroid/content/Intent;");
            env.call_method(&intent, jni_str!("putExtra"), signature, &[(&extra).into(), most.into()])?;
        }
    } else {
        let openable = env.new_string("android.intent.category.OPENABLE")?;
        env.call_method(&intent, jni_str!("addCategory"), jni_sig!("(Ljava/lang/String;)Landroid/content/Intent;"), &[(&openable).into()])?;
        let any = env.new_string("*/*")?;
        env.call_method(&intent, jni_str!("setType"), jni_sig!("(Ljava/lang/String;)Landroid/content/Intent;"), &[(&any).into()])?;
        let extra = env.new_string("android.intent.extra.ALLOW_MULTIPLE")?;
        let signature = jni_sig!("(Ljava/lang/String;Z)Landroid/content/Intent;");
        env.call_method(&intent, jni_str!("putExtra"), signature, &[(&extra).into(), (most > 1).into()])?;
        if photos {
            let kinds = JObjectArray::<JString>::new(env, 2, JString::null())?;
            for (at, kind) in ["image/*", "video/*"].into_iter().enumerate() {
                let kind = env.new_string(kind)?;
                kinds.set_element(env, at, &kind)?;
            }
            let extra = env.new_string("android.intent.extra.MIME_TYPES")?;
            let signature = jni_sig!("(Ljava/lang/String;[Ljava/lang/String;)Landroid/content/Intent;");
            env.call_method(&intent, jni_str!("putExtra"), signature, &[(&extra).into(), (&kinds).into()])?;
        }
    }
    let signature = jni_sig!("(Landroid/content/Intent;I)V");
    env.call_method(activity, jni_str!("startActivityForResult"), signature, &[(&intent).into(), request.into()])?.v()
}

/// The addresses of what was picked, once the picker opened with `request` is closed: none when the person left it.
/// `None` while it is open.
fn answer(env: &mut Env<'_>, activity: &JObject<'_>, request: i32) -> JniResult<Option<Vec<String>>> {
    // The activity's own fields (xtask/src/dex.rs). `request` is written last, so it is read first.
    if env.get_field(activity, jni_str!("request"), jni_sig!("I"))?.i()? != request {
        return Ok(None);
    }
    let result = env.get_field(activity, jni_str!("result"), jni_sig!("I"))?.i()?;
    let intent = env.get_field(activity, jni_str!("answer"), jni_sig!("Landroid/content/Intent;"))?.l()?;
    if result != RESULT_OK || intent.is_null() {
        return Ok(Some(Vec::new()));
    }
    let mut picked = Vec::new();
    let several = env.call_method(&intent, jni_str!("getClipData"), jni_sig!("()Landroid/content/ClipData;"), &[])?.l()?;
    if several.is_null() {
        let one = env.call_method(&intent, jni_str!("getDataString"), jni_sig!("()Ljava/lang/String;"), &[])?.l()?;
        picked.extend(text(env, one)?);
        return Ok(Some(picked));
    }
    let count = env.call_method(&several, jni_str!("getItemCount"), jni_sig!("()I"), &[])?.i()?;
    for at in 0..count {
        let address = env.with_local_frame(8, |env| -> JniResult<Option<String>> {
            let item = env.call_method(&several, jni_str!("getItemAt"), jni_sig!("(I)Landroid/content/ClipData$Item;"), &[at.into()])?.l()?;
            let uri = env.call_method(&item, jni_str!("getUri"), jni_sig!("()Landroid/net/Uri;"), &[])?.l()?;
            if uri.is_null() {
                return Ok(None);
            }
            let address = env.call_method(&uri, jni_str!("toString"), jni_sig!("()Ljava/lang/String;"), &[])?.l()?;
            text(env, address)
        })?;
        picked.extend(address);
    }
    Ok(Some(picked))
}

/// The name a picked file has where it comes from.
fn name(env: &mut Env<'_>, resolver: &JObject<'_>, uri: &JObject<'_>) -> JniResult<Option<String>> {
    let none = JObject::null();
    let signature =
        jni_sig!("(Landroid/net/Uri;[Ljava/lang/String;Ljava/lang/String;[Ljava/lang/String;Ljava/lang/String;)Landroid/database/Cursor;");
    let columns = [uri.into(), JValue::from(&none), (&none).into(), (&none).into(), (&none).into()];
    let rows = env.call_method(resolver, jni_str!("query"), signature, &columns)?.l()?;
    if rows.is_null() {
        return Ok(None);
    }
    let column = env.new_string("_display_name")?;
    let at = env.call_method(&rows, jni_str!("getColumnIndex"), jni_sig!("(Ljava/lang/String;)I"), &[(&column).into()])?.i()?;
    let found = if at >= 0 && env.call_method(&rows, jni_str!("moveToFirst"), jni_sig!("()Z"), &[])?.z()? {
        let name = env.call_method(&rows, jni_str!("getString"), jni_sig!("(I)Ljava/lang/String;"), &[at.into()])?.l()?;
        text(env, name)?
    } else {
        None
    };
    env.call_method(&rows, jni_str!("close"), jni_sig!("()V"), &[])?;
    Ok(found)
}

/// Everything from one Java stream into another, and both closed. `None` when Android gave no stream.
fn pour(env: &mut Env<'_>, from: &JObject<'_>, to: &JObject<'_>) -> JniResult<Option<()>> {
    if from.is_null() || to.is_null() {
        return Ok(None);
    }
    let class = env.find_class(jni_str!("android/os/FileUtils"))?;
    env.call_static_method(&class, jni_str!("copy"), jni_sig!("(Ljava/io/InputStream;Ljava/io/OutputStream;)J"), &[from.into(), to.into()])?;
    for stream in [to, from] {
        env.call_method(stream, jni_str!("close"), jni_sig!("()V"), &[])?;
    }
    Ok(Some(()))
}

/// A copy of the picked file in `into`, under its own name.
fn copy(app: &AndroidApp, address: &str, into: &Path) -> Option<PathBuf> {
    let named = with_activity(app, "read a picked file's name", |env, activity| {
        let (uri, resolver) = (parse(env, address)?, resolver(env, activity)?);
        name(env, &resolver, &uri)
    });
    let copy = crate::free_path(into, &safe_name(&named.unwrap_or_default()));
    let copied = with_activity(app, "copy a picked file", |env, activity| {
        let (uri, resolver) = (parse(env, address)?, resolver(env, activity)?);
        let from =
            env.call_method(&resolver, jni_str!("openInputStream"), jni_sig!("(Landroid/net/Uri;)Ljava/io/InputStream;"), &[(&uri).into()])?.l()?;
        let path = env.new_string(copy.to_string_lossy())?;
        let to = env.new_object(jni_str!("java/io/FileOutputStream"), jni_sig!("(Ljava/lang/String;)V"), &[(&path).into()])?;
        pour(env, &from, &to)
    });
    if copied.is_none() {
        let _ = std::fs::remove_file(&copy);
        return None;
    }
    Some(copy)
}

/// `file`, or the JPEG made of it in `into` if it is a HEIC picture; then `file` is gone. A picture Android cannot read stays
/// as it is.
fn without_heic(app: &AndroidApp, file: PathBuf, into: &Path) -> PathBuf {
    let mut start = Vec::new();
    let read = File::open(&file).and_then(|opened| opened.take(12).read_to_end(&mut start));
    if read.is_err() || !crate::is_heic(&start) {
        return file;
    }
    let stem = file.file_stem().unwrap_or_default().to_string_lossy();
    let jpeg = crate::free_path(into, &format!("{stem}.jpg"));
    let made = with_activity(app, "make a JPEG of a picture", |env, _| {
        let path = env.new_string(file.to_string_lossy())?;
        let from = env.new_object(jni_str!("java/io/File"), jni_sig!("(Ljava/lang/String;)V"), &[(&path).into()])?;
        let decoder = env.find_class(jni_str!("android/graphics/ImageDecoder"))?;
        let signature = jni_sig!("(Ljava/io/File;)Landroid/graphics/ImageDecoder$Source;");
        let source = env.call_static_method(&decoder, jni_str!("createSource"), signature, &[(&from).into()])?.l()?;
        // The decoder turns the picture the way it was taken.
        let signature = jni_sig!("(Landroid/graphics/ImageDecoder$Source;)Landroid/graphics/Bitmap;");
        let picture = env.call_static_method(&decoder, jni_str!("decodeBitmap"), signature, &[(&source).into()])?.l()?;
        let formats = env.find_class(jni_str!("android/graphics/Bitmap$CompressFormat"))?;
        let format = env.get_static_field(&formats, jni_str!("JPEG"), jni_sig!("Landroid/graphics/Bitmap$CompressFormat;"))?.l()?;
        let path = env.new_string(jpeg.to_string_lossy())?;
        let to = env.new_object(jni_str!("java/io/FileOutputStream"), jni_sig!("(Ljava/lang/String;)V"), &[(&path).into()])?;
        let signature = jni_sig!("(Landroid/graphics/Bitmap$CompressFormat;ILjava/io/OutputStream;)Z");
        let whole = env.call_method(&picture, jni_str!("compress"), signature, &[(&format).into(), JPEG_QUALITY.into(), (&to).into()])?.z()?;
        env.call_method(&to, jni_str!("close"), jni_sig!("()V"), &[])?;
        env.call_method(&picture, jni_str!("recycle"), jni_sig!("()V"), &[])?;
        Ok(whole.then_some(()))
    });
    let (kept, dropped) = if made.is_some() { (jpeg, file) } else { (file, jpeg) };
    let _ = std::fs::remove_file(dropped);
    kept
}

/// `ContentValues` that say whether a download is still being written, and its name when there is one to say.
fn download_values<'local>(env: &mut Env<'local>, name: Option<&str>, pending: i32) -> JniResult<JObject<'local>> {
    let values = env.new_object(jni_str!("android/content/ContentValues"), jni_sig!("()V"), &[])?;
    if let Some(name) = name {
        let (key, name) = (env.new_string("_display_name")?, env.new_string(name)?);
        env.call_method(&values, jni_str!("put"), jni_sig!("(Ljava/lang/String;Ljava/lang/String;)V"), &[(&key).into(), (&name).into()])?;
    }
    let class = env.find_class(jni_str!("java/lang/Integer"))?;
    let pending = env.call_static_method(&class, jni_str!("valueOf"), jni_sig!("(I)Ljava/lang/Integer;"), &[pending.into()])?.l()?;
    let key = env.new_string("is_pending")?;
    env.call_method(&values, jni_str!("put"), jni_sig!("(Ljava/lang/String;Ljava/lang/Integer;)V"), &[(&key).into(), (&pending).into()])?;
    Ok(values)
}

/// Copy the file at `path` into the phone's Downloads folder. Android gives it another name if this one is taken, and
/// shows it only once it is whole.
fn save(app: &AndroidApp, path: &Path) -> bool {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let place = with_activity(app, "make a download", |env, activity| {
        let class = env.find_class(jni_str!("android/provider/MediaStore$Downloads"))?;
        let downloads = env.get_static_field(&class, jni_str!("EXTERNAL_CONTENT_URI"), jni_sig!("Landroid/net/Uri;"))?.l()?;
        let (values, resolver) = (download_values(env, Some(&name), 1)?, resolver(env, activity)?);
        let signature = jni_sig!("(Landroid/net/Uri;Landroid/content/ContentValues;)Landroid/net/Uri;");
        let place = env.call_method(&resolver, jni_str!("insert"), signature, &[(&downloads).into(), (&values).into()])?.l()?;
        if place.is_null() {
            return Ok(None);
        }
        let address = env.call_method(&place, jni_str!("toString"), jni_sig!("()Ljava/lang/String;"), &[])?.l()?;
        text(env, address)
    });
    let Some(place) = place else { return false };
    let written = with_activity(app, "write a download", |env, activity| {
        let (uri, resolver) = (parse(env, &place)?, resolver(env, activity)?);
        let path = env.new_string(path.to_string_lossy())?;
        let from = env.new_object(jni_str!("java/io/FileInputStream"), jni_sig!("(Ljava/lang/String;)V"), &[(&path).into()])?;
        let to =
            env.call_method(&resolver, jni_str!("openOutputStream"), jni_sig!("(Landroid/net/Uri;)Ljava/io/OutputStream;"), &[(&uri).into()])?.l()?;
        if pour(env, &from, &to)?.is_none() {
            return Ok(None);
        }
        let (values, none) = (download_values(env, None, 0)?, JObject::null());
        let signature = jni_sig!("(Landroid/net/Uri;Landroid/content/ContentValues;Ljava/lang/String;[Ljava/lang/String;)I");
        env.call_method(&resolver, jni_str!("update"), signature, &[(&uri).into(), (&values).into(), (&none).into(), (&none).into()])?;
        Ok(Some(()))
    });
    if written.is_none() {
        with_activity(app, "remove an unfinished download", |env, activity| {
            let (uri, resolver, none) = (parse(env, &place)?, resolver(env, activity)?, JObject::null());
            let signature = jni_sig!("(Landroid/net/Uri;Ljava/lang/String;[Ljava/lang/String;)I");
            env.call_method(&resolver, jni_str!("delete"), signature, &[(&uri).into(), (&none).into(), (&none).into()])?;
            Ok(Some(()))
        });
    }
    written.is_some()
}
