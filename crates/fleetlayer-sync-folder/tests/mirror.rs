//! Two devices of one account, each mirroring its own folder, syncing through the in-process server.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use fleetlayer_sync::io::docs::AsyncDocs;
use fleetlayer_sync_folder::writer::{Journal, JournalLine, Signer, Stamper, Written, hex};
use fleetlayer_sync_folder::{Mirror, Options};
use fleetlayer_sync_testutil::fleetlayer_sync_server::in_process::InMemoryServer;
use fleetlayer_sync_testutil::*;
use sha2::{Digest, Sha256};
use tempfile::TempDir;

type TestMirror = Mirror<InMemoryServer, AsyncDocs>;

struct Device {
    mirror: TestMirror,
    folder: TempDir,
    state: TempDir,
}

impl Device {
    fn path(&self, path: &str) -> std::path::PathBuf {
        self.folder.path().join(path)
    }

    fn write(&self, path: &str, content: &str) {
        let target = self.path(path);
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::write(target, content).unwrap();
    }

    fn read(&self, path: &str) -> String {
        std::fs::read_to_string(self.path(path)).unwrap_or_else(|err| panic!("{path}: {err}"))
    }

    fn files(&self) -> BTreeMap<String, String> {
        files_in(self.folder.path())
    }

    async fn cycle(&mut self) {
        self.mirror.cycle().await.unwrap();
    }

    /// Opens a new mirror on the same folder and state, as after a restart.
    async fn restart(self, options: Options) -> Device {
        let lb = self.mirror.lb().clone();
        let mirror =
            Mirror::open(lb, self.folder.path(), &self.state.path().join("state.json"), options).await.unwrap();
        Device { mirror, folder: self.folder, state: self.state }
    }
}

fn files_in(dir: &Path) -> BTreeMap<String, String> {
    let mut found = BTreeMap::new();
    let mut folders = vec![dir.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).unwrap().flatten() {
            let path = entry.path();
            let relative = path.strip_prefix(dir).unwrap().to_string_lossy().into_owned();
            if path.is_dir() {
                found.insert(format!("{relative}/"), String::new());
                folders.push(path);
            } else {
                found.insert(relative, String::from_utf8_lossy(&std::fs::read(&path).unwrap()).into_owned());
            }
        }
    }
    found
}

async fn device(lb: Lb, options: Options) -> Device {
    let folder = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let mirror = Mirror::open(lb, folder.path(), &state.path().join("state.json"), options).await.unwrap();
    Device { mirror, folder, state }
}

fn options(device: &str) -> Options {
    Options { device: device.into(), ..Options::default() }
}

async fn pair_with(a: Options, b: Options) -> (Device, Device) {
    let first = test_core_with_account().await;
    first.sync().await.unwrap();
    let second = another_client(&first).await;
    second.sync().await.unwrap();
    (device(first, a).await, device(second, b).await)
}

async fn pair() -> (Device, Device) {
    pair_with(options("a"), options("b")).await
}

/// Each device cycles in turn until both folders hold the same, at most a few rounds.
async fn settle(a: &mut Device, b: &mut Device) {
    for _ in 0..4 {
        a.cycle().await;
        b.cycle().await;
        if a.files() == b.files() {
            a.cycle().await;
            b.cycle().await;
            return;
        }
    }
    assert_eq!(a.files(), b.files(), "the folders didn't settle");
}

#[tokio::test]
async fn new_files_and_folders_reach_the_other_device() {
    let (mut a, mut b) = pair().await;
    a.write("notes.md", "one\n");
    a.write("project/plan.md", "plan\n");
    std::fs::create_dir_all(a.path("empty/inside")).unwrap();

    settle(&mut a, &mut b).await;

    assert_eq!(b.read("notes.md"), "one\n");
    assert_eq!(b.read("project/plan.md"), "plan\n");
    assert!(b.path("empty/inside").is_dir());
}

#[tokio::test]
async fn a_burst_of_new_files_goes_up_in_one_cycle() {
    let (mut a, mut b) = pair().await;
    for i in 0..300 {
        a.write(&format!("out/{}/{i}.md", i % 7), &format!("note {i}\n"));
    }

    a.cycle().await;
    b.cycle().await;

    assert_eq!(a.mirror.stats.pushed_creates, 300 + 8);
    assert_eq!(a.files(), b.files());
}

