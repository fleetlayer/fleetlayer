//! A model of browser keys (`crates/fleetlayer-control/src/browser_keys.rs`, `browser_login.rs`, and the dashboard's
//! `plugins/dashboard/src/auth.rs`, sc-9994).
//!
//! A view-only dashboard signs a person in with their browser's own key: it asks the control plane for a single-use
//! challenge, the browser signs it, and the control plane checks the signature, that the key is still usable (active,
//! used within 90 days) and marks it used. While the person looks, the dashboard asks the control plane at most once a
//! minute whether the key can still sign in, and keeps the answer for that minute; a "no" ends the key's sessions. A
//! key is revoked by an admin, by its owner, when its person is removed or signs out everywhere, and by the sweep that
//! revokes keys unused for 90 days (it reads which are idle, then revokes each).
//!
//! The model has one key, two browser tabs and two challenges. Every database statement is one step; the network
//! between the dashboard and the control plane may hold a request or an answer for as long as it likes.

use stateright::{Model, Property};

/// Tabs of the dashboard, each signing in and looking on its own.
pub const TABS: usize = 2;
/// Challenges the dashboard may ask for.
pub const CHALLENGES: u8 = 2;

pub struct BrowserKeys {
    /// The idle sweep's revoke checks again, in the same statement, that the key is still idle.
    pub sweep_rechecks_idle: bool,
    /// The dashboard keeps an answer only if it was asked after every answer it has heard for the key (remembered past
    /// the minute an answer is kept), so an old "yes" never replaces a newer "no", even one that has since expired.
    pub newest_answer_kept: bool,
}

/// The key's row on the control plane.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Key {
    pub revoked: bool,
    /// 90 days have passed since it was last used.
    pub idle: bool,
}

impl Key {
    /// `usable`: an active key used within 90 days.
    pub fn usable(self) -> bool {
        !self.revoked && !self.idle
    }
}

/// A tab signing in (`verify`), step by step.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Login {
    Idle,
    /// Holds challenge `n`, signed by the browser.
    Signed(u8),
    /// The control plane took the challenge (a single delete) and is checking the key.
    Taken(u8),
    /// The key was usable and the signature verified: the key is about to be marked used.
    Verified,
    /// The answer is on its way to the dashboard: signed in, or refused.
    Answering(bool),
    /// Signed in: the dashboard holds a session for the key.
    In,
}

/// A page's question to the control plane, may the key still sign in: the `n`th asked, and once the control plane has
/// read the key, its answer, on the way back.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Check {
    pub n: u8,
    pub answer: Option<bool>,
}

/// Questions about the key that can be on their way at once (two pages loading).
pub const IN_FLIGHT: usize = 2;
/// Questions asked in all.
pub const QUESTIONS: u8 = 3;

