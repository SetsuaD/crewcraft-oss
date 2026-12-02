//! Release versions, and how each package format writes them.
//!
//! What people install and run (the desktop app and the server, built by `cargo xtask dist`) carries a **date
//! version**: the America/Chicago calendar day of the commit being built, `YEAR.MONTH.DAY` without leading zeros, such
//! as `2026.12.2`. [`from_commit_time`] derives it from the commit's committer time, so every rebuild of one commit gets
//! the same version, whatever the build machine's clock or time zone says. Debian and the asset names write it as it
//! is. Windows Installer compares three numbers with the first two at most 255, so the MSI ProductVersion (and the
//! macOS `CFBundleVersion`, which follows it) is the year minus 2000, the month and the day: `2026.12.2` is `26.12.2`,
//! which is larger than every earlier version, the old `0.1.201` included, and smaller than every later day.
//!
//! The older form `MAJOR.MINOR.PATCH` or `MAJOR.MINOR.PATCH-STAGE.N` with STAGE `alpha`, `beta` or `rc` is still
//! parsed, for the phone builds and release manifests that are given a version by hand. Debian writes its pre-release
//! with `~` so that it sorts before the release. The MSI packs the patch and the pre-release into the build number:
//! `PATCH * 1000 + STAGE`, where STAGE is `100 + N` for alpha, `200 + N` for beta, `300 + N` for rc and `900` for the
//! release. `0.1.0-beta.1` becomes `0.1.201` and `0.1.0` becomes `0.1.900`.
//!
//! A version whose first number is above 255 is a date version; one up to 255 is the older form.

use std::fmt;

use chrono::{DateTime, Datelike, NaiveDate, NaiveDateTime, TimeDelta, Weekday};

use crate::{Error, Result};

/// The environment variable `cargo xtask` sets for the builds it runs: the binaries print its value for `--version`
/// (and the Windows resource carries it), falling back to the workspace version `0.0.0` when it is not set, so an
/// unstamped build is obvious.
pub const VERSION_ENV: &str = "CREWCRAFT_VERSION";
/// The first year a date version can carry: the America/Chicago daylight-saving rule encoded here holds from 2007.
pub const FIRST_DATE_YEAR: u32 = 2007;
/// The last year: the MSI ProductVersion's first number is the year minus 2000, and Windows Installer allows 255.
pub const LAST_DATE_YEAR: u32 = 2255;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Stage {
    Alpha,
    Beta,
    Rc,
}

impl Stage {
    fn name(self) -> &'static str {
        match self {
            Stage::Alpha => "alpha",
            Stage::Beta => "beta",
            Stage::Rc => "rc",
        }
    }
}

/// A parsed release version.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
    /// The pre-release stage and its number, or `None` for a release.
    pub pre: Option<(Stage, u32)>,
}

/// The largest patch number the MSI build number can carry (`64 * 1000 + 900 <= 65535`).
pub const MAX_PATCH: u32 = 64;
/// The largest pre-release number (`N` in `beta.N`).
pub const MAX_PRE: u32 = 99;

fn number(text: &str, what: &str, whole: &str) -> Result<u32> {
    let valid = !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()) && (text == "0" || !text.starts_with('0'));
    if !valid {
        return Err(Error::new(format!("version {whole:?}: the {what} must be a number without leading zeros")));
    }
    text.parse::<u32>().map_err(|_| Error::new(format!("version {whole:?}: the {what} is too large")))
}

impl Version {
    /// Parses a date version `YEAR.MONTH.DAY` (a real calendar day, the year from 2007 to 2255, no pre-release), or
    /// `MAJOR.MINOR.PATCH` or `MAJOR.MINOR.PATCH-(alpha|beta|rc).N` within the limits every package format can carry
    /// (major and minor at most 255, patch at most 64, N at most 99).
    pub fn parse(text: &str) -> Result<Version> {
        let (core, pre) = match text.split_once('-') {
            Some((core, pre)) => (core, Some(pre)),
            None => (text, None),
        };
        let parts: Vec<&str> = core.split('.').collect();
        let [major, minor, patch] = parts.as_slice() else {
            return Err(Error::new(format!("version {text:?}: expected MAJOR.MINOR.PATCH, optionally -alpha.N, -beta.N or -rc.N")));
        };
        let major = number(major, "major number", text)?;
        let minor = number(minor, "minor number", text)?;
        let patch = number(patch, "patch number", text)?;
        if major > 255 {
            return Version::date(major, minor, patch, pre.is_some(), text);
        }
        if minor > 255 {
            return Err(Error::new(format!("version {text:?}: major and minor must be at most 255 (Windows Installer)")));
        }
        if patch > MAX_PATCH {
            return Err(Error::new(format!("version {text:?}: the patch number must be at most {MAX_PATCH} (Windows Installer)")));
        }
        let pre = match pre {
            None => None,
            Some(pre) => {
                let Some((stage, n)) = pre.split_once('.') else {
                    return Err(Error::new(format!("version {text:?}: the pre-release must be alpha.N, beta.N or rc.N")));
                };
                let stage = match stage {
                    "alpha" => Stage::Alpha,
                    "beta" => Stage::Beta,
                    "rc" => Stage::Rc,
                    _ => return Err(Error::new(format!("version {text:?}: the pre-release must be alpha.N, beta.N or rc.N"))),
                };
                let n = number(n, "pre-release number", text)?;
                if n > MAX_PRE {
                    return Err(Error::new(format!("version {text:?}: the pre-release number must be at most {MAX_PRE}")));
                }
                Some((stage, n))
            }
        };
        Ok(Version { major, minor, patch, pre })
    }

