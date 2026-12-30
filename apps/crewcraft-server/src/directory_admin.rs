//! The operator's operations on what the directory says of a person (task T560): their name, title, department and manager, and
//! taking away a profile picture that should not be there (task T561). The list of everybody with their details is
//! `room_admin::List::Directory`.
//!
//! Owns: these operations on open stores, their lines in the audit log, and the sentence an operator reads when one is refused.
//! Called by: the commands in `main` when no server runs, and by `control` for a running server, so both answer alike. Does not own:
//! the rules (`crewcraft_server_core::directory`).
//!
//! A change leaves the line `person.detail <person> <field>` in the audit log, without what was given, or `person.picture
//! <person> off`; a refusal or what was so already leaves none.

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

/// Take the profile picture of `person` away (task T561). `Ok(false)` when they have none. They can give another.
pub fn drop_picture(rooms: &mut DurableServer, record: Record<'_>, person: &str) -> Result<bool, String> {
    let dropped = rooms.drop_picture(person).map_err(|error| format!("the room store refused: {error:?}"))?;
    if dropped {
        record.operator(&format!("the picture of {person} is gone"), &["person.picture", person, "off"])?;
    }
    Ok(dropped)
}