/// The idle sweep.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Sweep {
    NotRun,
    /// Read the key as idle; its revoke comes next.
    Selected,
    Done,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct State {
    pub key: Key,
    /// Challenges issued and not yet taken.
    pub open: Vec<u8>,
    /// Challenges issued so far (the next is numbered this).
    pub issued: u8,
    /// How many times each challenge signed someone in.
    pub accepted: Vec<u8>,
    pub logins: [Login; TABS],
    /// Questions on their way.
    pub checks: Vec<Check>,
    /// Questions asked so far.
    pub asked: u8,
    /// The dashboard's answer for the key, and the question it answered; a minute old answer is gone.
    pub cached: Option<(bool, u8)>,
    /// The newest question whose answer the dashboard has heard.
    pub newest_heard: Option<u8>,
    /// The newest question whose "no" the dashboard has heard. A key can come back (a sign-in that read it while
    /// usable marks it used after it went idle), so a later "yes" is honest; one asked before that "no" isn't.
    pub heard_no: Option<u8>,
    pub sweep: Sweep,
    /// The key was used after the sweep read it as idle.
    pub used_since_select: bool,
    /// ... and the sweep revoked it all the same.
    pub used_key_revoked: bool,
    /// A page was shown on a "yes" asked before a "no" the dashboard had already heard.
    pub shown_after_no: bool,
    /// The key has been revoked by a person (admin, owner, removal, sign-out everywhere).
    pub revokes: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Action {
    /// A tab's session ends (its 12 hours are up, or the person signs out of the dashboard).
    End(usize),
    /// The dashboard asks for a challenge and the browser signs it.
    Ask(usize),
    /// The control plane takes the challenge (`DELETE … WHERE hash = ? AND kid = ? AND expires_at > ?`).
    Take(usize),
    /// Someone sends a challenge already signed (a captured request) again.
    Replay(usize, u8),
    /// `usable` and the signature.
    CheckKey(usize),
    /// `touch`: the key is marked used.
    Touch(usize),
    /// The dashboard hears the answer and, on a yes, starts a session.
    Hear(usize),
    /// A page is shown, as the cached answer allows, or a question is asked.
    Look(usize),
    /// The control plane reads the key for question `n`.
    Read(u8),
    /// The answer to question `n` reaches the dashboard.
    Arrive(u8),
    /// A minute passes: the cached answer is gone.
    Minute,
    /// 90 days pass without the key being used.
    Days,
    /// A person revokes the key.
    Revoke,
    /// The sweep reads the key as idle.
    Select,
    /// The sweep revokes it.
    SweepRevoke,
}

pub const ONE_USE: &str = "a challenge signs in at most once";
pub const NO_PAGE_AFTER_NO: &str = "no page is shown on a yes older than a no the dashboard heard";
pub const SWEEP_SPARES_USED: &str = "the idle sweep never revokes a key used since it read it";

impl Model for BrowserKeys {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        vec![State {
            key: Key { revoked: false, idle: false },
            open: vec![],
            issued: 0,
            accepted: vec![0; CHALLENGES as usize],
            logins: [Login::Idle; TABS],
            checks: vec![],
            asked: 0,
            cached: None,
            newest_heard: None,
            heard_no: None,
            sweep: Sweep::NotRun,
            used_since_select: false,
            used_key_revoked: false,
            shown_after_no: false,
            revokes: 0,
        }]
    }

    fn actions(&self, state: &State, actions: &mut Vec<Action>) {
        for t in 0..TABS {
            match state.logins[t] {
                Login::Idle if state.issued < CHALLENGES && state.key.usable() => actions.push(Action::Ask(t)),
                Login::Signed(_) => actions.push(Action::Take(t)),
                Login::Taken(_) => actions.push(Action::CheckKey(t)),
                Login::Verified => actions.push(Action::Touch(t)),
                Login::Answering(_) => actions.push(Action::Hear(t)),
                Login::In => {
                    actions.push(Action::End(t));
                    if state.cached.is_some() || (state.checks.len() < IN_FLIGHT && state.asked < QUESTIONS) {
                        actions.push(Action::Look(t));
                    }
                }
                _ => {}
            }
            if state.logins[t] == Login::Idle {
                actions.extend((0..state.issued).map(|c| Action::Replay(t, c)));
            }
        }
        for check in &state.checks {
            actions.push(if check.answer.is_none() { Action::Read(check.n) } else { Action::Arrive(check.n) });
        }
        if state.cached.is_some() {
            actions.push(Action::Minute);
        }
        // the sweep runs within minutes of reading the key: 90 days never pass in between
        if !state.key.idle && state.sweep != Sweep::Selected {
            actions.push(Action::Days);
        }
        if state.revokes == 0 && !state.key.revoked {
            actions.push(Action::Revoke);
        }
        match state.sweep {
            Sweep::NotRun if state.key.idle && !state.key.revoked => actions.push(Action::Select),
            Sweep::Selected => actions.push(Action::SweepRevoke),
            _ => {}
        }
    }

    fn next_state(&self, state: &State, action: Action) -> Option<State> {
        let mut next = state.clone();
        match action {
            Action::Ask(t) => {
                next.logins[t] = Login::Signed(state.issued);
                next.open.push(state.issued);
                next.issued += 1;
            }
            Action::Replay(t, c) => next.logins[t] = Login::Signed(c),
            Action::Take(t) => {
                let Login::Signed(c) = state.logins[t] else { return None };
                match state.open.iter().position(|&o| o == c) {
                    Some(i) => {
                        next.open.remove(i);
                        next.logins[t] = Login::Taken(c);
                    }
                    None => next.logins[t] = Login::Answering(false),
                }
            }
            Action::CheckKey(t) => {
                let Login::Taken(c) = state.logins[t] else { return None };
                if state.key.usable() {
                    next.accepted[c as usize] += 1;
                    next.logins[t] = Login::Verified;
                } else {
                    next.logins[t] = Login::Answering(false);
                }
            }
            Action::End(t) => next.logins[t] = Login::Idle,
            Action::Touch(t) => {
                next.used_since_select |= state.sweep == Sweep::Selected;
                next.key.idle = false;
                next.logins[t] = Login::Answering(true);
            }
            Action::Hear(t) => {
                let Login::Answering(yes) = state.logins[t] else { return None };
                next.logins[t] = if yes { Login::In } else { Login::Idle };
            }
            Action::Look(t) => match state.cached {
                Some((true, n)) => next.shown_after_no |= state.heard_no.is_some_and(|no| n < no),
                Some((false, _)) => next.logins[t] = Login::Idle,
                None => {
                    next.checks.push(Check { n: state.asked, answer: None });
                    next.asked += 1;
                }
            },
            Action::Read(n) => {
                let check = next.checks.iter_mut().find(|c| c.n == n)?;
                check.answer = Some(state.key.usable());
            }
            Action::Arrive(n) => {
                let i = state.checks.iter().position(|c| c.n == n)?;
                let ok = state.checks[i].answer?;
                next.checks.remove(i);
                let older = self.newest_answer_kept && state.newest_heard.is_some_and(|m| m > n);
                if !older {
                    next.cached = Some((ok, n));
                    next.newest_heard = Some(n);
                }
                if !ok {
                    next.heard_no = Some(state.heard_no.map_or(n, |no| no.max(n)));
                    for login in next.logins.iter_mut() {
                        if *login == Login::In {
                            *login = Login::Idle;
                        }
                    }
                }
            }
            Action::Minute => next.cached = None,
            Action::Days => next.key.idle = true,
            Action::Revoke => {
                next.key.revoked = true;
                next.revokes += 1;
            }
            Action::Select => next.sweep = Sweep::Selected,
            Action::SweepRevoke => {
                next.sweep = Sweep::Done;
                if !self.sweep_rechecks_idle || state.key.idle {
                    next.key.revoked = true;
                    next.used_key_revoked |= state.used_since_select;
                }
            }
        }
        Some(next)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        vec![
            Property::always(ONE_USE, |_, s: &State| s.accepted.iter().all(|&n| n <= 1)),
            Property::always(NO_PAGE_AFTER_NO, |_, s: &State| !s.shown_after_no),
            Property::always(SWEEP_SPARES_USED, |_, s: &State| !s.used_key_revoked),
            Property::sometimes("a tab signs in and looks", |_, s: &State| {
                s.logins.contains(&Login::In) && s.cached.is_some_and(|(ok, _)| ok)
            }),
        ]
    }
}

