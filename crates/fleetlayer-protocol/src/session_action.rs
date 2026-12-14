//! The access policy's verbs for [`SessionAction`]: what each thing done to a session is decided as.

use crate::link::SessionAction;

impl SessionAction {
    /// The access policy's verb for it.
    pub fn verb(&self) -> &'static str {
        match self {
            // A model change, like a restart, changes how the session runs without saying anything in it: whoever may
            // close or restart a session may move it to another model (sc-10674).
            // A rename too: it changes how the session is reached, not what it's told.
            SessionAction::Close { .. }
            | SessionAction::Restart { .. }
            | SessionAction::SetModel { .. }
            | SessionAction::Rename { .. } => "close",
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

#[cfg(test)]
mod rename_tests {
    use crate::ext::rename_problem;
    use crate::link::SessionAction;

    #[test]
    fn a_rename_is_decided_as_closing_the_session() {
        let rename = SessionAction::Rename { tab: "deploy".into() };
        assert_eq!(rename.verb(), "close");
        assert_eq!(rename.person_verb(), "close");
    }

    #[test]
    fn a_new_name_is_a_plain_tab_name() {
        for ok in ["deploy", "fleetlayer mobile", "review-2", "Ēnei"] {
            assert_eq!(rename_problem(ok), None, "{ok}");
        }
        let long = "x".repeat(65);
        for bad in [
            "",
            " ",
            " padded",
            "-rf",
            "--help",
            "a@b",
            "code`",
            "two\nlines",
            "*",
            "-",
            "person:nathan",
            "plugin:browser",
            "team:ops",
            "bidi\u{202e}",
            long.as_str(),
        ] {
            assert!(rename_problem(bad).is_some(), "{bad:?}");
        }
    }
}
