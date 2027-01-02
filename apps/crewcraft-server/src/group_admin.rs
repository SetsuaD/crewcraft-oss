//! The operator's operations on named groups of people (task T520): put a person in one, or take them out. The lists of
//! them are `room_admin::List`.
//!
//! Owns: these operations on open stores, their lines in the audit log, and the sentence an operator reads when one is
//! refused; and that no group takes a name that already mentions somebody (`named_like`). Called by: the commands in `main`
//! when no server runs, and by `control` for a running server, so both answer alike. An administrator who changes a group in
//! the app is in `administration`. Does not own: the other rules (`people_groups`).
//!
//! Each change leaves one line in the audit log, a refusal or a change that was made before none:
//! - `group.add <group> <person>`
//! - `group.remove <group> <person>`

use crewcraft_server_core::account_store::{AccountStore, AppendLog};
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::new_room::Accounts;
use crewcraft_server_core::people_groups::GroupError;

use crate::service_admin::Record;

/// Whoever a message mentions with `name`, which no new group can take then.
pub(crate) fn named_like<L: AppendLog>(accounts: &AccountStore<L>, rooms: &DurableServer, name: &str) -> Option<String> {
    let taken = |person: &&str| person.split_once('@').is_some_and(|(local, _)| local.eq_ignore_ascii_case(name));
    let is_new = !rooms.server().groups().contains_key(name);
    accounts.emails().chain(accounts.expected()).find(|person| is_new && taken(person)).map(str::to_owned)
}

/// Put `person` in the group `name`, or with `on` off take them out. `Ok(false)` when it was so already.
pub fn change<L: AppendLog>(
    accounts: &AccountStore<L>,
    rooms: &mut DurableServer,
    record: Record<'_>,
    name: &str,
    person: &str,
    on: bool,
) -> Result<bool, String> {
    let name = &name.to_lowercase();
    if on && let Some(person) = named_like(accounts, rooms, name) {
        return Err(format!("@{name} mentions {person}; a group needs another name"));
    }
    let changed = if on {
        rooms.put_in_group(name, person, &Accounts { store: accounts, authorizer: true })
    } else {
        rooms.take_out_of_group(name, person).map_err(GroupError::Durable)
    };
    let changed = changed.map_err(|error| match error {
        GroupError::BadName => {
            format!("{name:?} cannot be a group: use up to 32 of a-z, 0-9, '-' and '_', starting with a letter, and not everyone")
        }
        GroupError::NoSuchPerson => format!("nobody here has the address {person}; invite them or name them with person-add first"),
        GroupError::Full => "there are as many groups, or as many people in this one, as there can be".to_owned(),
        GroupError::Durable(error) => format!("the room store refused: {error:?}"),
    })?;
    if changed {
        let (done, line) = if on { ("in", "group.add") } else { ("out of", "group.remove") };
        record.operator(&format!("{person} is {done} the group {name}"), &[line, name, person])?;
    }
    Ok(changed)
}
