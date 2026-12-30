//! The operator's operation on what the directory says of a person (task T560): their name, title, department and manager. The
//! list of everybody with their details is `room_admin::List::Directory`.
//!
//! Owns: this operation on open stores, its line in the audit log, and the sentence an operator reads when it is refused. Called
//! by: the command in `main` when no server runs, and by `control` for a running server, so both answer alike. Does not own:
//! the rules (`crewcraft_server_core::directory`).
//!
//! A change leaves the line `person.detail <person> <field>` in the audit log, without what was given; a refusal or what was
//! so already leaves none.

use crewcraft_proto::directory::{Field, MAX_DETAIL_CHARS};
use crewcraft_server_core::account_store::{AccountStore, AppendLog};
use crewcraft_server_core::directory::CardError;
use crewcraft_server_core::durable::DurableServer;
use crewcraft_server_core::new_room::Accounts;

use crate::service_admin::Record;

/// Give `text` for the `field` of `person`; empty: the operator gives none. `Ok(false)` when it was so already.
pub fn change<L: AppendLog>(
    accounts: &AccountStore<L>,
    rooms: &mut DurableServer,
    record: Record<'_>,
    person: &str,
    field: &str,
    text: &str,
) -> Result<bool, String> {
    let known = Accounts { store: accounts, authorizer: true };
    let given = Field::from_word(field).filter(|field| crewcraft_server_core::directory::OPERATORS.contains(field));
    let given = given.ok_or_else(|| {
        format!("{field:?} is not one you give: use name, title, department or manager; a phone number and a location are the person's own to give")
    })?;
    let changed = rooms.name_detail(person, given, text, &known).map_err(|error| match error {
        CardError::BadText => format!("a {field} is one line of at most {MAX_DETAIL_CHARS} characters, without hidden ones"),
        CardError::NoSuchPerson if given == Field::Manager => format!("either {person} or their manager is nobody here, or they are the same person"),
        CardError::NoSuchPerson => format!("nobody here has the address {person}; invite them or name them with person-add first"),
        CardError::Durable(error) => format!("the room store refused: {error:?}"),
    })?;
    if changed {
        record.operator(&format!("the {field} of {person} is changed"), &["person.detail", person, given.word()])?;
    }
    Ok(changed)
}
