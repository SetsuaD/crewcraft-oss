//! Who sees what on a connection that does not carry everything (docs/CALLS.md, task T463): what it carries, shared among
//! the pictures sent to one participant. The media server cannot make a picture smaller. It tells whoever sends one what
//! the others can take, down to a floor; somebody who cannot take even that does not get the picture, and the others keep
//! it as it is.

/// What a picture takes, in bits a second.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Needs {
    /// Less than this is asked of nobody.
    least: u32,
    most: u32,
}

impl Needs {
    /// `only`: nobody else sees it, so it becomes as small as they need it. One that `waits` for room comes back when there
    /// is some more than it needs: it would go again soon.
    pub(crate) fn of(screen: bool, only: bool, waits: bool) -> Self {
        let (least, most) = match (screen, only) {
            (true, true) => (120_000, 2_500_000),
            (true, false) => (400_000, 2_500_000),
            (false, true) => (60_000, 500_000),
            (false, false) => (160_000, 500_000),
        };
        Self { least: if waits { least / 4 * 5 } else { least }, most }
    }
}

/// `carries` bits a second, shared among pictures that come in the order of their weight. `None` for one that has to wait
/// until there is room.
pub(crate) fn share(carries: u32, pictures: &[Needs]) -> Vec<Option<u32>> {
    let mut left = carries;
    let fits: Vec<bool> = pictures
        .iter()
        .map(|needs| {
            let fits = needs.least <= left;
            left -= if fits { needs.least } else { 0 };
            fits
        })
        .collect();
    let more = |needs: &Needs| u64::from(needs.most.saturating_sub(needs.least));
    let all: u64 = pictures.iter().zip(&fits).filter(|(_, fits)| **fits).map(|(needs, _)| more(needs)).sum();
    let part =
        |needs: &Needs| u32::try_from((u64::from(left) * more(needs)).checked_div(all).unwrap_or_default().min(more(needs))).unwrap_or_default();
    pictures.iter().zip(fits).map(|(needs, fits)| fits.then(|| needs.least + part(needs))).collect()
}
