//! The access policy's verbs for [`SessionAction`]: what each thing done to a session is decided as.

use crate::link::SessionAction;

impl SessionAction {
    /// The access policy's verb for it.
    pub fn verb(&self) -> &'static str {
        match self {
            // A model change, like a restart, changes how the session runs without saying anything in it: whoever may
            // close or restart a session may move it to another model (sc-10674).
            SessionAction::Close { .. } | SessionAction::Restart { .. } | SessionAction::SetModel { .. } => "close",
            SessionAction::Answer { .. } | SessionAction::FormAnswer { .. } => "answer",
            SessionAction::Command { .. } => "command",
            SessionAction::Say { .. } => "attach",
            SessionAction::Interrupt | SessionAction::SendNow => "interrupt",
            SessionAction::Withdraw { .. } | SessionAction::ClearInput | SessionAction::SendLeft { .. } => "attach",
        }
    }

    /// The verb when a signed-in person asks, through the control plane's own routes: a person's interrupt or send
    /// now is their `attach` (they could press the key in its terminal), as a say is, and so is a slash command they
    /// run (`POST /v1/sessions/command`).
    pub fn person_verb(&self) -> &'static str {
        match self {
            SessionAction::Interrupt
            | SessionAction::SendNow
            | SessionAction::Command { .. }
            | SessionAction::SetModel { .. } => "attach",
            _ => self.verb(),
        }
    }
}
