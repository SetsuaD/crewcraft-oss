//! A call's sound on an iPhone (task T455): the app's audio session, and asking for the microphone. The devices
//! themselves are Core Audio's, which `crewcraft-sound` opens inside this session.
//!
//! The session is the one for calls: microphone and speaker at once, on the loudspeaker unless the person has headphones
//! or a car connected. iOS then stops other apps' music, keeps the app running behind others and with the screen locked
//! (`UIBackgroundModes` in the app's `Info.plist`), and shows that the microphone is open.
//!
//! Called from any thread: these classes are not tied to the main one.

use block2::RcBlock;
use objc2::runtime::Bool;
use objc2_avf_audio::{
    AVAudioApplication, AVAudioApplicationRecordPermission, AVAudioSession, AVAudioSessionCategoryOptions, AVAudioSessionCategoryPlayAndRecord,
    AVAudioSessionModeVoiceChat, AVAudioSessionSetActiveOptions,
};

pub(crate) fn in_call(on: bool) -> bool {
    // SAFETY: the shared session, a static of the system's that is there from iOS 3 on.
    let session = unsafe { AVAudioSession::sharedInstance() };
    if !on {
        // SAFETY: a declared method with a declared option: whoever played before the call may go on.
        return unsafe { session.setActive_withOptions_error(false, AVAudioSessionSetActiveOptions::NotifyOthersOnDeactivation) }.is_ok();
    }
    // SAFETY: two strings that AVFAudio exports.
    let (Some(category), Some(mode)) = (unsafe { AVAudioSessionCategoryPlayAndRecord }, unsafe { AVAudioSessionModeVoiceChat }) else {
        return false;
    };
    let options = AVAudioSessionCategoryOptions::DefaultToSpeaker | AVAudioSessionCategoryOptions::AllowBluetoothHFP;
    // SAFETY: a declared method; the mode and both options belong to this category.
    unsafe { session.setCategory_mode_options_error(category, mode, options) }.is_ok()
        // SAFETY: a declared method.
        && unsafe { session.setActive_error(true) }.is_ok()
}

pub(crate) fn listening_unanswered() -> bool {
    // SAFETY: the shared object of the app, and its declared property (iOS 17).
    unsafe { AVAudioApplication::sharedInstance().recordPermission() == AVAudioApplicationRecordPermission::Undetermined }
}

pub(crate) fn may_listen(ask: bool) -> bool {
    // SAFETY: the shared object of the app, and its declared property (iOS 17).
    let permission = unsafe { AVAudioApplication::sharedInstance().recordPermission() };
    if ask && permission == AVAudioApplicationRecordPermission::Undetermined {
        // SAFETY: a declared class method; the block takes the answer, which `recordPermission` gives from then on.
        unsafe { AVAudioApplication::requestRecordPermissionWithCompletionHandler(&RcBlock::new(|_: Bool| {})) };
    }
    permission == AVAudioApplicationRecordPermission::Granted
}
