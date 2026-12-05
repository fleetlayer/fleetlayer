//! Fleetlayer: the problems the Lockbook trial found in the core, each fixed in this fork. A plain-files layer on top
//! of the unmodified core garbled two edits of one line, missed remote edits to documents it hadn't downloaded, showed
//! other devices a new file before its content, kept a second, encrypted copy of every file, and paid a transaction
//! and a check of the whole tree for every new file.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use fleetlayer_sync::io::docs::AsyncDocs;
use fleetlayer_sync::model::core_config::Config;
use fleetlayer_sync::service::events::{Actor, Event};
use fleetlayer_sync_testutil::fleetlayer_sync_server::in_process::InMemoryServer;
use fleetlayer_sync_testutil::gate::{Gate, GatedServer, Point};
use fleetlayer_sync_testutil::*;

#[tokio::test]
async fn two_rewrites_of_one_markdown_line_keep_both_versions() {
    let c1 = test_core_with_account().await;
    c1.create_at_path("/notes.md").await.unwrap();
    write_path(&c1, "/notes.md", b"one\ntwo\nthree\n")
        .await
        .unwrap();
    c1.sync().await.unwrap();
    let c2 = another_client(&c1).await;
    c2.sync().await.unwrap();

    write_path(&c1, "/notes.md", b"one\ntwo, one way\nthree\n")
        .await
        .unwrap();
    write_path(&c2, "/notes.md", b"one\ntwo, another way\nthree\n")
        .await
        .unwrap();
    c1.sync().await.unwrap();
    c2.sync().await.unwrap();
    c1.sync().await.unwrap();

    // the first to sync keeps the name; the other's version sits beside it, whole
    assert::all_paths(&c1, &["/", "/notes.md", "/notes copy.md"]).await;
    assert::all_document_contents(
        &c1,
        &[
            ("/notes.md", b"one\ntwo, one way\nthree\n"),
            ("/notes copy.md", b"one\ntwo, another way\nthree\n"),
        ],
    )
    .await;
    assert::cores_equal(&c1, &c2).await;
}

#[tokio::test]
async fn edits_to_different_lines_of_markdown_still_merge() {
    let c1 = test_core_with_account().await;
    c1.create_at_path("/notes.md").await.unwrap();
    write_path(&c1, "/notes.md", b"one\ntwo\nthree\nfour\n")
        .await
        .unwrap();
    c1.sync().await.unwrap();
    let c2 = another_client(&c1).await;
    c2.sync().await.unwrap();

    write_path(&c1, "/notes.md", b"ONE\ntwo\nthree\nfour\n")
        .await
        .unwrap();
    write_path(&c2, "/notes.md", b"one\ntwo\nthree\nfour\nfive\n")
        .await
        .unwrap();
    c1.sync().await.unwrap();
    c2.sync().await.unwrap();
    c1.sync().await.unwrap();

    assert::all_paths(&c1, &["/", "/notes.md"]).await;
    assert::all_document_contents(&c1, &[("/notes.md", b"ONE\ntwo\nthree\nfour\nfive\n")]).await;
}

#[tokio::test]
async fn markdown_that_isnt_utf8_keeps_both_versions() {
    let c1 = test_core_with_account().await;
    c1.create_at_path("/notes.md").await.unwrap();
    write_path(&c1, "/notes.md", b"one\ntwo\n").await.unwrap();
    c1.sync().await.unwrap();
    let c2 = another_client(&c1).await;
    c2.sync().await.unwrap();

    write_path(&c1, "/notes.md", b"one\ntwo\n\xff\n")
        .await
        .unwrap();
    write_path(&c2, "/notes.md", b"ONE\ntwo\n").await.unwrap();
    c1.sync().await.unwrap();
    c2.sync().await.unwrap();

    assert::all_paths(&c2, &["/", "/notes.md", "/notes copy.md"]).await;
}

