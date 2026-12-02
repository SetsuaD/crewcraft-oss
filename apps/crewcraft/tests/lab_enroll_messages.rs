//! What the lab command says when enrollment fails: plain words and a next step, never a type name.

use std::io;

use crewcraft::bootstrap_transport::BootstrapTransportError;
use crewcraft::enroll_client::{EnrollmentError, ExchangeProblem};
use crewcraft::lab_device::LabDeviceError;

fn said(error: LabDeviceError) -> String {
    let text = error.to_string();
    for name in ["Enrollment(", "Setup(", "Io(", "Bootstrap(", "PromptCancelled", "UnexpectedEof"] {
        assert!(!text.contains(name), "{text:?} names an internal type");
    }
    text
}

#[test]
fn a_used_or_expired_invitation_says_so() {
    // The server ends the setup without a reply when it does not know the invitation.
    let text = said(LabDeviceError::Enrollment(EnrollmentError::Setup(ExchangeProblem::Io(io::ErrorKind::UnexpectedEof))));
    assert!(text.contains("expired or already been used"), "{text}");
    assert!(text.contains("new one"), "{text}");
    assert_eq!(text, said(LabDeviceError::Enrollment(EnrollmentError::SetupRefused(1))));
}

#[test]
fn a_refused_or_late_code_and_an_unreachable_server_are_told_apart() {
    assert!(said(LabDeviceError::Enrollment(EnrollmentError::ConfirmRefused(1))).contains("authenticator code"));
    let late = said(LabDeviceError::Enrollment(EnrollmentError::PromptCancelled));
    assert!(late.contains("took too long"), "{late}");
    assert_eq!(late, said(LabDeviceError::Bootstrap(BootstrapTransportError::ConfirmationWindow)));
    assert!(said(LabDeviceError::Bootstrap(BootstrapTransportError::Identity)).contains("could not be reached"));
    let dropped = said(LabDeviceError::Enrollment(EnrollmentError::ConfirmationUnknown(ExchangeProblem::UnexpectedReply)));
    assert!(dropped.contains("whether this device was enrolled"), "{dropped}");
    assert!(said(LabDeviceError::KeyMismatch).contains("new invitation"));
}
