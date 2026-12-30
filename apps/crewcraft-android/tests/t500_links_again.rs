//! T500: going back to the app from the list of recent apps fills an invitation in again, but does not go to a message once
//! more.

use crewcraft_android::opens;

#[test]
fn only_an_invitation_is_opened_again() {
    let (place, invitation) = ("crewcraft://open?server=chat.example.org:7443&room=general", "crewcraft://enroll?server=chat.example.org:7443");
    assert!(opens(place, false) && opens(invitation, false));
    assert!(opens(invitation, true));
    assert!(!opens(&format!("crewcraft://share?server=chat.example.org:7443&share={}", "0".repeat(32)), true));
    assert!(!opens(place, true) && !opens(&format!(" {place}"), true));
}
