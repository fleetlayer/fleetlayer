//! The access policy's verbs for [`SessionAction`]: what each thing done to a session is decided as.

use crate::link::SessionAction;

impl SessionAction {
    /// The access policy's verb for it.
    pub fn verb(&self) -> &'static str {
        match self {
            SessionAction::Close { .. } | SessionAction::Restart { .. } => "close",
            SessionAction::Answer { .. } | SessionAction::FormAnswer { .. } => "answer",
            SessionAction::Command { .. } => "command",
            SessionAction::Say { .. } => "attach",
            SessionAction::Interrupt | SessionAction::SendNow => "interrupt",
            SessionAction::Withdraw { .. }
            | SessionAction::ClearInput
            | SessionAction::SendLeft { .. }
            | SessionAction::SetModel { .. } => "attach",
        }
    }

    /// The verb when a signed-in person asks, through the control plane's own routes: a person's interrupt or send
    /// now is their `attach` (they could press the key in its terminal), as a say is, and so is a slash command they
    /// run (`POST /v1/sessions/command`).
    pub fn person_verb(&self) -> &'static str {
        match self {
            SessionAction::Interrupt | SessionAction::SendNow | SessionAction::Command { .. } => "attach",
            _ => self.verb(),
        }
    }
}