#[tokio::test]
async fn edits_on_different_lines_merge_on_both_devices() {
    let (mut a, mut b) = pair().await;
    a.write("notes.md", "one\ntwo\nthree\n");
    settle(&mut a, &mut b).await;

    a.write("notes.md", "ONE\ntwo\nthree\n");
    b.write("notes.md", "one\ntwo\nthree\nfour\n");
    settle(&mut a, &mut b).await;

    assert_eq!(a.read("notes.md"), "ONE\ntwo\nthree\nfour\n");
    assert_eq!(b.read("notes.md"), "ONE\ntwo\nthree\nfour\n");
}

#[tokio::test]
async fn an_edit_made_while_a_remote_change_waits_merges_through_its_base() {
    let (mut a, mut b) = pair().await;
    a.write("notes.md", "one\ntwo\nthree\n");
    settle(&mut a, &mut b).await;

    // b's core takes a's change, but b's disk is edited before the change is written to it
    a.write("notes.md", "one\ntwo\nthree\nfrom a\n");
    a.cycle().await;
    b.mirror.lb().sync().await.unwrap();
    b.write("notes.md", "from b\none\ntwo\nthree\n");
    settle(&mut a, &mut b).await;

    assert_eq!(b.read("notes.md"), "from b\none\ntwo\nthree\nfrom a\n");
    assert_eq!(a.read("notes.md"), "from b\none\ntwo\nthree\nfrom a\n");
}

#[tokio::test]
async fn two_rewrites_of_one_line_keep_both() {
    let (mut a, mut b) = pair().await;
    a.write("notes.md", "one\ntwo\nthree\n");
    settle(&mut a, &mut b).await;

    a.write("notes.md", "one\ntwo, one way\nthree\n");
    b.write("notes.md", "one\ntwo, another way\nthree\n");
    settle(&mut a, &mut b).await;

    let files = a.files();
    let versions: Vec<&String> = files.iter().filter(|(path, _)| path.starts_with("notes")).map(|(_, c)| c).collect();
    assert_eq!(versions.len(), 2, "{files:?}");
    assert!(versions.contains(&&"one\ntwo, one way\nthree\n".to_string()), "{files:?}");
    assert!(versions.contains(&&"one\ntwo, another way\nthree\n".to_string()), "{files:?}");
}

#[tokio::test]
async fn two_edits_of_a_binary_file_keep_both() {
    let (mut a, mut b) = pair().await;
    a.write("image.bin", "first");
    settle(&mut a, &mut b).await;

    a.write("image.bin", "from a");
    b.write("image.bin", "from b");
    settle(&mut a, &mut b).await;

    let files = a.files();
    let versions: Vec<&String> = files.iter().filter(|(path, _)| path.starts_with("image")).map(|(_, c)| c).collect();
    assert_eq!(versions.len(), 2, "{files:?}");
}

#[tokio::test]
async fn renames_and_moves_keep_the_file() {
    let (mut a, mut b) = pair().await;
    a.write("inbox/todo.md", "todo\n");
    for i in 0..5 {
        a.write(&format!("project/{i}.md"), &format!("{i}\n"));
    }
    settle(&mut a, &mut b).await;
    let todo = a.mirror.lb().get_by_path("inbox/todo.md").await.unwrap().id;
    let project = a.mirror.lb().get_by_path("project").await.unwrap().id;

    std::fs::create_dir_all(a.path("done")).unwrap();
    std::fs::rename(a.path("inbox/todo.md"), a.path("done/todo.md")).unwrap();
    std::fs::rename(a.path("project"), a.path("archive")).unwrap();
    settle(&mut a, &mut b).await;

    assert_eq!(b.read("done/todo.md"), "todo\n");
    assert!(!b.path("project").exists());
    assert_eq!(b.read("archive/3.md"), "3\n");
    assert_eq!(b.mirror.lb().get_by_path("done/todo.md").await.unwrap().id, todo);
    assert_eq!(b.mirror.lb().get_by_path("archive").await.unwrap().id, project);
    assert_eq!(a.mirror.stats.pushed_deletes, 0);
}

#[tokio::test]
async fn deletes_reach_the_other_device() {
    let (mut a, mut b) = pair().await;
    a.write("keep.md", "keep\n");
    a.write("old/gone.md", "gone\n");
    settle(&mut a, &mut b).await;

    std::fs::remove_dir_all(a.path("old")).unwrap();
    settle(&mut a, &mut b).await;

    assert!(!b.path("old").exists());
    assert_eq!(b.read("keep.md"), "keep\n");
}

