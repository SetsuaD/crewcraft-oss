//! Which program has what to itself. Only between the programs that come through this server: nobody else hears of it.

use std::io;
use std::time::{Duration, Instant};

use crate::paths::{is_in, same};
use crate::tree::Names;

const MAX_LOCKS: usize = 1000;
/// The longest a program has something without asking again.
const LONGEST: Duration = Duration::from_secs(3600);

#[derive(Clone)]
pub(crate) struct Lock {
    pub(crate) path: Vec<String>,
    pub(crate) token: String,
    /// Whether it holds for what is in the folder too.
    pub(crate) deep: bool,
    pub(crate) lasts: Duration,
    until: Instant,
}

#[derive(Default)]
pub(crate) struct Locks {
    all: Vec<Lock>,
}

impl Locks {
    /// Those whose time is over go.
    pub(crate) fn tidy(&mut self) {
        let now = Instant::now();
        self.all.retain(|lock| lock.until > now);
    }

    /// The one that holds for `path`.
    pub(crate) fn on(&self, path: &Names) -> Option<&Lock> {
        self.all.iter().find(|lock| lock.holds(path))
    }

    /// Whether who names `tokens` may change `path`, and what is in it.
    pub(crate) fn lets(&self, path: &Names, tokens: &[String]) -> bool {
        self.all.iter().filter(|lock| lock.holds(path) || is_in(&lock.path, path)).all(|lock| tokens.contains(&lock.token))
    }

    /// `None` when there are too many, or somebody has it, or a part of it.
    pub(crate) fn take(&mut self, path: &Names, deep: bool, asked: Duration) -> io::Result<Option<Lock>> {
        let taken = self.all.iter().any(|lock| lock.holds(path) || (deep && is_in(&lock.path, path)));
        if taken || self.all.len() >= MAX_LOCKS {
            return Ok(None);
        }
        let token = format!("opaquelocktoken:{}", crate::secret()?);
        let lasts = asked.min(LONGEST);
        let lock = Lock { path: path.to_vec(), token, deep, lasts, until: Instant::now() + lasts };
        self.all.push(lock.clone());
        Ok(Some(lock))
    }

    /// The lock on `path` with one of `tokens`, from now on for as long as `asked`.
    pub(crate) fn renew(&mut self, path: &Names, tokens: &[String], asked: Duration) -> Option<Lock> {
        let lock = self.all.iter_mut().find(|lock| lock.holds(path) && tokens.contains(&lock.token))?;
        lock.lasts = asked.min(LONGEST);
        lock.until = Instant::now() + lock.lasts;
        Some(lock.clone())
    }

    pub(crate) fn give_back(&mut self, path: &Names, token: &str) -> bool {
        let before = self.all.len();
        self.all.retain(|lock| !(lock.token == token && lock.holds(path)));
        self.all.len() < before
    }

    /// Nothing is at `path` any more.
    pub(crate) fn forget(&mut self, path: &Names) {
        self.all.retain(|lock| !is_in(&lock.path, path));
    }
}

impl Lock {
    fn holds(&self, path: &Names) -> bool {
        same(&self.path, path) || (self.deep && is_in(path, &self.path))
    }
}

/// How long a `Timeout` header asks for.
pub(crate) fn asked(header: Option<&str>) -> Duration {
    let first = header.and_then(|value| value.split(',').next()).map(str::trim);
    let seconds = first.and_then(|value| value.strip_prefix("Second-")).and_then(|value| value.parse().ok());
    seconds.map_or(LONGEST, |seconds: u64| Duration::from_secs(seconds.max(1)))
}
