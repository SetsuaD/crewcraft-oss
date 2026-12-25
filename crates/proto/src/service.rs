//! Service accounts' names and addresses (task T620a; here since task T620g). A service is another program that posts
//! into chat: it has a name, and wherever a person has an email address (a device's user, a room member, a message's
//! author) it has the address `service:<name>`.
//!
//! Owns: what a valid name is, and the one way to turn a name into an address and back. A person's address is a
//! normalized email with exactly one `@`, so the two can never be the same text. An address counts as a service's
//! only when it is exactly the prefix and a valid name; text that merely starts with `service:` does not. The server
//! uses it to name and admit services, and a client to tell a service's messages from a person's.

/// Longest service name, in bytes.
pub const MAX_NAME: usize = 32;
const PREFIX: &str = "service:";

/// 1 to `MAX_NAME` characters of `a-z`, `0-9` and `-`, the first a letter.
pub fn valid_name(name: &str) -> bool {
    name.len() <= MAX_NAME
        && name.starts_with(|first: char| first.is_ascii_lowercase())
        && name.bytes().all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

/// The address of the service `name`.
pub fn address(name: &str) -> String {
    format!("{PREFIX}{name}")
}

/// The service's name, when `address` is a service's address.
pub fn name_of(address: &str) -> Option<&str> {
    address.strip_prefix(PREFIX).filter(|name| valid_name(name))
}

#[cfg(test)]
mod tests {
    use super::{MAX_NAME, address, name_of, valid_name};

    #[test]
    fn a_name_is_lowercase_letters_digits_and_hyphens_and_starts_with_a_letter() {
        for good in ["a", "billing", "ops-notices", "x9", &"a".repeat(MAX_NAME)] {
            assert!(valid_name(good), "{good}");
            assert_eq!(name_of(&address(good)), Some(good));
        }
        for bad in ["", "9x", "-x", "Billing", "a b", "a_b", "a.b", "a@example.org", "service:a", &"a".repeat(MAX_NAME + 1)] {
            assert!(!valid_name(bad), "{bad}");
            assert_eq!(name_of(&address(bad)), None, "{bad}");
        }
        for not_an_address in ["billing", "service:", "service:x@example.org", "Service:billing", " service:billing", "ana@example.org"] {
            assert_eq!(name_of(not_an_address), None, "{not_an_address}");
        }
    }
}