#[tokio::test]
async fn a_file_deleted_elsewhere_but_edited_here_stays() {
    let (mut a, mut b) = pair().await;
    a.write("notes.md", "one\n");
    settle(&mut a, &mut b).await;

    std::fs::remove_file(a.path("notes.md")).unwrap();
    a.cycle().await;
    b.write("notes.md", "one\nedited on b\n");
    settle(&mut a, &mut b).await;

    assert_eq!(a.read("notes.md"), "one\nedited on b\n");
    assert_eq!(b.read("notes.md"), "one\nedited on b\n");
}

/// An edit here crossed by a change and then a delete from elsewhere: the base the edit started from can't be read any
/// more (the server deleted the file), so nothing merges; both versions stay, and the delete removes neither. The
/// order in which a merge is written and then crossed by a delete can't be set up from a test (a cycle pushes, syncs and
/// pulls in one go): the folder mirror's model checks it ("written merge stays pending", `crates/fleetlayer-models`).
#[tokio::test]
async fn an_edit_crossed_by_a_change_and_a_delete_keeps_both_versions() {
    let (mut a, mut b) = pair().await;
    a.write("notes.md", "one\ntwo\nthree\n");
    settle(&mut a, &mut b).await;

    // b's core takes a's change, b's disk is edited before it's written there, and a deletes the file
    a.write("notes.md", "one\ntwo\nthree\nfrom a\n");
    a.cycle().await;
    b.mirror.lb().sync().await.unwrap();
    b.write("notes.md", "from b\none\ntwo\nthree\n");
    std::fs::remove_file(a.path("notes.md")).unwrap();
    a.cycle().await;
    settle(&mut a, &mut b).await;

    for device in [&a, &b] {
        assert_eq!(device.read("notes.md"), "from b\none\ntwo\nthree\n");
        assert_eq!(device.read("notes (conflict b).md"), "one\ntwo\nthree\nfrom a\n");
    }
}

/// A delete made on a disk that hadn't been given the core's newer version yet doesn't delete that version: it's
/// written back. Found by the folder mirror's model ("mirror skips unseen delete").
#[tokio::test]
async fn a_delete_of_an_older_version_keeps_the_newer_one() {
    let (mut a, mut b) = pair().await;
    a.write("notes.md", "one\n");
    settle(&mut a, &mut b).await;

    a.write("notes.md", "one\nedited on a\n");
    a.cycle().await;
    b.mirror.lb().sync().await.unwrap();
    std::fs::remove_file(b.path("notes.md")).unwrap();
    settle(&mut a, &mut b).await;

    assert_eq!(a.read("notes.md"), "one\nedited on a\n");
    assert_eq!(b.read("notes.md"), "one\nedited on a\n");
}

#[tokio::test]
async fn a_folder_delete_keeps_a_newer_version_inside_it() {
    let (mut a, mut b) = pair().await;
    a.write("notes/edited.md", "one\n");
    a.write("notes/plain.md", "two\n");
    settle(&mut a, &mut b).await;

    a.write("notes/edited.md", "one\nedited on a\n");
    a.cycle().await;
    b.mirror.lb().sync().await.unwrap();
    std::fs::remove_dir_all(b.path("notes")).unwrap();
    settle(&mut a, &mut b).await;

    for side in [&a, &b] {
        assert_eq!(side.read("notes/edited.md"), "one\nedited on a\n");
        assert!(!side.path("notes/plain.md").exists(), "the file it saw is deleted");
    }
}

#[tokio::test]
async fn an_approved_folder_delete_keeps_a_newer_version_inside_it() {
    let (mut a, mut b) = pair_with(options("a"), Options { guard: 1, ..options("b") }).await;
    for name in ["edited", "x", "y"] {
        a.write(&format!("notes/{name}.md"), "one\n");
    }
    settle(&mut a, &mut b).await;

    std::fs::remove_dir_all(b.path("notes")).unwrap();
    b.cycle().await;
    assert!(!b.mirror.paused().is_empty());
    a.write("notes/edited.md", "one\nedited on a\n");
    a.cycle().await;
    b.mirror.lb().sync().await.unwrap();
    b.mirror.approve_deletes().await.unwrap();
    settle(&mut a, &mut b).await;

    for side in [&a, &b] {
        assert_eq!(side.read("notes/edited.md"), "one\nedited on a\n");
        assert!(!side.path("notes/x.md").exists());
    }
}

#[tokio::test]
async fn many_deletes_here_wait_for_approval() {
    let (mut a, mut b) = pair_with(Options { guard: 3, ..options("a") }, options("b")).await;
    for i in 0..5 {
        a.write(&format!("notes/{i}.md"), "x\n");
    }
    settle(&mut a, &mut b).await;

    std::fs::remove_dir_all(a.path("notes")).unwrap();
    a.cycle().await;
    b.cycle().await;

    assert_eq!(a.mirror.paused().local.len(), 6, "five files and their folder");
    assert!(a.mirror.paused().paths.contains(&"notes/4.md".to_string()));
    assert!(b.path("notes/4.md").exists(), "nothing deleted elsewhere yet");

    a.mirror.approve_deletes().await.unwrap();
    assert!(a.mirror.paused().is_empty());
    settle(&mut a, &mut b).await;
    assert!(!b.path("notes").exists());
}

