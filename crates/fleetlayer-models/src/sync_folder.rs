//! The folder mirror (`fleetlayer-sync-folder`) on two devices, one file, and the server between them.
//!
//! Each device has a person (or agent) who writes or deletes the file on disk whenever they like, and a mirror that
//! runs its cycle (push, sync, pull) one disk or core operation at a time, so the person's writes can land between
//! any two of them. The server and each device's core are modelled as the sync engine behaves: a sync is one
//! transaction, two edits merge, and a delete beats an edit it never saw (the engine drops the edit).
//!
//! Content is a number. Each value remembers which values it was made from ([State::made_from]): a person's write
//! is made from what was on disk when they wrote, a merge from both sides. A value is lost when nothing that is still
//! somewhere (a disk, a core, the server, a conflict copy, a mirror's hands) was made from it, and it isn't something
//! a person deleted. The property [NO_WRITE_IS_LOST] says that never happens.
//!
//! [Fixes] turns the mirror's guards against those races on or off, so a test can show what each one prevents.

use std::collections::BTreeSet;

use stateright::{Model, Property};

/// A version of the file's content.
pub type Value = u8;

/// The two devices.
pub const DEVICES: usize = 2;

/// Which of the mirror's guards against a person writing mid-step are in place.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Fixes {
    /// Pull and delete move the file aside before replacing or removing it, then check what they moved: a file that
    /// changed since the check goes back as a conflict copy instead of being replaced.
    pub swap_then_check: bool,
    /// The mirror notes the size and time of the version it wrote (the temporary file's, before the rename) or read
    /// (taken before reading it), never of whatever is at the path afterwards.
    pub note_what_it_saw: bool,
    /// The mirror doesn't send a delete made on disk when its core already has a newer version than the one on disk:
    /// it untracks the file, and the pull writes the newer version back.
    pub mirror_skips_unseen_delete: bool,
    /// The engine drops a delete that reaches the server after an edit the deleting device never saw, and keeps the
    /// edit.
    pub engine_keeps_unseen_edit: bool,
    /// When the core merges an edit with changes it already had, and the file changes again before the merge can be
    /// written to it, the mirror keeps the version the file was based on. Recording the merge as the base instead
    /// leaves the other side's changes off the disk, and the next merge from that base undoes them.
    pub merge_keeps_its_base: bool,
    /// A merge the mirror writes to disk stays pending until the sync carries it, as an edit it pushes does: the sync
    /// can still drop it (a delete elsewhere wins), and the pull then keeps the file instead of removing it.
    pub written_merge_stays_pending: bool,
}

impl Fixes {
    pub const NONE: Fixes = Fixes {
        swap_then_check: false,
        note_what_it_saw: false,
        mirror_skips_unseen_delete: false,
        engine_keeps_unseen_edit: false,
        merge_keeps_its_base: false,
        written_merge_stays_pending: false,
    };
    pub const ALL: Fixes = Fixes {
        swap_then_check: true,
        note_what_it_saw: true,
        mirror_skips_unseen_delete: true,
        engine_keeps_unseen_edit: true,
        merge_keeps_its_base: true,
        written_merge_stays_pending: true,
    };
}

/// The setup the checker explores.
#[derive(Clone, Debug)]
pub struct SyncFolder {
    pub fixes: Fixes,
    /// How many times the people may write, across both devices.
    pub writes: u8,
    /// How many times they may delete the file.
    pub deletes: u8,
    /// Whether the second device starts unlinked, with a file of its own at the same path (its first link).
    pub first_link: bool,
}

/// What a device's disk holds at the file's path.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct OnDisk {
    pub value: Value,
    /// Changes whenever anything writes the file: the size and modification time the mirror compares.
    pub mtime: u8,
}

/// The mirror's note of what the disk and the core last agreed on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Entry {
    pub hash: Value,
    pub mtime: u8,
    /// The core version the disk was last in step with.
    pub base: Value,
    /// An edit was pushed and the sync hasn't carried it yet.
    pub pending: bool,
}