    fn date(year: u32, month: u32, day: u32, pre: bool, text: &str) -> Result<Version> {
        if !(FIRST_DATE_YEAR..=LAST_DATE_YEAR).contains(&year) {
            return Err(Error::new(format!(
                "version {text:?}: a first number above 255 is a date version, whose year must be {FIRST_DATE_YEAR} to {LAST_DATE_YEAR}"
            )));
        }
        if pre {
            return Err(Error::new(format!("version {text:?}: a date version has no pre-release")));
        }
        let valid = i32::try_from(year).ok().and_then(|year| NaiveDate::from_ymd_opt(year, month, day)).is_some();
        if !valid {
            return Err(Error::new(format!("version {text:?}: YEAR.MONTH.DAY must be a real calendar day")));
        }
        Ok(Version { major: year, minor: month, patch: day, pre: None })
    }

    /// True for a date version (`YEAR.MONTH.DAY`).
    pub fn is_date(&self) -> bool {
        self.major > 255
    }

    /// The version as Debian writes it: `0.1.0~beta.1`, which sorts before `0.1.0`.
    pub fn debian(&self) -> String {
        match self.pre {
            None => format!("{}.{}.{}", self.major, self.minor, self.patch),
            Some((stage, n)) => format!("{}.{}.{}~{}.{n}", self.major, self.minor, self.patch, stage.name()),
        }
    }

    /// The stage number the MSI build number and the Android version code end in: `100 + N` for alpha, `200 + N`
    /// for beta, `300 + N` for rc and `900` for the release.
    pub fn stage_number(&self) -> u32 {
        match self.pre {
            None => 900,
            Some((Stage::Alpha, n)) => 100 + n,
            Some((Stage::Beta, n)) => 200 + n,
            Some((Stage::Rc, n)) => 300 + n,
        }
    }

    /// The MSI ProductVersion (see the module comment): `2026.12.2` is `26.12.2`, `0.1.0-beta.1` is `0.1.201`.
    pub fn msi_product_version(&self) -> String {
        if self.is_date() {
            return format!("{}.{}.{}", self.major - 2000, self.minor, self.patch);
        }
        format!("{}.{}.{}", self.major, self.minor, self.patch * 1000 + self.stage_number())
    }

    /// The Android `versionCode`, the number Android compares to decide whether an APK is an upgrade:
    /// `MAJOR * 10_000_000 + MINOR * 100_000 + PATCH * 1000 + STAGE` (STAGE as in [`Version::stage_number`]), so
    /// `0.1.0-beta.1` is `100201` and `1.2.3` is `10203900`, and a later release always has a larger code. The digits
    /// leave room for a minor number up to 99 and a major number up to 209 (Google Play takes codes up to
    /// 2100000000); a version outside that, a date version included, is refused.
    pub fn android_version_code(&self) -> Result<u32> {
        if self.minor > 99 || self.major > 209 {
            return Err(Error::new(format!("version {self}: an Android version code needs a minor number up to 99 and a major number up to 209")));
        }
        Ok(self.major * 10_000_000 + self.minor * 100_000 + self.patch * 1000 + self.stage_number())
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)?;
        if let Some((stage, n)) = self.pre {
            write!(f, "-{}.{n}", stage.name())?;
        }
        Ok(())
    }
}

/// The first moment of daylight saving time in America/Chicago in `year`, and the moment it ends, in UTC. Since 2007
/// (the US Energy Policy Act of 2005, as the IANA time zone database records it) it starts on the second Sunday in
/// March at 2:00 standard time (08:00 UTC) and ends on the first Sunday in November at 2:00 daylight time (07:00 UTC).
fn chicago_daylight_saving(year: i32) -> Option<(NaiveDateTime, NaiveDateTime)> {
    let start = NaiveDate::from_weekday_of_month_opt(year, 3, Weekday::Sun, 2)?.and_hms_opt(8, 0, 0)?;
    let end = NaiveDate::from_weekday_of_month_opt(year, 11, Weekday::Sun, 1)?.and_hms_opt(7, 0, 0)?;
    Some((start, end))
}

/// The America/Chicago wall-clock time of a moment given as seconds since 1970 UTC: UTC-5 during daylight saving
/// time, UTC-6 otherwise. Moments before 2007, when other rules applied, are refused.
pub fn chicago_local_time(unix_seconds: i64) -> Result<NaiveDateTime> {
    let utc = DateTime::from_timestamp(unix_seconds, 0).ok_or_else(|| Error::new(format!("{unix_seconds} is not a valid time")))?.naive_utc();
    if !u32::try_from(utc.year()).is_ok_and(|year| year >= FIRST_DATE_YEAR) {
        return Err(Error::new(format!("{utc} UTC is before {FIRST_DATE_YEAR}, when the America/Chicago rule used here starts")));
    }
    let (start, end) = chicago_daylight_saving(utc.year()).ok_or_else(|| Error::new(format!("no daylight saving dates for {}", utc.year())))?;
    let offset = if start <= utc && utc < end { -5 } else { -6 };
    utc.checked_add_signed(TimeDelta::hours(offset)).ok_or_else(|| Error::new(format!("{utc} UTC is out of range")))
}

/// The date version of a commit whose committer time is `unix_seconds`: its America/Chicago calendar day, such as
/// `2026.12.2`.
pub fn from_commit_time(unix_seconds: i64) -> Result<Version> {
    let day = chicago_local_time(unix_seconds)?.date();
    let year = u32::try_from(day.year()).map_err(|_| Error::new(format!("{day} has no date version")))?;
    Version::date(year, day.month(), day.day(), false, &day.to_string())
}
