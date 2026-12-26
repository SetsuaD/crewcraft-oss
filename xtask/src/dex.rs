//! The one Java class of the Android app, written here as Android's bytecode. Task T431.
//!
//! Android tells only the activity's own class what a person picked in a picker (`Activity.onActivityResult`), and
//! `android.app.NativeActivity` drops it. So the app's activity is a class of its own that does nothing but remember
//! it, for the Rust code to read (`apps/crewcraft-android/src/files.rs`). In Java it would be:
//!
//! ```java
//! public class MainActivity extends android.app.NativeActivity {
//!     public volatile android.content.Intent answer;
//!     public volatile int request;
//!     public volatile int result;
//!     protected void onActivityResult(int request, int result, android.content.Intent answer) {
//!         this.answer = answer;
//!         this.result = result;
//!         this.request = request;
//!     }
//! }
//! ```
//!
//! There is no Java source and no Java compiler: this module writes the finished `classes.dex`
//! (<https://source.android.com/docs/core/runtime/dex-format>). `request` is written last, so whoever sees it sees the
//! rest too.
//!
//! Called by: [`crate::android`], [`crate::aab`]. Calls: nothing of this crate.

/// The activity's class, as the manifest names it.
pub const ACTIVITY: &str = "io.github.setsuad.crewcraft.MainActivity";

/// Every name in the file, in the order the format asks for (by UTF-16 code units), where `ACTIVITY` stands for the name
/// `activity_type` makes of it. The constants below are places in it.
const STRINGS: [&str; 11] = [
    "<init>",
    "I",
    "Landroid/app/NativeActivity;",
    "Landroid/content/Intent;",
    ACTIVITY,
    "V",
    "VIIL",
    "answer",
    "onActivityResult",
    "request",
    "result",
];
/// The types, as places in `STRINGS`: int, NativeActivity, Intent, MainActivity, void.
const TYPES: [u32; 5] = [1, 2, 3, 4, 5];
const INT: u16 = 0;
const NATIVE_ACTIVITY: u16 = 1;
const INTENT: u16 = 2;
const MAIN_ACTIVITY: u16 = 3;
const VOID: u16 = 4;

const PUBLIC: u32 = 0x1;
const PROTECTED: u32 = 0x4;
const VOLATILE: u32 = 0x40;
const CONSTRUCTOR: u32 = 0x1_0000;
/// "There is none", where the format expects a place in a table.
const NONE: u32 = 0xffff_ffff;

const HEADER_SIZE: u32 = 0x70;

/// The activity's name as a type, which has slashes where the class has dots.
fn activity_type() -> String {
    format!("L{};", ACTIVITY.replace('.', "/"))
}

/// The constructor: calls `NativeActivity`'s.
const CONSTRUCTOR_CODE: [u16; 4] = [
    0x1070, 0, 0,      // invoke-direct {v0}, method 0
    0x000e, // return-void
];
/// `onActivityResult`: v0 is the activity, v1 the request, v2 the result, v3 the answer.
const ANSWER_CODE: [u16; 7] = [
    0x035b, 0, // iput-object v3, v0, field 0 (answer)
    0x0259, 2, // iput v2, v0, field 2 (result)
    0x0159, 1,      // iput v1, v0, field 1 (request)
    0x000e, // return-void
];

