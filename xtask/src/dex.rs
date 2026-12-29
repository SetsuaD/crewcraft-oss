//! The Java classes of the Android app, written here as Android's bytecode. Tasks T431, T456 and T500.
//!
//! Android tells some things only to a class of the app's own: what a person picked in a picker goes to
//! `Activity.onActivityResult` and a link opened while the app runs to `Activity.onNewIntent`, which
//! `android.app.NativeActivity` drops, and an app that goes on listening behind other
//! apps must have a running `Service`. And what the icons in its bars look like may only be set on its main thread, which
//! the Rust code does not run on. So there are two classes, which remember what the Rust code asks for and set the bars as
//! it says (`apps/crewcraft-android/src/files.rs`, `sound.rs` and `jvm.rs`). In Java they would be:
//!
//! ```java
//! public class MainActivity extends android.app.NativeActivity implements Runnable {
//!     public static volatile android.app.Service call;
//!     public volatile android.content.Intent answer;
//!     public volatile int bars;
//!     public volatile android.content.Intent opened;
//!     public volatile int request;
//!     public volatile android.os.Bundle restored;
//!     public volatile int result;
//!     protected void onActivityResult(int request, int result, android.content.Intent answer) {
//!         this.answer = answer;
//!         this.result = result;
//!         this.request = request;
//!     }
//!     protected void onCreate(android.os.Bundle restored) {
//!         this.restored = restored;
//!         super.onCreate(restored);
//!     }
//!     protected void onNewIntent(android.content.Intent opened) { this.opened = opened; }
//!     public void run() { getWindow().getDecorView().setSystemUiVisibility(bars); }
//! }
//!
//! public class CallService extends android.app.Service {
//!     public android.os.IBinder onBind(android.content.Intent intent) { return null; }
//!     public int onStartCommand(android.content.Intent intent, int flags, int id) {
//!         MainActivity.call = this;
//!         return START_NOT_STICKY;
//!     }
//! }
//! ```
//!
//! There is no Java source and no Java compiler: this module writes the finished `classes.dex`
//! (<https://source.android.com/docs/core/runtime/dex-format>). `restored` is written before `super.onCreate`, which starts
//! the Rust code. `request` is written last, so whoever sees it sees the
//! rest too.
//!
//! Called by: [`crate::android`], [`crate::aab`]. Calls: nothing of this crate.

use std::collections::BTreeSet;

/// The activity's class, as the manifest names it.
pub const ACTIVITY: &str = "io.github.setsuad.crewcraft.MainActivity";
/// The class of the service that runs during a call, as the manifest names it.
pub const CALL_SERVICE: &str = "io.github.setsuad.crewcraft.CallService";

const NATIVE_ACTIVITY: &str = "Landroid/app/NativeActivity;";
const SERVICE: &str = "Landroid/app/Service;";
const INTENT: &str = "Landroid/content/Intent;";
const BINDER: &str = "Landroid/os/IBinder;";
const BUNDLE: &str = "Landroid/os/Bundle;";
const RUNNABLE: &str = "Ljava/lang/Runnable;";
const WINDOW: &str = "Landroid/view/Window;";
const VIEW: &str = "Landroid/view/View;";
const INT: &str = "I";
const VOID: &str = "V";

const PUBLIC: u32 = 0x1;
const PROTECTED: u32 = 0x4;
const STATIC: u32 = 0x8;
const VOLATILE: u32 = 0x40;
const CONSTRUCTOR: u32 = 0x1_0000;
/// "There is none", where the format expects a place in a table.
const NONE: u32 = 0xffff_ffff;

const HEADER_SIZE: u32 = 0x70;

// Each table of the format is sorted by places in the ones before it, which for these names is the order of the text
// itself. So the order of the fields here is the order the format asks for.

/// What a method takes and returns.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Shape<'a> {
    returns: &'a str,
    takes: &'a [&'a str],
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Method<'a> {
    class: &'a str,
    name: &'a str,
    shape: Shape<'a>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Field<'a> {
    class: &'a str,
    name: &'a str,
    kind: &'a str,
}

/// A part of an instruction: itself, or the place of what it works on.
#[derive(Clone, Copy)]
enum Part<'a> {
    Is(u16),
    Method(Method<'a>),
    Field(Field<'a>),
}

/// A method with its code. The first `locals` of its registers are its own and the others its arguments; at most `passes` go
/// to a method it calls.
struct Code<'a> {
    method: Method<'a>,
    access: u32,
    registers: u16,
    locals: u16,
    passes: u16,
    parts: Vec<Part<'a>>,
}

/// A class; its fields and methods in the order of their names.
struct Class<'a> {
    name: &'a str,
    parent: &'a str,
    interfaces: Vec<&'a str>,
    statics: Vec<Field<'a>>,
    fields: Vec<Field<'a>>,
    constructor: Code<'a>,
    methods: Vec<Code<'a>>,
}

