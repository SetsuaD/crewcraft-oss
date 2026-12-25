//! What an entry says, for each system. Pure text: nothing here touches a disk or a registry, so every system's
//! entry is checked by the tests wherever they run.
//!
//! Owns: the quoting each format needs so that a program path with spaces, quotes or other marks starts that program
//! and nothing else. A path a format cannot carry is refused with the reason, never written in part. Called by:
//! `Autostart`. Calls: nothing.

use std::fmt::Write;
use std::path::Path;

/// The launch agent's label on macOS: the app's bundle identifier (`xtask/src/macos.rs`).
pub const LABEL: &str = "io.github.setsuad.crewcraft";

/// `program` as text an entry can carry: a full path, in Unicode, with no control character.
fn text(program: &Path) -> Result<&str, String> {
    let path = program.to_str().ok_or("this program's path is not Unicode text")?;
    if !program.is_absolute() {
        return Err("this program's path is not a full path".to_owned());
    }
    if path.chars().any(char::is_control) {
        return Err("this program's path has a control character in it".to_owned());
    }
    Ok(path)
}

/// The XDG autostart entry (Desktop Entry Specification, "The Exec key"). The path is one quoted argument: inside the
/// quotes `"`, `` ` ``, `$` and `\` take a backslash, every backslash is doubled again because `Exec` is a string
/// value, and `%` is doubled so it is not read as a field code.
pub fn desktop_entry(program: &Path) -> Result<String, String> {
    let mut exec = String::new();
    for c in text(program)?.chars() {
        match c {
            '\\' => exec.push_str(r"\\\\"),
            '"' | '`' | '$' => {
                exec.push_str(r"\\");
                exec.push(c);
            }
            '%' => exec.push_str("%%"),
            _ => exec.push(c),
        }
    }
    Ok(format!("[Desktop Entry]\nType=Application\nName=CrewCraft\nExec=\"{exec}\"\nTerminal=false\n"))
}

/// The launch agent (a property list) that starts `program` when its person logs in to macOS.
pub fn launch_agent(program: &Path) -> Result<String, String> {
    let mut path = String::new();
    for c in text(program)?.chars() {
        match c {
            '&' => path.push_str("&amp;"),
            '<' => path.push_str("&lt;"),
            '>' => path.push_str("&gt;"),
            _ => path.push(c),
        }
    }
    let mut plist = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    plist.push_str("<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n");
    plist.push_str("<plist version=\"1.0\">\n<dict>\n");
    let _ = writeln!(plist, "\t<key>Label</key>\n\t<string>{LABEL}</string>");
    let _ = writeln!(plist, "\t<key>ProgramArguments</key>\n\t<array>\n\t\t<string>{path}</string>\n\t</array>");
    plist.push_str("\t<key>RunAtLoad</key>\n\t<true/>\n\t<key>ProcessType</key>\n\t<string>Interactive</string>\n");
    plist.push_str("</dict>\n</plist>\n");
    Ok(plist)
}

/// The command line of the Windows `Run` value: the path in quotes. Windows allows no quote in a file name, so a
/// path with one is refused.
pub fn run_command(program: &Path) -> Result<String, String> {
    let path = text(program)?;
    if path.contains('"') {
        return Err("this program's path has a quote in it".to_owned());
    }
    Ok(format!("\"{path}\""))
}