/// A core's copy of the file: what it last synced and what it has now.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Core {
    pub synced_version: u8,
    pub synced: Option<Value>,
    pub now: Option<Value>,
}

/// Where a mirror is in its cycle, with what it's holding.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Step {
    Idle,
    /// Scanned: the file's time at the scan; the content is read next.
    Read {
        mtime: u8,
    },
    Sync,
    Pull,
    /// Checked the disk is unchanged; next it writes `value`.
    Write {
        value: Value,
        seen: u8,
    },
    /// Wrote `value` (its time `written`); next it notes the file.
    Note {
        value: Value,
        written: u8,
    },
    /// The core merged the edit read at `seen` with what it had: next it checks the disk is unchanged and writes the
    /// merge, or (the file changed again) notes the edit.
    Merged {
        ours: Value,
        merged: Value,
        seen: u8,
    },
    /// Checked the disk is unchanged; next it removes the file.
    Remove {
        seen: u8,
    },
    /// First link: read the file at the path (its time `seen` just before); next it notes the file.
    Adopt {
        value: Value,
        seen: u8,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Device {
    pub disk: Option<OnDisk>,
    pub entry: Option<Entry>,
    pub core: Core,
    pub step: Step,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct State {
    pub devices: [Device; DEVICES],
    pub server_version: u8,
    pub server: Option<Value>,
    /// Versions kept beside the file as conflict copies.
    pub copies: BTreeSet<Value>,
    /// For each value, the values it was made from, itself included.
    pub made_from: Vec<BTreeSet<Value>>,
    /// Values people wrote.
    pub written: BTreeSet<Value>,
    /// Values a person deleted (and everything they were made from).
    pub deleted: BTreeSet<Value>,
    pub clock: u8,
    pub writes_left: u8,
    pub deletes_left: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Action {
    /// A person on this device writes the file.
    Write(usize),
    /// A person on this device deletes the file.
    Delete(usize),
    /// This device's mirror takes its next step.
    Mirror(usize),
}

impl State {
    fn new_value(&mut self, from: impl IntoIterator<Item = Value>) -> Value {
        let value = self.made_from.len() as Value;
        let mut made_from: BTreeSet<Value> =
            from.into_iter().flat_map(|v| self.made_from[v as usize].clone()).collect();
        made_from.insert(value);
        self.made_from.push(made_from);
        value
    }

    /// A three-way merge: our changes, and the changes theirs made since `base`.
    fn merge(&mut self, ours: Value, theirs: Value, base: Value) -> Value {
        let value = self.made_from.len() as Value;
        let mut made_from = self.made_from[ours as usize].clone();
        let since: Vec<Value> =
            self.made_from[theirs as usize].difference(&self.made_from[base as usize]).copied().collect();
        made_from.extend(since);
        made_from.insert(value);
        self.made_from.push(made_from);
        value
    }

    fn tick(&mut self) -> u8 {
        self.clock += 1;
        self.clock
    }

    /// Every value still somewhere.
    pub fn present(&self) -> BTreeSet<Value> {
        let mut present = self.copies.clone();
        present.extend(self.server);
        for device in &self.devices {
            present.extend(device.disk.map(|disk| disk.value));
            present.extend(device.core.now);
            match device.step {
                Step::Write { value, .. }
                | Step::Note { value, .. }
                | Step::Adopt { value, .. }
                | Step::Merged { ours: value, .. } => {
                    present.insert(value);
                }
                _ => {}
            }
        }
        present
    }

    /// Values people wrote that nothing still present was made from, and nobody deleted.
    pub fn lost(&self) -> Vec<Value> {
        let kept: BTreeSet<Value> = self.present().iter().flat_map(|v| self.made_from[*v as usize].clone()).collect();
        self.written.iter().filter(|v| !kept.contains(v) && !self.deleted.contains(v)).copied().collect()
    }
}

impl SyncFolder {
    fn mirror(&self, state: &mut State, d: usize) {
        let fixes = self.fixes;
        let device = state.devices[d].clone();
        let mut next = device.clone();
        match device.step {
            Step::Idle => match (device.disk, device.entry) {
                // deleted here
                (None, Some(entry)) => {
                    let newer_in_core = device.core.now.is_some_and(|now| now != entry.base);
                    if !(fixes.mirror_skips_unseen_delete && newer_in_core) {
                        next.core.now = None;
                    }
                    // with the fix, untracked: the pull writes the newer version back
                    next.entry = None;
                    next.step = Step::Sync;
                }
                // a new file here, and none in the core: created
                (Some(disk), None) if device.core.now.is_none() => {
                    next.core.now = Some(disk.value);
                    next.entry = Some(Entry { hash: disk.value, mtime: disk.mtime, base: disk.value, pending: false });
                    next.step = Step::Sync;
                }
                (Some(disk), Some(entry)) if disk.mtime != entry.mtime => next.step = Step::Read { mtime: disk.mtime },
                _ => next.step = Step::Sync,
            },
            Step::Read { mtime } => {
                next.step = Step::Sync;
                let (Some(disk), Some(entry)) = (device.disk, device.entry) else { return finish(state, d, next) };
                let ours = disk.value;
                if ours == entry.hash {
                    next.entry = Some(Entry { mtime, ..entry });
                } else if device.core.now == Some(entry.base) {
                    next.core.now = Some(ours);
                    next.entry = Some(Entry { hash: ours, mtime, base: ours, pending: true });
                } else if let Some(theirs) = device.core.now {
                    // the core changed since: the engine merges the two through the base
                    let merged = state.merge(ours, theirs, entry.base);
                    next.core.now = Some(merged);
                    next.step = Step::Merged { ours, merged, seen: mtime };
                }
                // the core deleted it meanwhile: the write fails, and the pull leaves the edited file be
            }
            Step::Sync => {
                let core = device.core;
                let changed = core.now != core.synced;
                if state.server_version == core.synced_version {
                    if changed {
                        state.server_version += 1;
                        state.server = core.now;
                    }
                } else if changed {
                    // both changed: the engine's merge
                    let server_changed_content = state.server != core.synced;
                    state.server = match (core.now, state.server) {
                        (Some(ours), Some(theirs)) if ours != theirs => Some(state.new_value([ours, theirs])),
                        (Some(ours), Some(_)) => Some(ours),
                        // a new file here (a new file to the engine, whatever the old one's fate): kept
                        (Some(ours), None) if core.synced.is_none() => Some(ours),
                        // deleted on the server: the edit here is dropped (the mirror sends it again as a new file)
                        (Some(_), None) => None,
                        // deleted here, edited there
                        (None, Some(theirs)) if fixes.engine_keeps_unseen_edit && server_changed_content => {
                            Some(theirs)
                        }
                        (None, _) => None,
                    };
                    state.server_version += 1;
                }
                next.core = Core { synced_version: state.server_version, synced: state.server, now: state.server };
                next.step = Step::Pull;
            }
            Step::Pull => {
                next.step = Step::Idle;
                if let Some(entry) = device.entry
                    && entry.pending
                    && device.core.now == Some(entry.base)
                {
                    next.entry = Some(Entry { pending: false, ..entry });
                }
                let entry = next.entry;
                match (device.core.now, entry, device.disk) {
                    // deleted elsewhere: untracked, and removed unless it changed here
                    (None, Some(entry), disk) => {
                        next.entry = None;
                        if let Some(disk) = disk
                            && !entry.pending
                            && disk.mtime == entry.mtime
                        {
                            next.step = Step::Remove { seen: disk.mtime };
                        }
                    }
                    // new in the core, nothing here: written
                    (Some(value), None, None) => next.step = Step::Write { value, seen: 0 },
                    // new in the core and a file here: adopted if the same, else moved aside
                    (Some(value), None, Some(disk)) => {
                        if disk.value == value {
                            next.step = Step::Adopt { value, seen: disk.mtime };
                        } else {
                            state.copies.insert(disk.value);
                            next.disk = None;
                            next.step = Step::Write { value, seen: 0 };
                        }
                    }
                    (Some(value), Some(entry), disk) if Some(value) != Some(entry.base) => {
                        if value == entry.hash {
                            next.entry = Some(Entry { base: value, ..entry });
                        } else if let Some(disk) = disk
                            && disk.mtime == entry.mtime
                        {
                            next.step = Step::Write { value, seen: disk.mtime };
                        }
                        // edited here meanwhile: the next push merges
                    }
                    _ => {}
                }
            }
            Step::Write { value, seen } => {
                // the temporary file renamed over the path
                if fixes.swap_then_check
                    && let Some(disk) = device.disk
                    && disk.mtime != seen
                {
                    // what was moved aside changed after the check: kept as a conflict copy
                    state.copies.insert(disk.value);
                }
                let written = state.tick();
                next.disk = Some(OnDisk { value, mtime: written });
                next.step = Step::Note { value, written };
            }
            Step::Merged { ours, merged, seen } => match device.disk {
                Some(disk) if disk.mtime == seen => next.step = Step::Write { value: merged, seen },
                _ => {
                    next.step = Step::Sync;
                    if !fixes.merge_keeps_its_base && device.entry.is_some() {
                        next.entry = Some(Entry { hash: ours, mtime: seen, base: merged, pending: true });
                    }
                }
            },
            Step::Note { value, written } => {
                let mtime = if fixes.note_what_it_saw { Some(written) } else { device.disk.map(|disk| disk.mtime) };
                // a merge pushed here and not synced yet is still pending
                let pending = fixes.written_merge_stays_pending && device.core.now != device.core.synced;
                if let Some(mtime) = mtime {
                    next.entry = Some(Entry { hash: value, mtime, base: value, pending });
                }
                next.step = Step::Idle;
            }
            Step::Remove { seen } => {
                if fixes.swap_then_check
                    && let Some(disk) = device.disk
                    && disk.mtime != seen
                {
                    state.copies.insert(disk.value);
                }
                next.disk = None;
                next.step = Step::Idle;
            }
            Step::Adopt { value, seen } => {
                // the file's size and time: as they were before its content was read, or read again now
                if let Some(disk) = device.disk {
                    let mtime = if fixes.note_what_it_saw { seen } else { disk.mtime };
                    next.entry = Some(Entry { hash: value, mtime, base: value, pending: false });
                }
                next.step = Step::Idle;
            }
        }
        finish(state, d, next)
    }
}

fn finish(state: &mut State, d: usize, device: Device) {
    state.devices[d] = device;
}

impl Model for SyncFolder {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        let synced = Device {
            disk: Some(OnDisk { value: 0, mtime: 0 }),
            entry: Some(Entry { hash: 0, mtime: 0, base: 0, pending: false }),
            core: Core { synced_version: 1, synced: Some(0), now: Some(0) },
            step: Step::Idle,
        };
        let state = State {
            devices: [synced.clone(), synced],
            server_version: 1,
            server: Some(0),
            copies: BTreeSet::new(),
            made_from: vec![BTreeSet::from([0])],
            written: BTreeSet::from([0]),
            deleted: BTreeSet::new(),
            clock: 0,
            writes_left: self.writes,
            deletes_left: self.deletes,
        };
        if !self.first_link {
            return vec![state];
        }
        // the second device has never synced and has a file at the path: the same as the server's (adopted), or one of
        // its own (kept beside it)
        let unlinked = |value| Device {
            disk: Some(OnDisk { value, mtime: 0 }),
            entry: None,
            core: Core { synced_version: 0, synced: None, now: None },
            step: Step::Sync,
        };
        let mut same = state.clone();
        same.devices[1] = unlinked(0);
        let mut own = state;
        let value = own.new_value([]);
        own.written.insert(value);
        own.devices[1] = unlinked(value);
        vec![same, own]
    }

    fn actions(&self, state: &State, actions: &mut Vec<Action>) {
        for d in 0..DEVICES {
            if state.writes_left > 0 {
                actions.push(Action::Write(d));
            }
            if state.deletes_left > 0 && state.devices[d].disk.is_some() {
                actions.push(Action::Delete(d));
            }
            actions.push(Action::Mirror(d));
        }
    }

    fn next_state(&self, last: &State, action: Action) -> Option<State> {
        let mut state = last.clone();
        match action {
            Action::Write(d) => {
                let over = state.devices[d].disk.map(|disk| disk.value);
                let value = state.new_value(over);
                state.written.insert(value);
                let mtime = state.tick();
                state.devices[d].disk = Some(OnDisk { value, mtime });
                state.writes_left -= 1;
            }
            Action::Delete(d) => {
                let over = state.devices[d].disk.take()?.value;
                let gone = state.made_from[over as usize].clone();
                state.deleted.extend(gone);
                state.deletes_left -= 1;
            }
            Action::Mirror(d) => self.mirror(&mut state, d),
        }
        Some(state)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        vec![
            Property::always(NO_WRITE_IS_LOST, |_, state: &State| state.lost().is_empty()),
            Property::sometimes("an edit reaches the other device", |_, state: &State| {
                let [one, two] = &state.devices;
                matches!((one.disk, two.disk), (Some(a), Some(b)) if a.value == b.value && a.value != 0
                    && state.written.contains(&a.value))
            }),
        ]
    }
}

/// The name of the property that no write is lost, for [stateright::Checker::discovery].
pub const NO_WRITE_IS_LOST: &str = "no write is lost";

impl State {
    /// One line: each device's disk, note, core and step, then the server and the copies.
    pub fn line(&self) -> String {
        let device = |d: &Device| {
            let disk = d.disk.map_or("-".into(), |disk| format!("{}@{}", disk.value, disk.mtime));
            let entry = d.entry.map_or("-".into(), |e| {
                format!("{}@{} base {}{}", e.hash, e.mtime, e.base, if e.pending { " pending" } else { "" })
            });
            let core = |v: Option<Value>| v.map_or("-".into(), |v| v.to_string());
            format!(
                "disk {disk}, note {entry}, core {} (synced {} v{}), {:?}",
                core(d.core.now),
                core(d.core.synced),
                d.core.synced_version,
                d.step
            )
        };
        let server = self.server.map_or("-".into(), |v| v.to_string());
        format!(
            "A: {} | B: {} | server {server} v{} | copies {:?}",
            device(&self.devices[0]),
            device(&self.devices[1]),
            self.server_version,
            self.copies
        )
    }
}

/// A run, one line per step: what happened, then the state after it.
pub fn explain(steps: crate::Run<State, Action>) -> String {
    let mut lines = vec![format!("start: {}", steps[0].0.line())];
    // each state comes with the action taken from it
    for pair in steps.windows(2) {
        if let Some(action) = pair[0].1 {
            lines.push(format!("{action:?}: {}", pair[1].0.line()));
        }
    }
    lines.push(format!("lost: {:?}", steps.last().map(|(state, _)| state.lost()).unwrap_or_default()));
    lines.join("\n")
}

impl Step {
    /// The step's name, without what it holds.
    pub fn name(&self) -> &'static str {
        match self {
            Step::Idle => "Idle",
            Step::Read { .. } => "Read",
            Step::Sync => "Sync",
            Step::Pull => "Pull",
            Step::Write { .. } => "Write",
            Step::Note { .. } => "Note",
            Step::Remove { .. } => "Remove",
            Step::Adopt { .. } => "Adopt",
            Step::Merged { .. } => "Merged",
        }
    }
}

/// Every state the model reaches, breadth first, in a fixed order.
fn reachable(model: &SyncFolder) -> Vec<State> {
    let mut seen = std::collections::HashSet::new();
    let mut queue: std::collections::VecDeque<State> = model.init_states().into();
    let mut states = vec![];
    while let Some(state) = queue.pop_front() {
        if !seen.insert(state.clone()) {
            continue;
        }
        let mut actions = vec![];
        model.actions(&state, &mut actions);
        for action in actions {
            if let Some(next) = model.next_state(&state, action) {
                queue.push_back(next);
            }
        }
        states.push(state);
    }
    states
}

/// The mirror's steps as a Mermaid state diagram, drawn from every step the model takes (with every guard, first link
/// included), so it can't drift from the model.
pub fn step_diagram() -> String {
    let mut edges = BTreeSet::new();
    for first_link in [false, true] {
        let model = SyncFolder { fixes: Fixes::ALL, writes: 2, deletes: 1, first_link };
        for state in reachable(&model) {
            for d in 0..DEVICES {
                let next = model.next_state(&state, Action::Mirror(d)).expect("a mirror can always step");
                edges.insert((state.devices[d].step.name(), next.devices[d].step.name()));
            }
        }
    }
    let mut lines = vec!["stateDiagram-v2".to_string(), "    [*] --> Idle".to_string()];
    for (from, to) in edges {
        if from != to {
            lines.push(format!("    {from} --> {to}"));
        }
    }
    lines.join("\n")
}

/// A run as a Mermaid sequence diagram: what each person and each device's mirror did, and what changed.
pub fn sequence_diagram(steps: crate::Run<State, Action>) -> String {
    let show = |value: Option<Value>| value.map_or("nothing".to_string(), |value| format!("v{value}"));
    let mut lines = vec![
        "sequenceDiagram".to_string(),
        "    participant PA as Person on A".to_string(),
        "    participant A as Mirror on A".to_string(),
        "    participant S as Server".to_string(),
        "    participant B as Mirror on B".to_string(),
        "    participant PB as Person on B".to_string(),
    ];
    for pair in steps.windows(2) {
        let (before, after) = (&pair[0].0, &pair[1].0);
        let Some(action) = pair[0].1 else { continue };
        // (the person, the mirror) on device d
        let actors = |d: usize| if d == 0 { ("PA", "A") } else { ("PB", "B") };
        match action {
            Action::Write(d) => {
                let value = after.devices[d].disk.map(|disk| disk.value);
                lines.push(format!("    {} ->> {}: writes {}", actors(d).0, actors(d).1, show(value)));
            }
            Action::Delete(d) => lines.push(format!("    {} ->> {}: deletes the file", actors(d).0, actors(d).1)),
            Action::Mirror(d) => {
                let (old, new) = (&before.devices[d], &after.devices[d]);
                let mut changed = vec![];
                if old.disk.map(|disk| disk.value) != new.disk.map(|disk| disk.value) {
                    changed.push(format!("disk {}", show(new.disk.map(|disk| disk.value))));
                }
                if old.core.now != new.core.now {
                    changed.push(format!("core {}", show(new.core.now)));
                }
                match (old.entry, new.entry) {
                    (Some(_), None) => changed.push("untracked".into()),
                    (Some(old), Some(new)) if old.pending != new.pending => {
                        changed.push(if new.pending { "pending".into() } else { "not pending".into() });
                    }
                    (None, Some(new)) if new.pending => changed.push("pending".into()),
                    _ => {}
                }
                if after.copies.len() > before.copies.len() {
                    changed.push("conflict copy".into());
                }
                let to_server = before.server != after.server || before.server_version != after.server_version;
                if to_server {
                    changed.push(format!("server {}", show(after.server)));
                }
                if changed.is_empty() {
                    continue;
                }
                let target = if to_server { "S" } else { actors(d).1 };
                let note = format!("{}: {}", old.step.name(), changed.join(", "));
                lines.push(format!("    {} ->> {}: {note}", actors(d).1, target));
            }
        }
    }
    if let Some((last, _)) = steps.last() {
        let lost: Vec<String> = last.lost().iter().map(|value| format!("v{value}")).collect();
        lines.push(format!("    Note over PA,PB: lost: {}", lost.join(", ")));
    }
    lines.join("\n")
}