impl Shape<'_> {
    /// The short form: a letter each, any class an L.
    fn short(&self) -> String {
        let letter = |kind: &&str| kind.chars().next().unwrap_or('V');
        std::iter::once(&self.returns).chain(self.takes).map(letter).collect()
    }
}

/// A class's name as a type, which has slashes where the class has dots.
fn descriptor(class: &str) -> String {
    format!("L{};", class.replace('.', "/"))
}

/// The constructor, which calls the parent's.
fn constructor<'a>(class: &'a str, parent: &'a str) -> Code<'a> {
    let method = |class| Method { class, name: "<init>", shape: Shape { returns: VOID, takes: &[] } };
    // invoke-direct {v0}, the parent's; return-void
    let parts = vec![Part::Is(0x1070), Part::Method(method(parent)), Part::Is(0), Part::Is(0x000e)];
    Code { method: method(class), access: PUBLIC | CONSTRUCTOR, registers: 1, locals: 0, passes: 1, parts }
}

/// The two classes, by the types of their names.
fn app<'a>(activity: &'a str, service: &'a str) -> [Class<'a>; 2] {
    let field = |name, kind| Field { class: activity, name, kind };
    let (answer, bars) = (field("answer", INTENT), field("bars", INT));
    let (opened, restored) = (field("opened", INTENT), field("restored", BUNDLE));
    let (request, result) = (field("request", INT), field("result", INT));
    let call = field("call", SERVICE);
    let method = |class, name, returns, takes| Method { class, name, shape: Shape { returns, takes } };
    // v0 is the activity, v1 the request, v2 the result, v3 the answer.
    let answered = vec![
        Part::Is(0x035b), // iput-object v3, v0
        Part::Field(answer),
        Part::Is(0x0259), // iput v2, v0
        Part::Field(result),
        Part::Is(0x0159), // iput v1, v0
        Part::Field(request),
        Part::Is(0x000e), // return-void
    ];
    // v0 is the activity, v1 what Android kept of it.
    let created = vec![
        Part::Is(0x015b), // iput-object v1, v0
        Part::Field(restored),
        Part::Is(0x206f), // invoke-super {v0, v1}
        Part::Method(method(NATIVE_ACTIVITY, "onCreate", VOID, &[BUNDLE])),
        Part::Is(0x0010),
        Part::Is(0x000e), // return-void
    ];
    // v0 is the activity, v1 the intent: iput-object v1, v0; return-void
    let opened_again = vec![Part::Is(0x015b), Part::Field(opened), Part::Is(0x000e)];
    // v0 is a register of its own, v1 the activity.
    let set_bars = vec![
        Part::Is(0x106e), // invoke-virtual {v1}
        Part::Method(method(activity, "getWindow", WINDOW, &[])),
        Part::Is(0x0001),
        Part::Is(0x000c), // move-result-object v0
        Part::Is(0x106e), // invoke-virtual {v0}
        Part::Method(method(WINDOW, "getDecorView", VIEW, &[])),
        Part::Is(0x0000),
        Part::Is(0x000c), // move-result-object v0
        Part::Is(0x1152), // iget v1, v1
        Part::Field(bars),
        Part::Is(0x206e), // invoke-virtual {v0, v1}
        Part::Method(method(VIEW, "setSystemUiVisibility", VOID, &[INT])),
        Part::Is(0x0010),
        Part::Is(0x000e), // return-void
    ];
    // const/4 v0, 0; return-object v0
    let bound = vec![Part::Is(0x0012), Part::Is(0x0011)];
    // sput-object v0; const/4 v0, 2 (START_NOT_STICKY: a call does not come back with a new process); return v0
    let started = vec![Part::Is(0x0069), Part::Field(call), Part::Is(0x2012), Part::Is(0x000f)];
    [
        Class {
            name: activity,
            parent: NATIVE_ACTIVITY,
            interfaces: vec![RUNNABLE],
            statics: vec![call],
            fields: vec![answer, bars, opened, request, restored, result],
            constructor: constructor(activity, NATIVE_ACTIVITY),
            methods: vec![
                Code {
                    method: method(activity, "onActivityResult", VOID, &[INT, INT, INTENT]),
                    access: PROTECTED,
                    registers: 4,
                    locals: 0,
                    passes: 0,
                    parts: answered,
                },
                Code { method: method(activity, "onCreate", VOID, &[BUNDLE]), access: PROTECTED, registers: 2, locals: 0, passes: 2, parts: created },
                Code {
                    method: method(activity, "onNewIntent", VOID, &[INTENT]),
                    access: PROTECTED,
                    registers: 2,
                    locals: 0,
                    passes: 0,
                    parts: opened_again,
                },
                Code { method: method(activity, "run", VOID, &[]), access: PUBLIC, registers: 2, locals: 1, passes: 2, parts: set_bars },
            ],
        },
        Class {
            name: service,
            parent: SERVICE,
            interfaces: Vec::new(),
            statics: Vec::new(),
            fields: Vec::new(),
            constructor: constructor(service, SERVICE),
            methods: vec![
                Code { method: method(service, "onBind", BINDER, &[INTENT]), access: PUBLIC, registers: 2, locals: 0, passes: 0, parts: bound },
                Code {
                    method: method(service, "onStartCommand", INT, &[INTENT, INT, INT]),
                    access: PUBLIC,
                    registers: 4,
                    locals: 0,
                    passes: 0,
                    parts: started,
                },
            ],
        },
    ]
}

