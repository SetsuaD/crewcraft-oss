//! Refused requests of service accounts, counted (task T620j).
//!
//! Owns: the running server's count of the requests it refused on service accounts' connections, by service and by
//! reason, since it started, and the part of the health report that shows it. A service is another program: when it
//! is refused over and over (it posts to a room it was taken out of, it asks for what a service may not), nobody is
//! looking at a screen that says so. The count makes that visible to whoever runs `health`.
//! Called by: `stored_device_auth` (one count for each refusal a service's connection was answered), and `health`.
//! Does not own: which requests are refused (`crewcraft_server_core::connection`, `service_post`).
//!
//! The counts are in memory only, on purpose. A refusal is not rate-limited, so a line on disk for each would let a
//! looping program grow a file without end. The table itself cannot grow that way: its rows are the services the
//! owner made times the refusal codes the server has, both small.

use std::collections::BTreeMap;
use std::sync::Mutex;

use crewcraft_server_core::dispatch::{
    E_ACTIVITY_POSITION, E_BAD_FILE, E_BAD_KEY, E_BAD_NAME, E_BAD_TEXT, E_CONFLICT, E_NO_STORAGE, E_NO_SUCH_MESSAGE, E_NO_SUCH_PERSON,
    E_NO_SUCH_ROOM, E_NOT_ALLOWED, E_OVER_QUOTA, E_RATE_LIMITED, E_ROOM_FULL, E_TOO_MANY_ROOMS,
};
use serde_json::{Map, Value};

/// Refusals by service name and refusal code.
#[derive(Debug, Default)]
pub struct ServiceRefusals(Mutex<BTreeMap<String, BTreeMap<u16, u64>>>);

/// What `health` shows: for each service that fits, its refusals by reason, and how many services did not fit.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Shown {
    pub services: Vec<(String, Vec<(String, u64)>)>,
    pub not_shown: usize,
}

impl ServiceRefusals {
    /// One more request of `service` refused with `code`.
    pub fn count(&self, service: &str, code: u16) {
        // A count is never worth stopping a connection for: with the table unusable, nothing is counted.
        if let Ok(mut table) = self.0.lock() {
            let seen = table.entry(service.to_owned()).or_default().entry(code).or_insert(0);
            *seen = seen.saturating_add(1);
        }
    }

    /// The counts for a health report whose JSON form (`Shown::json`) is at most `budget` bytes: the services with
    /// the most refusals first, and the rest counted instead of shown.
    pub fn shown(&self, budget: usize) -> Shown {
        let Ok(table) = self.0.lock() else {
            return Shown::default();
        };
        let mut services: Vec<(String, Vec<(String, u64)>)> =
            table.iter().map(|(service, codes)| (service.clone(), codes.iter().map(|(code, seen)| (reason(*code), *seen)).collect())).collect();
        drop(table);
        let total = |reasons: &[(String, u64)]| reasons.iter().fold(0_u64, |sum, (_, seen)| sum.saturating_add(*seen));
        services.sort_by(|a, b| total(&b.1).cmp(&total(&a.1)).then_with(|| a.0.cmp(&b.0)));
        let mut shown = Shown { services, not_shown: 0 };
        while shown.json().to_string().len() > budget && shown.services.pop().is_some() {
            shown.not_shown += 1;
        }
        shown
    }
}

impl Shown {
    /// `{"<service>": {"<reason>": count, ...}, ...}`.
    pub fn json(&self) -> Value {
        let services = self.services.iter().map(|(service, reasons)| {
            let reasons: Map<String, Value> = reasons.iter().map(|(reason, seen)| (reason.clone(), Value::from(*seen))).collect();
            (service.clone(), Value::Object(reasons))
        });
        Value::Object(services.collect())
    }

    /// Read what `json` wrote. Anything else is `None`.
    pub fn from_json(value: &Value, not_shown: usize) -> Option<Self> {
        let mut services = Vec::new();
        for (service, reasons) in value.as_object()? {
            let mut counts = Vec::new();
            for (reason, seen) in reasons.as_object()? {
                counts.push((reason.clone(), seen.as_u64()?));
            }
            services.push((service.clone(), counts));
        }
        Some(Self { services, not_shown })
    }
}

/// A refusal code in words, for the report. A code with no name here is shown by its number, so a new code is never
/// hidden.
pub fn reason(code: u16) -> String {
    match code {
        E_NO_SUCH_ROOM => "no_such_room".to_owned(),
        E_RATE_LIMITED => "rate_limited".to_owned(),
        E_NOT_ALLOWED => "not_allowed".to_owned(),
        E_BAD_TEXT => "bad_text".to_owned(),
        E_NO_STORAGE => "no_storage".to_owned(),
        E_BAD_FILE => "bad_file".to_owned(),
        E_OVER_QUOTA => "over_quota".to_owned(),
        E_CONFLICT => "conflict".to_owned(),
        E_BAD_KEY => "bad_key".to_owned(),
        E_NO_SUCH_MESSAGE => "no_such_message".to_owned(),
        E_ACTIVITY_POSITION => "past_end".to_owned(),
        E_NO_SUCH_PERSON => "no_such_person".to_owned(),
        E_BAD_NAME => "bad_name".to_owned(),
        E_TOO_MANY_ROOMS => "too_many_rooms".to_owned(),
        E_ROOM_FULL => "room_full".to_owned(),
        other => format!("code_{other}"),
    }
}

#[cfg(test)]
mod tests {
    use super::{ServiceRefusals, Shown};

    #[test]
    fn services_that_do_not_fit_are_counted_instead_of_shown() {
        let refusals = ServiceRefusals::default();
        for (service, times) in [("quiet", 1), ("loud", 5), ("middle", 3)] {
            for _ in 0..times {
                refusals.count(service, 3);
            }
        }
        let all = refusals.shown(usize::MAX);
        let names = |shown: &Shown| shown.services.iter().map(|(service, _)| service.clone()).collect::<Vec<_>>();
        assert_eq!((names(&all), all.not_shown), (vec!["loud".to_owned(), "middle".to_owned(), "quiet".to_owned()], 0));
        // One byte too few for all three: the one with the fewest refusals is the one left out.
        let cut = refusals.shown(all.json().to_string().len() - 1);
        assert_eq!((names(&cut), cut.not_shown), (vec!["loud".to_owned(), "middle".to_owned()], 1));
        assert!(cut.json().to_string().len() < all.json().to_string().len());
        let none = refusals.shown(0);
        assert_eq!((names(&none), none.not_shown), (Vec::new(), 3));
        // What the server sends is what the command reads.
        assert_eq!(Shown::from_json(&cut.json(), cut.not_shown), Some(cut));
    }
}