fn short(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn word(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

/// A number in the format's variable length (unsigned LEB128).
fn uleb(out: &mut Vec<u8>, mut value: u32) {
    while value > 0x7f {
        out.push((value & 0x7f) as u8 | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

/// Fill up to a multiple of four and say where that is.
fn align(out: &mut Vec<u8>) -> u32 {
    while !out.len().is_multiple_of(4) {
        out.push(0);
    }
    out.len() as u32
}

/// One method's code: how many registers it uses, all of them its arguments, and how many it passes on.
fn code(out: &mut Vec<u8>, registers: u16, passed: u16, instructions: &[u16]) -> u32 {
    let at = align(out);
    for value in [registers, registers, passed, 0] {
        short(out, value);
    }
    word(out, 0);
    word(out, instructions.len() as u32);
    instructions.iter().for_each(|&instruction| short(out, instruction));
    at
}

/// The checksum of the format (Adler-32).
fn adler32(data: &[u8]) -> u32 {
    let (a, b) = data.iter().fold((1u32, 0u32), |(a, b), &byte| {
        let a = (a + u32::from(byte)) % 65_521;
        (a, (b + a) % 65_521)
    });
    b << 16 | a
}

/// `classes.dex`: the class [`ACTIVITY`]. The same bytes every time.
pub fn classes() -> Vec<u8> {
    // (kind in the map at the end, how many, where), in the order they lie in the file.
    let mut map: Vec<(u16, u32, u32)> = vec![(0x0000, 1, 0)];
    let mut at = HEADER_SIZE;
    let mut table = |kind: u16, count: u32, size: u32| {
        let start = at;
        map.push((kind, count, start));
        at += count * size;
        start
    };
    let strings_at = table(0x0001, STRINGS.len() as u32, 4);
    let types_at = table(0x0002, TYPES.len() as u32, 4);
    let protos_at = table(0x0003, 2, 12);
    let fields_at = table(0x0004, 3, 8);
    let methods_at = table(0x0005, 3, 8);
    let classes_at = table(0x0006, 1, 32);
    let data_at = at;

    // What the tables point to. `file` starts with room for the header and the tables.
    let mut file = vec![0; data_at as usize];
    let constructor = code(&mut file, 1, 1, &CONSTRUCTOR_CODE);
    let answered = code(&mut file, 4, 0, &ANSWER_CODE);
    map.push((0x2001, 2, constructor));
    let parameters = align(&mut file);
    word(&mut file, 3);
    [INT, INT, INTENT].into_iter().for_each(|parameter| short(&mut file, parameter));
    map.push((0x1001, 1, parameters));
    let texts: Vec<u32> = STRINGS
        .iter()
        .map(|text| {
            let start = file.len() as u32;
            let text = if *text == ACTIVITY { activity_type() } else { (*text).to_owned() };
            uleb(&mut file, text.len() as u32);
            file.extend_from_slice(text.as_bytes());
            file.push(0);
            start
        })
        .collect();
    map.push((0x2002, STRINGS.len() as u32, texts[0]));
    let class = file.len() as u32;
    // No static fields, three fields, one direct and one virtual method. Places are counted from the one before.
    [0, 3, 1, 1].into_iter().for_each(|count| uleb(&mut file, count));
    [0, 1, 1].into_iter().for_each(|step| [step, PUBLIC | VOLATILE].into_iter().for_each(|value| uleb(&mut file, value)));
    [1, PUBLIC | CONSTRUCTOR, constructor].into_iter().for_each(|value| uleb(&mut file, value));
    [2, PROTECTED, answered].into_iter().for_each(|value| uleb(&mut file, value));
    map.push((0x2000, 1, class));
    let map_at = align(&mut file);
    map.push((0x1000, 1, map_at));
    word(&mut file, map.len() as u32);
    for &(kind, count, start) in &map {
        short(&mut file, kind);
        short(&mut file, 0);
        word(&mut file, count);
        word(&mut file, start);
    }

    // The tables.
    let mut tables = Vec::new();
    texts.iter().chain(&TYPES).for_each(|&value| word(&mut tables, value));
    // () and (int, int, Intent), both void: the short form's name, the result, the parameters.
    [5, u32::from(VOID), 0, 6, u32::from(VOID), parameters].into_iter().for_each(|value| word(&mut tables, value));
    let mut member = |class: u16, kind: u16, name: u32| {
        short(&mut tables, class);
        short(&mut tables, kind);
        word(&mut tables, name);
    };
    member(MAIN_ACTIVITY, INTENT, 7);
    member(MAIN_ACTIVITY, INT, 9);
    member(MAIN_ACTIVITY, INT, 10);
    member(NATIVE_ACTIVITY, 0, 0);
    member(MAIN_ACTIVITY, 0, 0);
    member(MAIN_ACTIVITY, 1, 8);
    [u32::from(MAIN_ACTIVITY), PUBLIC, u32::from(NATIVE_ACTIVITY), 0, NONE, 0, class, 0].into_iter().for_each(|value| word(&mut tables, value));
    file[HEADER_SIZE as usize..data_at as usize].copy_from_slice(&tables);

    // The header; its checksums cover what follows them.
    let mut header = b"dex\n035\0".to_vec();
    header.extend_from_slice(&[0; 24]);
    let size = file.len() as u32;
    for value in [size, HEADER_SIZE, 0x1234_5678, 0, 0, map_at] {
        word(&mut header, value);
    }
    let counts = [(STRINGS.len(), strings_at), (TYPES.len(), types_at), (2, protos_at), (3, fields_at), (3, methods_at), (1, classes_at)];
    for (count, start) in counts {
        word(&mut header, count as u32);
        word(&mut header, start);
    }
    word(&mut header, size - data_at);
    word(&mut header, data_at);
    file[..HEADER_SIZE as usize].copy_from_slice(&header);
    let digest = ring::digest::digest(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY, &file[32..]);
    file[12..32].copy_from_slice(digest.as_ref());
    let sum = adler32(&file[12..]);
    file[8..12].copy_from_slice(&sum.to_le_bytes());
    file
}