fn short(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&(value as u16).to_le_bytes());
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

/// The checksum of the format (Adler-32).
fn adler32(data: &[u8]) -> u32 {
    let (a, b) = data.iter().fold((1u32, 0u32), |(a, b), &byte| {
        let a = (a + u32::from(byte)) % 65_521;
        (a, (b + a) % 65_521)
    });
    b << 16 | a
}

/// Where `item` is in its table. The tables are made of everything the classes name, so it is there.
fn place<T: PartialEq>(table: &[T], item: &T) -> u32 {
    table.iter().position(|other| other == item).map_or(NONE, |at| at as u32)
}

/// The tables of the format, each sorted and without repeats.
struct Tables<'a> {
    strings: Vec<String>,
    types: Vec<&'a str>,
    shapes: Vec<Shape<'a>>,
    fields: Vec<Field<'a>>,
    methods: Vec<Method<'a>>,
}

impl<'a> Tables<'a> {
    fn of(classes: &[Class<'a>]) -> Self {
        let (mut fields, mut methods) = (BTreeSet::new(), BTreeSet::new());
        for class in classes {
            fields.extend(class.statics.iter().chain(&class.fields));
            for code in std::iter::once(&class.constructor).chain(&class.methods) {
                methods.insert(code.method);
                for part in &code.parts {
                    match *part {
                        Part::Is(_) => {}
                        Part::Method(method) => drop(methods.insert(method)),
                        Part::Field(field) => drop(fields.insert(field)),
                    }
                }
            }
        }
        let shapes: BTreeSet<Shape<'a>> = methods.iter().map(|method| method.shape).collect();
        let mut types: BTreeSet<&str> = classes.iter().flat_map(|class| [class.name, class.parent]).collect();
        types.extend(classes.iter().flat_map(|class| &class.interfaces));
        types.extend(fields.iter().flat_map(|field| [field.class, field.kind]));
        types.extend(methods.iter().map(|method| method.class));
        types.extend(shapes.iter().flat_map(|shape| shape.takes.iter().chain([&shape.returns])));
        let mut strings: BTreeSet<String> = types.iter().map(|&name| name.to_owned()).collect();
        strings.extend(shapes.iter().map(Shape::short));
        strings.extend(fields.iter().map(|field| field.name).chain(methods.iter().map(|method| method.name)).map(str::to_owned));
        Self {
            strings: strings.into_iter().collect(),
            types: types.into_iter().collect(),
            shapes: shapes.into_iter().collect(),
            fields: fields.into_iter().collect(),
            methods: methods.into_iter().collect(),
        }
    }

    fn string(&self, text: &str) -> u32 {
        place(&self.strings, &text.to_owned())
    }

    fn kind(&self, name: &str) -> u32 {
        place(&self.types, &name)
    }

    /// Write one method's code and say where it is.
    fn code(&self, out: &mut Vec<u8>, code: &Code<'_>) -> u32 {
        let at = align(out);
        for value in [code.registers, code.registers - code.locals, code.passes, 0] {
            short(out, value.into());
        }
        word(out, 0);
        word(out, code.parts.len() as u32);
        for part in &code.parts {
            let value = match part {
                Part::Is(value) => u32::from(*value),
                Part::Method(method) => place(&self.methods, method),
                Part::Field(field) => place(&self.fields, field),
            };
            short(out, value);
        }
        at
    }

    /// Write what a class consists of. Places are counted from the one before. `codes`: where its methods' code is, the
    /// constructor's first.
    fn class(&self, out: &mut Vec<u8>, class: &Class<'_>, codes: &[u32]) {
        for count in [class.statics.len(), class.fields.len(), 1, class.methods.len()] {
            uleb(out, count as u32);
        }
        for (fields, access) in [(&class.statics, PUBLIC | STATIC | VOLATILE), (&class.fields, PUBLIC | VOLATILE)] {
            let mut before = 0;
            for field in fields {
                let at = place(&self.fields, field);
                uleb(out, at - before);
                uleb(out, access);
                before = at;
            }
        }
        let mut before = 0;
        for (index, (code, at)) in std::iter::once(&class.constructor).chain(&class.methods).zip(codes).enumerate() {
            let method = place(&self.methods, &code.method);
            // The constructor is a list of its own.
            uleb(out, if index < 2 { method } else { method - before });
            uleb(out, code.access);
            uleb(out, *at);
            before = method;
        }
    }
}

/// `classes.dex`: the classes [`ACTIVITY`] and [`CALL_SERVICE`]. The same bytes every time.
pub fn classes() -> Vec<u8> {
    let (activity, service) = (descriptor(ACTIVITY), descriptor(CALL_SERVICE));
    let classes = app(&activity, &service);
    let all = Tables::of(&classes);

    // (kind in the map at the end, how many, where), in the order they lie in the file.
    let mut map: Vec<(u32, u32, u32)> = vec![(0x0000, 1, 0)];
    let mut at = HEADER_SIZE;
    let counts =
        [(all.strings.len(), 4), (all.types.len(), 4), (all.shapes.len(), 12), (all.fields.len(), 8), (all.methods.len(), 8), (classes.len(), 32)];
    for (kind, (count, size)) in (1..).zip(counts) {
        map.push((kind, count as u32, at));
        at += count as u32 * size;
    }
    let data_at = at;

    // What the tables point to. `file` starts with room for the header and the tables.
    let mut file = vec![0; data_at as usize];
    let codes: Vec<Vec<u32>> = classes
        .iter()
        .map(|class| std::iter::once(&class.constructor).chain(&class.methods).map(|code| all.code(&mut file, code)).collect())
        .collect();
    map.push((0x2001, codes.iter().map(Vec::len).sum::<usize>() as u32, codes[0][0]));
    // Lists of types: what each shape takes, then the interfaces of each class.
    let mut lists: Vec<u32> = all
        .shapes
        .iter()
        .map(|shape| shape.takes)
        .chain(classes.iter().map(|class| class.interfaces.as_slice()))
        .map(|types| {
            if types.is_empty() {
                return 0;
            }
            let at = align(&mut file);
            word(&mut file, types.len() as u32);
            types.iter().for_each(|name| short(&mut file, all.kind(name)));
            at
        })
        .collect();
    let written = || lists.iter().copied().filter(|&at| at != 0);
    map.push((0x1001, written().count() as u32, written().min().unwrap_or_default()));
    let interfaces = lists.split_off(all.shapes.len());
    let texts: Vec<u32> = all
        .strings
        .iter()
        .map(|text| {
            let at = file.len() as u32;
            uleb(&mut file, text.len() as u32);
            file.extend_from_slice(text.as_bytes());
            file.push(0);
            at
        })
        .collect();
    map.push((0x2002, texts.len() as u32, texts[0]));
    let bodies: Vec<u32> = classes
        .iter()
        .zip(&codes)
        .map(|(class, codes)| {
            let at = file.len() as u32;
            all.class(&mut file, class, codes);
            at
        })
        .collect();
    map.push((0x2000, bodies.len() as u32, bodies[0]));
    let map_at = align(&mut file);
    map.push((0x1000, 1, map_at));
    word(&mut file, map.len() as u32);
    for &(kind, count, start) in &map {
        // The kind is two bytes and two that are not used.
        [kind, count, start].into_iter().for_each(|value| word(&mut file, value));
    }

    // The tables.
    let mut tables = Vec::new();
    texts.iter().for_each(|&at| word(&mut tables, at));
    all.types.iter().for_each(|name| word(&mut tables, all.string(name)));
    for (shape, &list) in all.shapes.iter().zip(&lists) {
        [all.string(&shape.short()), all.kind(shape.returns), list].into_iter().for_each(|value| word(&mut tables, value));
    }
    for field in &all.fields {
        short(&mut tables, all.kind(field.class));
        short(&mut tables, all.kind(field.kind));
        word(&mut tables, all.string(field.name));
    }
    for method in &all.methods {
        short(&mut tables, all.kind(method.class));
        short(&mut tables, place(&all.shapes, &method.shape));
        word(&mut tables, all.string(method.name));
    }
    for ((class, &body), &interfaces) in classes.iter().zip(&bodies).zip(&interfaces) {
        [all.kind(class.name), PUBLIC, all.kind(class.parent), interfaces, NONE, 0, body, 0].into_iter().for_each(|value| word(&mut tables, value));
    }
    file[HEADER_SIZE as usize..data_at as usize].copy_from_slice(&tables);

    // The header; its checksums cover what follows them.
    let mut header = b"dex\n035\0".to_vec();
    header.extend_from_slice(&[0; 24]);
    let size = file.len() as u32;
    [size, HEADER_SIZE, 0x1234_5678, 0, 0, map_at].into_iter().for_each(|value| word(&mut header, value));
    for &(_, count, start) in &map[1..=counts.len()] {
        word(&mut header, count);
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