#[tokio::test]
async fn many_deletes_here_can_be_undone() {
    let (mut a, mut b) = pair_with(Options { guard: 3, ..options("a") }, options("b")).await;
    for i in 0..5 {
        a.write(&format!("notes/{i}.md"), &format!("{i}\n"));
    }
    settle(&mut a, &mut b).await;

    std::fs::remove_dir_all(a.path("notes")).unwrap();
    a.cycle().await;
    a.mirror.restore_deletes().await.unwrap();
    settle(&mut a, &mut b).await;

    assert_eq!(a.read("notes/4.md"), "4\n");
    assert_eq!(b.read("notes/4.md"), "4\n");
    assert_eq!(a.mirror.stats.pushed_deletes, 0);
}

#[tokio::test]
async fn many_deletes_from_elsewhere_wait_too_and_can_be_refused() {
    let (mut a, mut b) = pair_with(options("a"), Options { guard: 3, ..options("b") }).await;
    for i in 0..5 {
        a.write(&format!("notes/{i}.md"), &format!("{i}\n"));
    }
    settle(&mut a, &mut b).await;

    std::fs::remove_dir_all(a.path("notes")).unwrap();
    a.cycle().await;
    b.cycle().await;
    assert_eq!(b.mirror.paused().remote.len(), 6);
    assert_eq!(b.read("notes/2.md"), "2\n");

    // b's person says no: b's copies go back up as new files
    b.mirror.restore_deletes().await.unwrap();
    settle(&mut a, &mut b).await;
    assert_eq!(a.read("notes/2.md"), "2\n");
}

#[tokio::test]
async fn ignored_files_stay_on_their_device() {
    let (mut a, mut b) = pair().await;
    a.write("project/.git/HEAD", "ref\n");
    a.write("project/node_modules/x/index.js", "x\n");
    a.write("project/.plan.md.swp", "swap\n");
    a.write("project/plan.md", "plan\n");
    a.cycle().await;
    b.cycle().await;

    assert_eq!(b.files().keys().cloned().collect::<Vec<_>>(), vec!["project/", "project/plan.md"]);
}

#[tokio::test]
async fn a_restart_picks_up_where_it_left_off() {
    let (mut a, mut b) = pair().await;
    a.write("notes.md", "one\n");
    settle(&mut a, &mut b).await;

    let mut a = a.restart(options("a")).await;
    a.cycle().await;
    assert_eq!(a.mirror.stats.pushed_creates + a.mirror.stats.pushed_writes + a.mirror.stats.pulled_writes, 0);

    // a change made while it was stopped still goes up
    a.write("notes.md", "one\ntwo\n");
    let mut a = a.restart(options("a")).await;
    settle(&mut a, &mut b).await;
    assert_eq!(b.read("notes.md"), "one\ntwo\n");
}

#[tokio::test]
async fn a_folder_that_already_has_files_adopts_the_same_and_keeps_the_rest() {
    let (mut a, mut b) = pair().await;
    a.write("same.md", "same\n");
    a.write("differs.md", "from a\n");
    a.cycle().await;
    b.write("same.md", "same\n");
    b.write("differs.md", "from b\n");
    b.write("only-b.md", "b\n");

    settle(&mut a, &mut b).await;

    let files = b.files();
    assert_eq!(files["same.md"], "same\n");
    assert_eq!(files["differs.md"], "from a\n");
    assert_eq!(files["differs (conflict b).md"], "from b\n");
    assert_eq!(files["only-b.md"], "b\n");
    assert_eq!(b.mirror.stats.pulled_writes + b.mirror.stats.pulled_creates, 1, "only differs.md written");
}

// who wrote it

/// A stand-in for a node's key: the message's hash under the node's name.
struct FakeSigner(String);

impl Signer for FakeSigner {
    fn node(&self) -> &str {
        &self.0
    }
    fn sign(&self, message: &[u8]) -> Vec<u8> {
        Sha256::digest([self.0.as_bytes(), message].concat()).to_vec()
    }
}

fn verify(node: &str, message: &[u8], signature: &[u8]) -> bool {
    Sha256::digest([node.as_bytes(), message].concat()).as_slice() == signature
}

