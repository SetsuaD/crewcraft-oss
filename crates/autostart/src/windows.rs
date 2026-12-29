//! The entry as the value `CrewCraft` under the person's own `Run` key, which Windows reads when they sign in.
//!
//! Owns: reading, writing and removing that one value. It is under `HKEY_CURRENT_USER`: no other account is touched
//! and nothing needs elevation. Called by: `Autostart`. Calls: `winreg`.

use std::io::ErrorKind;

use winreg::RegKey;
use winreg::enums::HKEY_CURRENT_USER;

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const NAME: &str = "CrewCraft";

/// Whether the value is exactly `wanted`.
pub fn is(wanted: &str) -> Result<bool, String> {
    let key = match RegKey::predef(HKEY_CURRENT_USER).open_subkey(RUN) {
        Ok(key) => key,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(problem(&error)),
    };
    match key.get_value::<String, _>(NAME) {
        Ok(found) => Ok(found == wanted),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(problem(&error)),
    }
}

pub fn write(wanted: &str) -> Result<(), String> {
    let (key, _) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(RUN).map_err(|error| problem(&error))?;
    key.set_value(NAME, &wanted).map_err(|error| problem(&error))
}

pub fn remove() -> Result<(), String> {
    let key = match RegKey::predef(HKEY_CURRENT_USER).create_subkey(RUN) {
        Ok((key, _)) => key,
        Err(error) => return Err(problem(&error)),
    };
    match key.delete_value(NAME) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(problem(&error)),
        _ => Ok(()),
    }
}

fn problem(error: &std::io::Error) -> String {
    format!("the Run key of this account: {error}")
}