/// A tab's sign-in and session, drawn from every state the fixed model reaches (`crate::states`).
pub fn state_diagram() -> String {
    let parts = |s: &State| -> Vec<(u8, &'static str)> {
        let name = |l: &Login| match l {
            Login::Idle => "Out",
            Login::Signed(_) => "Signed",
            Login::Taken(_) => "Taken",
            Login::Verified => "Verified",
            Login::Answering(true) => "Yes",
            Login::Answering(false) => "No",
            Login::In => "In",
        };
        s.logins.iter().enumerate().map(|(t, l)| (t as u8, name(l))).collect()
    };
    let label = |a: &Action| match a {
        Action::Ask(_) => Some("the browser signs a fresh challenge"),
        Action::Replay(..) => Some("a signed challenge is sent again"),
        Action::Take(_) => Some("the challenge is taken, or found used"),
        Action::CheckKey(_) => Some("the key is checked: active, used within 90 days"),
        Action::Touch(_) => Some("the key is marked used"),
        Action::Hear(_) => Some("the dashboard hears the answer"),
        Action::Arrive(_) => Some("a no from the control plane"),
        Action::Look(_) => Some("a cached no"),
        Action::End(_) => Some("12 hours pass, or sign-out"),
        _ => None,
    };
    let names = [
        ("Out", "signed out"),
        ("Signed", "challenge signed"),
        ("Taken", "challenge taken"),
        ("Verified", "key usable, signature good"),
        ("Yes", "answering: signed in"),
        ("No", "answering: refused"),
        ("In", "signed in, looking"),
    ];
    let model = BrowserKeys { sweep_rechecks_idle: true, newest_answer_kept: true };
    crate::states::state_machine(&[model], &crate::states::Projection { parts: &parts, label: &label, names: &names })
}