/// Options that stamp versions as `node`, with a journal for its agents' hooks.
fn stamped(device: &str, node: &str, journal: &Path) -> Options {
    let stamper = Stamper { signer: Box::new(FakeSigner(node.into())), journal: Some(Journal::new(journal.into())) };
    Options { stamper: Some(Arc::new(stamper)), ..options(device) }
}

/// Who wrote `path`'s current version, as `device` reads and checks it.
async fn written(device: &Device, path: &str) -> Option<Written> {
    let lb = device.mirror.lb();
    let id = lb.get_by_path(path).await.unwrap().id;
    let (_, stamp) = lb.read_stamp(id).await.unwrap();
    let content = lb.read_document(id, false).await.unwrap();
    stamp.map(|stamp| Written::check(&stamp, &content, verify).unwrap())
}

fn hook_reports(journal: &Path, path: &str, content: &str, session: &str) {
    let line = JournalLine {
        path: path.into(),
        sha256: hex(&Sha256::digest(content.as_bytes())),
        session: session.into(),
        at: std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64,
    };
    Journal::new(journal.into()).record(&line).unwrap();
}

#[tokio::test]
async fn each_version_says_who_wrote_it() {
    let hooks = tempfile::tempdir().unwrap();
    let (journal_a, journal_b) = (hooks.path().join("a"), hooks.path().join("b"));
    let (mut a, mut b) = pair_with(stamped("a", "ci@server", &journal_a), stamped("b", "laptop", &journal_b)).await;

    // an agent writes a new file; its hook reports it
    a.write("notes/plan.md", "the plan\n");
    hook_reports(&journal_a, "notes/plan.md", "the plan\n", "session-1");
    settle(&mut a, &mut b).await;
    let first = written(&b, "/notes/plan.md").await.unwrap();
    assert_eq!((first.node.as_str(), first.session.as_deref()), ("ci@server", Some("session-1")));

    // a person edits it on the laptop: no hook saw that, so it names only the node
    b.write("notes/plan.md", "the plan\nand more\n");
    settle(&mut a, &mut b).await;
    let second = written(&a, "/notes/plan.md").await.unwrap();
    assert_eq!((second.node.as_str(), second.session), ("laptop", None));

    // the agent writes again, but something changes the file before it's sent: the hook's report doesn't match
    hook_reports(&journal_a, "notes/plan.md", "the agent's version\n", "session-1");
    a.write("notes/plan.md", "someone else's version\n");
    settle(&mut a, &mut b).await;
    assert_eq!(written(&b, "/notes/plan.md").await.unwrap().session, None);
}

#[tokio::test]
async fn a_conflict_copy_keeps_who_wrote_it() {
    let hooks = tempfile::tempdir().unwrap();
    let (journal_a, journal_b) = (hooks.path().join("a"), hooks.path().join("b"));
    let (mut a, mut b) = pair_with(stamped("a", "ci@server", &journal_a), stamped("b", "laptop", &journal_b)).await;
    a.write("image.bin", "first");
    settle(&mut a, &mut b).await;

    a.write("image.bin", "from a");
    hook_reports(&journal_a, "image.bin", "from a", "session-1");
    b.write("image.bin", "from b");
    settle(&mut a, &mut b).await;

    // each version, under whichever name, still names its own writer
    for path in a.files().keys().filter(|path| path.starts_with("image")) {
        let who = written(&a, &format!("/{path}")).await.unwrap();
        let content = a.read(path);
        match content.as_str() {
            "from a" => assert_eq!((who.node.as_str(), who.session.as_deref()), ("ci@server", Some("session-1"))),
            "from b" => assert_eq!((who.node.as_str(), who.session), ("laptop", None)),
            other => panic!("{path}: {other}"),
        }
    }
}

#[tokio::test]
async fn the_watcher_sends_a_change_without_waiting_for_the_interval() {
    let (a, _b) = pair().await;
    let lb = a.mirror.lb().clone();
    let Device { mut mirror, folder, state: _state } = a;
    let dir = folder.path().to_path_buf();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let running = tokio::spawn(async move {
        mirror
            .run(std::time::Duration::from_secs(3600), async {
                let _ = stopped.await;
            })
            .await
            .unwrap();
    });

    // a change made while it runs goes up within seconds, not at the hour's interval
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    std::fs::write(dir.join("watched.md"), "seen\n").unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while lb.get_by_path("/watched.md").await.is_err() {
        assert!(std::time::Instant::now() < deadline, "the watcher never sent the change");
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    stop.send(()).unwrap();
    running.await.unwrap();
}