#[tokio::test]
async fn a_remote_edit_to_a_document_never_downloaded_is_announced() {
    let c1 = test_core_with_account().await;
    let doc = c1.create_at_path("/image.bin").await.unwrap();
    write_path(&c1, "/image.bin", b"first").await.unwrap();
    c1.sync().await.unwrap();
    let c2 = another_client(&c1).await;
    c2.sync().await.unwrap();
    let before = c2.get_file_by_id(doc.id).await.unwrap().document_hmac;
    assert!(before.is_some());

    write_path(&c1, "/image.bin", b"second").await.unwrap();
    c1.sync().await.unwrap();
    let mut events = c2.subscribe();
    c2.sync().await.unwrap();

    let mut announced = false;
    while let Ok(event) = events.try_recv() {
        if let Event::DocumentWritten(id, Actor::Sync) = event {
            announced |= id == doc.id;
        }
    }
    assert!(announced, "sync didn't announce the remote edit");
    let after = c2.get_file_by_id(doc.id).await.unwrap().document_hmac;
    assert!(after.is_some() && after != before, "the file's hmac didn't change");
    assert_eq!(c2.read_document(doc.id, false).await.unwrap(), b"second");
}

/// Notes each request a client sends.
#[derive(Clone, Default)]
struct Sent(Arc<Mutex<Vec<&'static str>>>);

#[async_trait]
impl Gate for Sent {
    async fn pass(&self, point: Point) {
        if let Point::Sent { endpoint } = point {
            self.0.lock().unwrap().push(endpoint);
        }
    }
}

#[tokio::test]
async fn a_new_document_goes_up_with_its_content() {
    let server = InMemoryServer::in_memory();
    let sent = Sent::default();
    let client = GatedServer::new(server.clone(), sent.clone());
    let c1 = fleetlayer_sync::Lb::in_memory(test_config(), client, AsyncDocs::in_memory())
        .await
        .unwrap();
    c1.create_account(&random_name(), &url()).await.unwrap();
    let doc = c1.create_at_path("/new.md").await.unwrap();
    c1.write_document(doc.id, b"content").await.unwrap();
    sent.0.lock().unwrap().clear();

    c1.sync().await.unwrap();

    let requests = sent.0.lock().unwrap().clone();
    assert!(requests.contains(&"upsert_file_metadata_v3"), "{requests:?}");
    assert!(!requests.contains(&"change_doc_v2"), "content went up apart: {requests:?}");

    // another device reads it whole
    let c2 = fleetlayer_sync::Lb::in_memory(test_config(), server, AsyncDocs::in_memory())
        .await
        .unwrap();
    c2.import_account(&c1.export_account_private_key().unwrap(), &url())
        .await
        .unwrap();
    c2.sync().await.unwrap();
    assert_eq!(c2.read_document(doc.id, false).await.unwrap(), b"content");

    // an edit to a document the server has still goes up as a content change
    c1.write_document(doc.id, b"edited").await.unwrap();
    sent.0.lock().unwrap().clear();
    c1.sync().await.unwrap();
    assert!(sent.0.lock().unwrap().contains(&"change_doc_v2"));
}

fn stored_documents(docs: &AsyncDocs) -> usize {
    match docs {
        AsyncDocs::Memory(docs) => docs.lock().unwrap().len(),
        AsyncDocs::Disk { .. } => unreachable!("these tests keep documents in memory"),
    }
}

#[tokio::test]
async fn a_device_that_keeps_no_synced_documents_keeps_only_unpushed_ones() {
    let config = Config { keep_synced_documents: false, ..test_config() };
    let c1 = test_core_with(config.clone()).await;
    c1.create_account(&random_name(), &url()).await.unwrap();
    let doc = c1.create_at_path("/notes.md").await.unwrap();
    c1.write_document(doc.id, b"first\n").await.unwrap();
    assert_eq!(stored_documents(&c1.docs), 1, "an unpushed write is kept");

    c1.sync().await.unwrap();
    assert_eq!(stored_documents(&c1.docs), 0, "the server has it now");
    assert_eq!(c1.read_document(doc.id, false).await.unwrap(), b"first\n");

    // a merge still has its base: fetched from the server when needed
    let c2 = another_client(&c1).await;
    c2.sync().await.unwrap();
    c2.write_document(doc.id, b"first\nfrom c2\n")
        .await
        .unwrap();
    c2.sync().await.unwrap();
    c1.write_document(doc.id, b"from c1\nfirst\n")
        .await
        .unwrap();
    c1.sync().await.unwrap();
    c1.sync().await.unwrap();
    assert_eq!(c1.read_document(doc.id, false).await.unwrap(), b"from c1\nfirst\nfrom c2\n");
    assert!(stored_documents(&c1.docs) <= 1, "only what the last sync brought in stays");
    c1.sync().await.unwrap();
    assert_eq!(stored_documents(&c1.docs), 0);
}

fn files(list: &[(&str, &str)]) -> Vec<(String, Vec<u8>)> {
    list.iter()
        .map(|(path, content)| (path.to_string(), content.as_bytes().to_vec()))
        .collect()
}

#[tokio::test]
async fn a_burst_of_files_goes_in_as_one_change() {
    let c1 = test_core_with_account().await;
    c1.create_at_path("/kept.md").await.unwrap();
    write_path(&c1, "/kept.md", b"before").await.unwrap();

    let ids = c1
        .write_files(&files(&[
            ("/out/a.md", "a"),
            ("/out/deeper/b.md", "b"),
            ("/kept.md", "after"),
            ("/out/a.md", "a, again"),
        ]))
        .await
        .unwrap();

    assert_eq!(ids.len(), 3, "a path given twice is one document");
    assert::all_paths(
        &c1,
        &["/", "/kept.md", "/out/", "/out/a.md", "/out/deeper/", "/out/deeper/b.md"],
    )
    .await;
    assert::all_document_contents(
        &c1,
        &[("/kept.md", b"after"), ("/out/a.md", b"a, again"), ("/out/deeper/b.md", b"b")],
    )
    .await;
    c1.sync().await.unwrap();
    let c2 = another_client(&c1).await;
    c2.sync().await.unwrap();
    assert::cores_equal(&c1, &c2).await;
}

#[tokio::test]
async fn a_burst_with_one_refused_path_writes_nothing() {
    let c1 = test_core_with_account().await;
    c1.create_at_path("/note.md").await.unwrap();

    let result = c1
        .write_files(&files(&[
            ("/new.md", "fine"),
            ("/note.md/inside.md", "a document isn't a folder"),
        ]))
        .await;

    assert!(result.is_err());
    assert::all_paths(&c1, &["/", "/note.md"]).await;
    let result = c1.write_files(&files(&[("/folder/", "")])).await;
    assert!(result.is_err());
    assert::all_paths(&c1, &["/", "/note.md"]).await;
}

/// Measures what a new file costs: `scripts/on-dev test -p fleetlayer-sync --test main -- --ignored --nocapture cost`.
#[tokio::test]
#[ignore]
async fn cost_of_new_files() {
    for n in [100usize, 1000] {
        let c1 = test_core_on_disk_with_account().await;
        let start = std::time::Instant::now();
        let mut ids = vec![];
        for i in 0..n {
            ids.push(
                c1.create_at_path(&format!("/inbox/{i}.md"))
                    .await
                    .unwrap()
                    .id,
            );
        }
        let created = start.elapsed();
        let start = std::time::Instant::now();
        for id in &ids {
            c1.write_document(*id, b"a small note\n").await.unwrap();
        }
        let written = start.elapsed();
        let start = std::time::Instant::now();
        c1.sync().await.unwrap();
        let synced = start.elapsed();
        let c2 = another_client(&c1).await;
        let start = std::time::Instant::now();
        c2.sync().await.unwrap();
        let pulled = start.elapsed();
        let start = std::time::Instant::now();
        for id in &ids {
            c2.read_document(*id, false).await.unwrap();
        }
        let read = start.elapsed();
        let c3 = test_core_on_disk_with_account().await;
        let burst: Vec<(String, Vec<u8>)> = (0..n)
            .map(|i| (format!("/inbox/{i}.md"), b"a small note\n".to_vec()))
            .collect();
        let start = std::time::Instant::now();
        c3.write_files(&burst).await.unwrap();
        let batched = start.elapsed();
        println!(
            "{n} files: in one write_files {:?}/file; one at a time: create {:?}/file, write {:?}/file, sync {:?}, another device's sync {:?}, then read {:?}/file",
            batched / n as u32,
            created / n as u32,
            written / n as u32,
            synced,
            pulled,
            read / n as u32
        );
    }
}

mod the_server_refuses_content_it_cant_account_for {
    use fleetlayer_sync::io::network::ApiError;
    use fleetlayer_sync::io::server::Server;
    use fleetlayer_sync::model::api::*;
    use fleetlayer_sync::model::crypto::AESEncrypted;
    use fleetlayer_sync::model::file_like::FileLike;
    use fleetlayer_sync::model::file_metadata::FileDiff;
    use fleetlayer_sync::model::signed_meta::SignedMeta;
    use fleetlayer_sync_testutil::{assert_matches, *};

    async fn local_meta(core: &Lb, path: &str) -> SignedMeta {
        let id = core.create_at_path(path).await.unwrap().id;
        core.begin_tx()
            .await
            .db()
            .local_metadata
            .get(&id)
            .unwrap()
            .clone()
    }

    fn with_content(meta: &SignedMeta, hmac: u8, size: usize) -> SignedMeta {
        let mut meta = meta.clone();
        meta.timestamped_value
            .value
            .set_hmac_and_size(Some([hmac; 32]), Some(size));
        meta
    }

    fn content(size: usize) -> AESEncrypted<Vec<u8>> {
        AESEncrypted { value: vec![7; size], nonce: vec![], _t: Default::default() }
    }

    async fn upsert(
        core: &Lb, updates: Vec<SignedMeta>, contents: Vec<(SignedMeta, usize)>,
    ) -> Result<(), ApiError<UpsertError>> {
        let request = UpsertRequestV3 {
            updates: updates.into_iter().map(FileDiff::new).collect(),
            new_contents: contents
                .into_iter()
                .map(|(meta, size)| NewDocumentContent { id: *meta.id(), content: content(size) })
                .collect(),
        };
        Server::upsert_file_metadata_v3(&core.client, core.get_account().unwrap(), request).await
    }

    #[tokio::test]
    async fn one_file_twice() {
        let core = test_core_with_account().await;
        let doc = local_meta(&core, "big.md").await;
        let counted = with_content(&doc, 1, 3000);
        let stored = with_content(&doc, 2, 1);

        let result = upsert(&core, vec![counted.clone(), stored], vec![(counted, 3000)]).await;

        assert_matches!(result, Err(ApiError::<UpsertError>::Endpoint(UpsertError::DiffMalformed)));
    }

    #[tokio::test]
    async fn content_for_a_folder() {
        let core = test_core_with_account().await;
        let folder = with_content(&local_meta(&core, "folder/").await, 1, 10);

        let result = upsert(&core, vec![folder.clone()], vec![(folder, 10)]).await;

        assert_matches!(result, Err(ApiError::<UpsertError>::Endpoint(UpsertError::DiffMalformed)));
    }

    #[tokio::test]
    async fn content_for_a_file_that_exists() {
        let core = test_core_with_account().await;
        let doc = local_meta(&core, "doc.md").await;
        upsert(&core, vec![doc.clone()], vec![]).await.unwrap();

        let again = with_content(&doc, 1, 10);
        let result = upsert(&core, vec![again.clone()], vec![(again, 10)]).await;

        assert!(result.is_err());
    }

    #[tokio::test]
    async fn content_of_another_size() {
        let core = test_core_with_account().await;
        let doc = with_content(&local_meta(&core, "doc.md").await, 1, 10);

        let result = upsert(&core, vec![doc.clone()], vec![(doc, 9)]).await;

        assert_matches!(
            result,
            Err(ApiError::<UpsertError>::Endpoint(UpsertError::SizeModificationInvalid))
        );
    }
}

/// Fleetlayer: a version carries who wrote it (a stamp the core keeps encrypted and never reads), to every device, and
/// only that version does.
#[tokio::test]
async fn a_stamp_travels_with_its_version_and_only_that_version() {
    let c1 = test_core_with_account().await;
    let ids = c1
        .write_files_stamped(&files(&[("/a/notes.md", "one\n")]), &[Some(b"first".to_vec())])
        .await
        .unwrap();
    let id = ids[0];
    let (hmac, stamp) = c1.read_stamp(id).await.unwrap();
    assert_eq!(stamp.as_deref(), Some(&b"first"[..]));
    c1.sync().await.unwrap();

    // a new device sees it, for the same version
    let c2 = another_client(&c1).await;
    c2.sync().await.unwrap();
    assert_eq!(c2.read_stamp(id).await.unwrap(), (hmac, Some(b"first".to_vec())));

    // an edit and a rename together: the edit's stamp goes up with its content
    c1.write_document_stamped(id, b"two\n", Some(b"second"))
        .await
        .unwrap();
    c1.rename_file(&id, "renamed.md").await.unwrap();
    c1.sync().await.unwrap();
    c2.sync().await.unwrap();
    assert_eq!(c2.read_stamp(id).await.unwrap().1.as_deref(), Some(&b"second"[..]));
    // a rename alone keeps it
    c2.rename_file(&id, "again.md").await.unwrap();
    c2.sync().await.unwrap();
    c1.sync().await.unwrap();
    assert_eq!(c1.read_stamp(id).await.unwrap().1.as_deref(), Some(&b"second"[..]));

    // a write that says nothing clears it: the record was for the version before
    c2.write_document(id, b"three\n").await.unwrap();
    c2.sync().await.unwrap();
    c1.sync().await.unwrap();
    assert_eq!(c1.read_stamp(id).await.unwrap().1, None);

    // a merge of two edits is a version nobody wrote alone
    c1.write_document_stamped(id, b"three\nfrom one\n", Some(b"one"))
        .await
        .unwrap();
    c2.write_document_stamped(id, b"from two\nthree\n", Some(b"two"))
        .await
        .unwrap();
    c1.sync().await.unwrap();
    c2.sync().await.unwrap();
    c1.sync().await.unwrap();
    assert_eq!(c1.read_document(id, false).await.unwrap(), b"from two\nthree\nfrom one\n");
    assert_eq!(c1.read_stamp(id).await.unwrap().1, None);
    assert_eq!(c2.read_stamp(id).await.unwrap().1, None);
}

#[tokio::test]
async fn a_stamp_too_long_is_refused() {
    let c1 = test_core_with_account().await;
    let id = c1.create_at_path("/notes.md").await.unwrap().id;
    let result = c1
        .write_document_stamped(id, b"x", Some(&vec![7; 5000]))
        .await;
    assert!(result.is_err());
    assert_eq!(c1.read_document(id, false).await.unwrap(), b"");
}

/// Fleetlayer: two devices writing the same content are writing the same version: the first stamp to reach the server
/// stays, and the second device has nothing left to send.
#[tokio::test]
async fn the_same_content_from_two_devices_settles_on_one_stamp() {
    let c1 = test_core_with_account().await;
    let id = c1.create_at_path("/notes.md").await.unwrap().id;
    c1.sync().await.unwrap();
    let c2 = another_client(&c1).await;
    c2.sync().await.unwrap();

    c1.write_document_stamped(id, b"same\n", Some(b"one"))
        .await
        .unwrap();
    c2.write_document_stamped(id, b"same\n", Some(b"two"))
        .await
        .unwrap();
    c1.sync().await.unwrap();
    c2.sync().await.unwrap();
    c1.sync().await.unwrap();

    assert!(c2.local_changes().await.is_empty());
    assert!(c1.local_changes().await.is_empty());
    assert_eq!(c2.read_stamp(id).await.unwrap().1.as_deref(), Some(&b"one"[..]));
    assert_eq!(c1.read_stamp(id).await.unwrap().1.as_deref(), Some(&b"one"[..]));
}

/// Fleetlayer: a delete made without seeing an edit that reached the server meanwhile loses to the edit. Lockbook's
/// engine let the delete win, and every device then dropped a version nobody had seen deleted (found by the folder
/// mirror's model, `crates/fleetlayer-models`).
#[tokio::test]
async fn an_edit_beats_a_delete_that_never_saw_it() {
    let c1 = test_core_with_account().await;
    let id = c1
        .write_files(&files(&[("/notes.md", "one\n")]))
        .await
        .unwrap()[0];
    c1.sync().await.unwrap();
    let c2 = another_client(&c1).await;
    c2.sync().await.unwrap();

    // edited on one device and synced, deleted on the other before it heard
    c1.write_document(id, b"two\n").await.unwrap();
    c1.sync().await.unwrap();
    c2.delete(&id).await.unwrap();
    c2.sync().await.unwrap();
    c1.sync().await.unwrap();
    for core in [&c1, &c2] {
        assert_eq!(core.read_document(id, false).await.unwrap(), b"two\n");
    }

    // a delete that saw the latest version still deletes
    c2.delete(&id).await.unwrap();
    c2.sync().await.unwrap();
    c1.sync().await.unwrap();
    assert!(c1.get_file_by_id(id).await.is_err());
}

/// Fleetlayer: the same for a folder: deleting it on a device that never saw an edit (or a new file) inside it keeps
/// the folder and what changed in it.
#[tokio::test]
async fn an_edit_inside_a_folder_beats_a_delete_of_the_folder_that_never_saw_it() {
    let c1 = test_core_with_account().await;
    let ids = c1
        .write_files(&files(&[("/notes/a.md", "one\n"), ("/notes/b.md", "b\n")]))
        .await
        .unwrap();
    c1.sync().await.unwrap();
    let c2 = another_client(&c1).await;
    c2.sync().await.unwrap();
    let folder = c2.get_by_path("/notes").await.unwrap().id;

    c1.write_document(ids[0], b"two\n").await.unwrap();
    c1.sync().await.unwrap();
    c2.delete(&folder).await.unwrap();
    c2.sync().await.unwrap();
    c1.sync().await.unwrap();
    for core in [&c1, &c2] {
        assert_eq!(core.read_document(ids[0], false).await.unwrap(), b"two\n");
    }

    // once seen, the folder goes
    c2.delete(&folder).await.unwrap();
    c2.sync().await.unwrap();
    c1.sync().await.unwrap();
    assert!(c1.get_by_path("/notes/a.md").await.is_err());
}

/// Fleetlayer: a file this device moved into a folder before deleting the folder counts as inside it, so an edit to
/// that file made elsewhere meanwhile keeps the folder and the edit.
#[tokio::test]
async fn an_edit_to_a_file_moved_into_a_deleted_folder_is_kept() {
    let c1 = test_core_with_account().await;
    let ids = c1
        .write_files(&files(&[("/x.md", "one\n"), ("/notes/b.md", "b\n")]))
        .await
        .unwrap();
    c1.sync().await.unwrap();
    let c2 = another_client(&c1).await;
    c2.sync().await.unwrap();
    let folder = c2.get_by_path("/notes").await.unwrap().id;

    c1.write_document(ids[0], b"two\n").await.unwrap();
    c1.sync().await.unwrap();
    c2.move_file(&ids[0], &folder).await.unwrap();
    c2.delete(&folder).await.unwrap();
    c2.sync().await.unwrap();
    c1.sync().await.unwrap();
    for core in [&c1, &c2] {
        assert_eq!(core.read_document(ids[0], false).await.unwrap(), b"two\n");
    }
}

/// Fleetlayer: a file moved into a folder elsewhere, which this device never saw there, keeps the folder this device
/// deleted.
#[tokio::test]
async fn a_file_moved_into_a_folder_elsewhere_survives_its_unseen_delete() {
    let c1 = test_core_with_account().await;
    let ids = c1
        .write_files(&files(&[("/notes/a.md", "one\n"), ("/old/b.md", "b\n")]))
        .await
        .unwrap();
    c1.sync().await.unwrap();
    let c2 = another_client(&c1).await;
    c2.sync().await.unwrap();
    let old = c1.get_by_path("/old").await.unwrap().id;

    c1.move_file(&ids[0], &old).await.unwrap();
    c1.sync().await.unwrap();
    c2.delete(&old).await.unwrap();
    c2.sync().await.unwrap();
    c1.sync().await.unwrap();
    for core in [&c1, &c2] {
        assert_eq!(core.read_document(ids[0], false).await.unwrap(), b"one\n");
    }
}
