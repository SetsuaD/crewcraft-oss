//! @mentions in message text, for notifications. Task T104. The rule itself is `crewcraft_proto::mention`, which the app
//! uses too (T442).

/// The names mentioned in `text`, lowercased, without duplicates, in first-seen order.
pub fn mentions(text: &str) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    crewcraft_proto::mention::mentions(text).into_iter().map(|(_, name)| name).filter(|name| seen.insert(name.clone())).collect()
}
