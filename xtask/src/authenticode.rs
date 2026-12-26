//! Checks that a signed Windows program is the program this build made, with nothing changed but its signature.
//! Task T504.
//!
//! An Authenticode signature is appended to the file as a certificate table (PE format, "The Attribute Certificate
//! Table"), padded to a multiple of 8 bytes. Signing also fills in two header fields: the checksum and the entry that
//! says where the table is. [`check_signed`] allows exactly those differences, so `dist` can pack a client that was
//! signed elsewhere without trusting where the file came from. It does not check who signed it, or that the signature
//! is valid: `signtool verify` and `osslsigncode verify` do that (docs/RELEASE.md).
//!
//! Called by: `dist` (`--signed-windows-client`). Calls: nothing.

use std::ops::Range;

use crate::{Error, Result};

/// What a certificate table entry starts with: its length, revision 2.0, and the PKCS #7 signed-data type.
const ENTRY_HEADER: usize = 8;
const REVISION_2: u16 = 0x0200;
const PKCS_SIGNED_DATA: u16 = 0x0002;
/// The certificate table starts at a multiple of this.
const TABLE_ALIGN: usize = 8;

fn word(data: &[u8], at: usize) -> Option<usize> {
    let bytes: [u8; 4] = data.get(at..at.checked_add(4)?)?.try_into().ok()?;
    usize::try_from(u32::from_le_bytes(bytes)).ok()
}

fn half(data: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(data.get(at..at.checked_add(2)?)?.try_into().ok()?))
}

/// Where a 64-bit PE file keeps what signing changes.
struct Fields {
    checksum: Range<usize>,
    /// The certificate table's directory entry: the table's file offset, then its size.
    directory: Range<usize>,
}

fn fields(data: &[u8]) -> Option<Fields> {
    if data.get(..2)? != b"MZ" {
        return None;
    }
    let header = word(data, 0x3c)?;
    if data.get(header..header.checked_add(4)?)? != b"PE\0\0" {
        return None;
    }
    // The optional header follows the 4-byte signature and the 20-byte file header; 0x20b marks a 64-bit image.
    let optional = header.checked_add(24)?;
    let directories = word(data, optional.checked_add(108)?)?;
    if half(data, optional)? != 0x020b || directories < 5 {
        return None;
    }
    let (checksum, directory) = (optional + 64, optional + 112 + 4 * 8);
    (directory + 8 <= data.len()).then_some(Fields { checksum: checksum..checksum + 4, directory: directory..directory + 8 })
}

/// The certificate table of `data` as `(offset, size)`, `(0, 0)` when it has none.
fn table(data: &[u8], what: &str) -> Result<(Fields, usize, usize)> {
    let fields = fields(data).ok_or_else(|| Error::new(format!("{what} is not a 64-bit Windows program")))?;
    let (offset, size) = (word(data, fields.directory.start), word(data, fields.directory.start + 4));
    Ok((fields, offset.unwrap_or(0), size.unwrap_or(0)))
}

/// Fails unless `signed` ends with a certificate table. Returns where the table starts.
pub fn signature_start(signed: &[u8]) -> Result<usize> {
    let (_, offset, size) = table(signed, "the signed client")?;
    if size == 0 {
        return Err(Error::new("the client given as signed has no signature"));
    }
    let entry = (word(signed, offset), half(signed, offset.saturating_add(4)), half(signed, offset.saturating_add(6)));
    let whole = matches!(entry, (Some(length), Some(REVISION_2), Some(PKCS_SIGNED_DATA)) if length > ENTRY_HEADER && length <= size);
    if !whole || offset % TABLE_ALIGN != 0 || offset.checked_add(size) != Some(signed.len()) {
        return Err(Error::new("the signed client's certificate table is damaged, or something follows it"));
    }
    Ok(offset)
}

/// Fails unless `signed` is `built` with an Authenticode signature added and nothing else changed.
pub fn check_signed(built: &[u8], signed: &[u8]) -> Result<()> {
    let (fields, _, size) = table(built, "the client this build made")?;
    if size != 0 {
        return Err(Error::new("the client this build made is already signed"));
    }
    let start = signature_start(signed)?;
    let differs = || Error::new("the signed client is not the program this commit builds: sign the crewcraft.exe of this very build");
    if start != built.len().next_multiple_of(TABLE_ALIGN) {
        return Err(differs());
    }
    let (program, padding) = signed.split_at_checked(built.len()).ok_or_else(differs)?;
    let padding = padding.get(..start - built.len()).ok_or_else(differs)?;
    let changed = built
        .iter()
        .zip(program)
        .enumerate()
        .any(|(at, (before, after))| before != after && !fields.checksum.contains(&at) && !fields.directory.contains(&at));
    if changed || padding.iter().any(|byte| *byte != 0) { Err(differs()) } else { Ok(()) }
}