/// A run as a Mermaid sequence diagram: the browser's tabs, the dashboard, the control plane and its sweep.
pub fn sequence_diagram(steps: crate::Run<State, Action>) -> String {
    let mut lines = vec![
        "sequenceDiagram".to_string(),
        "    participant B as Browser tabs".to_string(),
        "    participant D as Dashboard".to_string(),
        "    participant C as Control plane".to_string(),
    ];
    let yes = |ok: bool| if ok { "yes" } else { "no" };
    for pair in steps.windows(2) {
        let (before, after) = (&pair[0].0, &pair[1].0);
        let Some(action) = pair[0].1 else { continue };
        let line = match action {
            Action::Ask(t) => format!("B ->> C: tab {t} signs challenge {}", before.issued),
            Action::Replay(t, c) => format!("B ->> C: challenge {c} sent again, as tab {t}"),
            Action::Take(t) => match after.logins[t] {
                Login::Taken(c) => format!("Note over C: takes challenge {c}"),
                _ => "Note over C: that challenge is used: refused".into(),
            },
            Action::CheckKey(t) => match after.logins[t] {
                Login::Verified => format!("Note over C: tab {t}'s key is usable"),
                _ => format!("Note over C: tab {t}'s key can't sign in"),
            },
            Action::Touch(_) => "Note over C: marks the key used".into(),
            Action::Hear(t) => match before.logins[t] {
                Login::Answering(true) => format!("C ->> D: signed in: a session for tab {t}"),
                _ => format!("C ->> D: tab {t} refused"),
            },
            Action::Look(t) => match before.cached {
                Some((ok, n)) => format!("D ->> B: tab {t}: page as answer {n} said ({})", yes(ok)),
                None => format!("D ->> C: tab {t}'s page asks question {}", before.asked),
            },
            Action::Read(n) => {
                let ok = after.checks.iter().find(|c| c.n == n).and_then(|c| c.answer).unwrap_or_default();
                format!("Note over C: question {n}: {}", yes(ok))
            }
            Action::Arrive(n) => {
                let ok = before.checks.iter().find(|c| c.n == n).and_then(|c| c.answer).unwrap_or_default();
                let kept = after.newest_heard == Some(n);
                match (ok, kept) {
                    (false, _) => format!("C ->> D: answer {n}: no, sessions end"),
                    (true, true) => format!("C ->> D: answer {n}: yes, kept"),
                    (true, false) => format!("C ->> D: answer {n}: yes, older: ignored"),
                }
            }
            Action::End(t) => format!("Note over D: tab {t}'s session ends"),
            Action::Minute => "Note over D: a minute: the answer is forgotten".into(),
            Action::Days => "Note over C: the key's 90 unused days run out".into(),
            Action::Revoke => "Note over C: revoked".into(),
            Action::Select => "Note over C: the sweep reads the key as idle".into(),
            Action::SweepRevoke if after.key.revoked && !before.key.revoked => {
                "Note over C: the sweep revokes it".into()
            }
            Action::SweepRevoke => "Note over C: the sweep finds it used: kept".into(),
        };
        lines.push(format!("    {line}"));
    }
    lines.join("\n")
}
