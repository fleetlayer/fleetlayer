use super::*;

/// A harness plugin that knows one session's transcript, though it doesn't list that session.
struct Knows {
    id: String,
    path: String,
}

#[async_trait::async_trait]
impl fleetlayer_plugin::Handler for Knows {
    async fn request(&self, _peer: &fleetlayer_plugin::Peer, method: &str, p: Value) -> Result<Value, RpcError> {
        match (method, p["sessionId"].as_str()) {
            (ext::method::HARNESS_TRANSCRIPT, Some(id)) if id == self.id => Ok(json!({"path": self.path})),
            (ext::method::HARNESS_SUBAGENTS, Some(id)) if id == self.id => {
                Ok(json!({"subagents": [{"agentId": "a1", "description": "look around"}]}))
            }
            _ => Err(RpcError::refused("not mine")),
        }
    }
}

/// A session only its session manager lists (Claude Code too old for the harness plugin to list it, sc-11938):
/// its transcript and subagents are still read by its ID, where before the read was refused with -32011.
#[tokio::test]
async fn a_session_only_its_manager_lists_still_has_its_transcript_read() {
    crate::test_watchdog::watch();
    let d = tempfile::tempdir().unwrap();
    let id = "b98a7bf7-1ced-4d14-aa60-7e47ecec0a18";
    let path = d.path().join("t.jsonl");
    std::fs::write(&path, "{\"type\":\"user\",\"text\":\"hello\"}\n").unwrap();
    let h = std::sync::Arc::new(Knows { id: id.into(), path: path.to_string_lossy().into_owned() });
    let (a_tx, a_rx) = tokio::sync::mpsc::channel(16);
    let (b_tx, b_rx) = tokio::sync::mpsc::channel(16);
    let (to_plugin, _) = fleetlayer_plugin::connect_frames(a_rx, b_tx, h.clone());
    let (_plugin_side, _) = fleetlayer_plugin::connect_frames(b_rx, a_tx, h);
    let role = ext::HarnessRole { harnesses: vec!["claude".into()], transcripts: true, ..Default::default() };
    let plugin = crate::plugins::PluginHandle::running_for_test(
        "claude-code",
        ext::Roles { harness: Some(role), ..ext::Roles::default() },
        to_plugin,
    );
    let node = crate::Node::for_test_with(d.path(), vec![plugin]);
    let meta = ext::SessionMeta {
        harness: Some("claude".into()),
        address: Some("w1:p2".into()),
        tab: Some("talira infra".into()),
        running: Some(true),
        ..Default::default()
    };
    let info = fleetlayer_protocol::acp::SessionInfo {
        session_id: id.into(),
        cwd: Some("/home/talira/code/infra".into()),
        title: Some("talira infra".into()),
        updated_at: None,
        meta: Some(ext::meta_with(ext::meta_key::SESSION, &meta)),
    };
    node.registry.replace("herdr", crate::sessions::Role::Manager, vec![info]).await;
    assert!(node.registry.get(id).await.unwrap().harness_plugin.is_none());

    let read = read_here(&node, "talira infra", &l::TranscriptRange::default()).await.unwrap();
    assert_eq!(read.session_id, id);
    let data = base64::engine::general_purpose::STANDARD.decode(read.data).unwrap();
    assert!(String::from_utf8(data).unwrap().contains("hello"));

    let range = l::TranscriptRange { subagents: Some(true), ..Default::default() };
    let read = read_here(&node, "talira infra", &range).await.unwrap();
    let data = base64::engine::general_purpose::STANDARD.decode(read.data).unwrap();
    assert!(String::from_utf8(data).unwrap().contains("look around"));

    // A pane with no session ID yet (its placeholder) is refused as before, and never asked of the plugins.
    let other = ext::SessionMeta { address: Some("w1:p3".into()), tab: Some("shell".into()), ..meta };
    let info = fleetlayer_protocol::acp::SessionInfo {
        session_id: "@w1:p3".into(),
        cwd: None,
        title: None,
        updated_at: None,
        meta: Some(ext::meta_with(ext::meta_key::SESSION, &other)),
    };
    node.registry.replace("herdr", crate::sessions::Role::Manager, vec![info]).await;
    let e = read_here(&node, "shell", &l::TranscriptRange::default()).await.unwrap_err();
    assert!(e.message.contains("has no harness plugin that knows its transcript"), "{}", e.message);
}

/// The lines the phone app's own parser is tested with: both sides draw and serve the same images.
#[test]
fn an_image_line_is_only_the_image_with_an_absolute_path() {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("../../../apps/mobile/core/Tests/FleetlayerCoreTests/image-lines.json"))
            .unwrap();
    assert!(cases.len() > 10);
    for case in cases {
        let text = case["text"].as_str().unwrap();
        let paths: Vec<&str> = case["paths"].as_array().unwrap().iter().map(|p| p.as_str().unwrap()).collect();
        assert_eq!(l::image_lines(text), paths, "{text:?}");
    }
    assert_eq!(l::image_type(b"\x89PNG\r\n\x1a\n\0\0"), Some("png"));
    assert_eq!(l::image_type(b"\xff\xd8\xff\xe0"), Some("jpeg"));
    assert_eq!(l::image_type(b"GIF89a.."), Some("gif"));
    assert_eq!(l::image_type(b"RIFF\x10\0\0\0WEBPVP8 "), Some("webp"));
    assert_eq!(l::image_type(b"<svg xmlns"), None);
    assert_eq!(l::image_type(b"RIFF\x10\0\0\0WAVE"), None);
    assert_eq!(l::image_type(b""), None);
}

/// Through the transcript: a subagent's own conversation shows its images, a record is found only at its start,
/// the person's own line shows nothing, and a path that redaction changed is refused both ways.
#[test]
fn an_image_is_found_through_the_record_that_shows_it() {
    let dir = tempfile::tempdir().unwrap();
    let png: Vec<u8> = [&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A][..], &[7u8; 100]].concat();
    // Made up, and built here so the secret scanner has nothing to flag.
    let secret = &["tok_", "9f8e7d6c5b4a"].concat();
    std::fs::create_dir(dir.path().join(secret)).unwrap();
    let (plain, hidden) = (dir.path().join("shot.png"), dir.path().join(secret).join("shot.png"));
    std::fs::write(&plain, &png).unwrap();
    std::fs::write(&hidden, &png).unwrap();
    let (plain, hidden) = (plain.to_str().unwrap(), hidden.to_str().unwrap());
    let record = |kind: &str, text: &str| {
        format!("{}\n", json!({"type": kind, "message": {"role": kind, "content": [{"type": "text", "text": text}]}}))
    };
    let first = record("user", &format!("![mine]({plain})"));
    let second = record("assistant", &format!("![shot]({plain})\n![inside]({hidden})"));
    let transcript = dir.path().join("agent-a1.jsonl");
    std::fs::write(&transcript, format!("{first}{second}")).unwrap();
    let s = fleetlayer_secrets::Secret { reference: "op://v/i/f".into(), value: secret.into() };
    let scrubber = fleetlayer_secrets::scrub::Scrubber::new(std::slice::from_ref(&s));
    let at = first.len() as u64;
    let ask = |agent: Option<&str>, at: u64, path: &str| {
        let range = TranscriptRange { agent_id: agent.map(str::to_string), ..Default::default() };
        let image = l::ImageAsk { at, path: path.into() };
        shown_image(&transcript, "claude-jsonl", "", &scrubber, &range, &image, "api").map(|r| r.data)
    };
    // The session's own conversation and a subagent's (read with its agentId) both show theirs.
    assert_eq!(ask(None, at, plain).unwrap(), png);
    assert_eq!(ask(Some("a1"), at, plain).unwrap(), png);
    // Only at the record's start, and never the person's own line.
    assert!(ask(None, at + 1, plain).is_err());
    assert!(ask(None, 0, plain).is_err());
    // The path with a secret in it: a reader was shown another path, so neither is served.
    let (shown, _) = scrubber.scrub(hidden);
    assert_ne!(shown, hidden);
    assert!(ask(None, at, hidden).unwrap_err().contains("no message"));
    assert!(ask(None, at, &shown).unwrap_err().contains("no message"));
}

#[test]
fn an_image_is_read_only_when_a_message_shows_it_and_only_as_an_image() {
    let dir = tempfile::tempdir().unwrap();
    let png: Vec<u8> = [&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A][..], &[7u8; 5000]].concat();
    let shot = dir.path().join("shot one.png");
    std::fs::write(&shot, &png).unwrap();
    let path = shot.to_str().unwrap();
    // Only an assistant's line that is the image and nothing else.
    let items =
        |kind: &str, text: &str| format!("{}\n", json!({"id": "10.0", "kind": kind, "text": text})).into_bytes();
    assert!(shows_image(&items("assistant", &format!("Here it is:\n\n![the page]({path})\n\nDone.")), path));
    assert!(!shows_image(&items("assistant", &format!("see ![the page]({path}) there")), path));
    assert!(!shows_image(&items("assistant", &format!("the file is {path}")), path));
    assert!(!shows_image(&items("user", &format!("![x]({path})")), path));
    assert!(!shows_image(&items("result", &format!("![x]({path})")), path));
    assert!(!shows_image(&items("assistant", &format!("![x]({path})")), "/etc/passwd"));
    // Read in pieces.
    let first = read_image(path, "", 0, Some(4096)).unwrap();
    assert_eq!((first.kind, first.size, first.offset, first.data.len()), ("png", 5008, 0, 4096));
    let rest = read_image(path, "", 4096, None).unwrap();
    assert_eq!([first.data, rest.data].concat(), png);
    assert!(read_image(path, "", 9999, None).unwrap().data.is_empty());
    // Under the session's user's home.
    let home = dir.path().to_str().unwrap();
    assert_eq!(read_image("~/shot one.png", home, 0, None).unwrap().size, 5008);
    // Not an image by its bytes, whatever its name; never SVG.
    std::fs::write(dir.path().join("notes.png"), "token = abc").unwrap();
    assert!(
        read_image(dir.path().join("notes.png").to_str().unwrap(), "", 0, None).unwrap_err().contains("isn't a PNG")
    );
    std::fs::write(dir.path().join("a.svg"), "<svg xmlns='http://www.w3.org/2000/svg'/>").unwrap();
    assert!(read_image(dir.path().join("a.svg").to_str().unwrap(), "", 0, None).is_err());
    // Not relative, not climbing, not too big.
    assert!(read_image("shot one.png", "", 0, None).is_err());
    assert!(read_image(&format!("{home}/x/../shot one.png"), "", 0, None).is_err());
    let big = std::fs::File::create(dir.path().join("big.png")).unwrap();
    big.set_len(l::IMAGE_MAX + 1).unwrap();
    assert!(read_image(dir.path().join("big.png").to_str().unwrap(), "", 0, None).unwrap_err().contains("too big"));
    // Never through a link, a pipe or a folder.
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&shot, dir.path().join("link.png")).unwrap();
        assert!(read_image(dir.path().join("link.png").to_str().unwrap(), "", 0, None).is_err());
        let fifo = dir.path().join("pipe.png");
        assert!(std::process::Command::new("mkfifo").arg(&fifo).status().unwrap().success());
        assert!(read_image(fifo.to_str().unwrap(), "", 0, None).is_err());
        assert!(read_image(home, "", 0, None).is_err());
    }
}

#[test]
fn subagents_leave_the_node_redacted_whole_then_cut() {
    let secret = "tok_0123456789abcdef";
    // The secret starts before the 200th character and ends after it: cut first, its start would get out.
    let long = format!("{}{secret} and the rest", "x".repeat(190));
    let agent = |id: &str, description: &str| ext::Subagent {
        agent_id: id.into(),
        description: Some(description.into()),
        kind: Some(format!("Explore {secret}")),
        started_at: Some("2026-11-28T10:03:07.639Z".into()),
        updated_at: Some(secret.into()),
        finished: false,
    };
    let list = vec![
        agent("a9", &long),
        agent("a9", "the same one again"),
        agent("../a9", "not an ID"),
        agent("b7", "Fix \u{202e}the\nbuild"),
        // Codex's: a child thread's UUID.
        agent("01a2306c-2e9f-7bf1-9261-6c23dd6f2ab7", "look around"),
        agent("-rf", "not an ID"),
    ];
    let out = tidy_subagents(list, |text| text.replace(secret, "[redacted]"));
    assert_eq!(
        out.iter().map(|a| a.agent_id.as_str()).collect::<Vec<_>>(),
        ["a9", "b7", "01a2306c-2e9f-7bf1-9261-6c23dd6f2ab7"]
    );
    let all = serde_json::to_string(&out).unwrap();
    assert!(!all.contains("tok_"), "{all}");
    assert_eq!(out[0].description.as_ref().map(|d| d.chars().count()), Some(200));
    assert!(out[0].description.as_deref().unwrap().ends_with("[redacted]"));
    assert_eq!(out[0].kind.as_deref(), Some("Explore [redacted]"));
    assert_eq!((out[0].started_at.as_deref(), &out[0].updated_at), (Some("2026-11-28T10:03:07.639Z"), &None));
    assert_eq!(out[1].description.as_deref(), Some("Fix <U+202E>the<U+000A>build"));
}

fn file(text: &str) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("t.jsonl");
    std::fs::write(&p, text).unwrap();
    (dir, p)
}

fn r(offset: Option<u64>, tail: Option<u64>, max: Option<u64>) -> TranscriptRange {
    TranscriptRange { offset, tail, max, ..Default::default() }
}

fn read(p: &Path, range: &TranscriptRange) -> Lines {
    read_range(p, range, &mut |_, b: &[u8]| b.to_vec()).unwrap()
}

fn text(l: &Lines) -> &str {
    std::str::from_utf8(&l.data).unwrap()
}

fn values(l: &Lines) -> Vec<Value> {
    text(l).lines().map(|line| serde_json::from_str(line).unwrap()).collect()
}

/// A Claude Code line of `kind` whose text is `body`.
fn line(kind: &str, body: &str) -> String {
    let content = if kind == "tool_result" {
        json!([{"type": "tool_result", "tool_use_id": "t1", "content": body}])
    } else {
        json!([{"type": "text", "text": body}])
    };
    let kind = if kind == "tool_result" { "user" } else { kind };
    format!("{}\n", json!({"type": kind, "uuid": "u", "message": {"role": kind, "content": content}}))
}

/// A read as timeline items: their IDs, and the chunk.
fn items_of(p: &std::path::Path, range: TranscriptRange) -> (Vec<String>, Lines) {
    let range = TranscriptRange { timeline: Some(true), ..range };
    let cx = fleetlayer_timeline::Context { format: "claude-jsonl", home: "", subagent: false };
    let kinds = range.kinds.clone();
    let l = read_range(p, &range, &mut |at, b: &[u8]| {
        timeline_line(cx, kinds.as_ref(), at, &String::from_utf8_lossy(b), b.len() as u64, &[])
    })
    .unwrap();
    let ids = String::from_utf8(l.data.clone())
        .unwrap()
        .lines()
        .map(|line| {
            let v: Value = serde_json::from_str(line).unwrap();
            format!("{} {}", v["id"].as_str().unwrap(), v["kind"].as_str().unwrap())
        })
        .collect();
    (ids, l)
}

#[test]
fn a_timeline_pages_forward_and_backward_by_the_records_offsets() {
    let user = r#"{"type":"user","message":{"content":"fix it"}}"#;
    let noise = r#"{"type":"ai-title","title":"x"}"#;
    let turn = r#"{"type":"assistant","message":{"content":[{"type":"text","text":"On it."},{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"ls"}}]}}"#;
    let result =
        r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"a.rs"}]}}"#;
    let (_d, p) = file(&format!("{user}\n{noise}\n{turn}\n{result}\nnot json\n{{\"type\":\"user\",\"mess"));
    let o2 = (user.len() + noise.len()) as u64 + 2;
    let o3 = o2 + turn.len() as u64 + 1;
    let o4 = o3 + result.len() as u64 + 1;
    let end = o4 + "not json\n".len() as u64;

    let (ids, l) = items_of(&p, r(Some(0), None, None));
    assert_eq!(
        ids,
        [
            "0.0 user".to_string(),
            format!("{o2}.0 assistant"),
            format!("{o2}.1 tool"),
            format!("{o3}.0 result"),
            format!("{o4}.0 notice"),
        ],
        "a record with nothing to show gives nothing; one that isn't JSON says so; the half-written last line waits"
    );
    assert_eq!((l.offset, l.next, l.cut), (0, end, 0));

    // Nothing new: an empty page, and the reader stays where it was.
    let (ids, l) = items_of(&p, r(Some(end), None, None));
    assert!(ids.is_empty());
    assert_eq!(l.next, end);

    // The newest records that begin in the last bytes, then the page before them.
    let size = std::fs::metadata(&p).unwrap().len();
    let (ids, l) = items_of(&p, r(None, Some(size - o3), None));
    assert_eq!(ids, [format!("{o3}.0 result"), format!("{o4}.0 notice")]);
    assert_eq!(l.offset, o3);
    let older = TranscriptRange { tail: Some(1 << 20), before: Some(l.offset), ..Default::default() };
    let (ids, l) = items_of(&p, older);
    assert_eq!(ids, ["0.0 user".to_string(), format!("{o2}.0 assistant"), format!("{o2}.1 tool")]);
    assert_eq!(l.offset, 0);

    // Only some kinds: `types` (for raw lines) is ignored.
    let some = TranscriptRange {
        offset: Some(0),
        kinds: Some(vec!["user".into(), "assistant".into()]),
        types: Some(vec!["nothing".into()]),
        ..Default::default()
    };
    let (ids, l) = items_of(&p, some);
    assert_eq!(ids, ["0.0 user".to_string(), format!("{o2}.0 assistant")]);
    assert_eq!(l.next, end);
}

#[test]
fn a_timeline_page_holds_what_fits_and_says_where_the_next_starts() {
    let line = |i: usize| format!(r#"{{"type":"user","message":{{"content":"message {i}"}}}}"#);
    let text: String = (0..50).map(|i| line(i) + "\n").collect();
    let (_d, p) = file(&text);
    let (first, l) = items_of(&p, r(Some(0), None, Some(300)));
    assert!(first.len() > 1 && first.len() < 50, "{first:?}");
    let (rest, l2) = items_of(&p, r(Some(l.next), None, None));
    assert_eq!(first.len() + rest.len(), 50, "no record twice, none missed");
    assert_eq!(l2.next, text.len() as u64);
}

#[test]
fn a_read_from_inside_a_line_starts_at_the_next_line() {
    let (_d, p) = file("first line\nsecond\nthird\n");
    for inside in 1..11 {
        let l = read(&p, &r(Some(inside), None, None));
        assert_eq!((l.offset, l.data.as_slice()), (11, &b"second\nthird\n"[..]), "from byte {inside}");
    }
    let l = read(&p, &r(Some(11), None, None));
    assert_eq!((l.offset, l.data.as_slice()), (11, &b"second\nthird\n"[..]));
    // Inside the last whole line: nothing, and the next read starts after it.
    let l = read(&p, &r(Some(20), None, None));
    assert_eq!((l.data.len(), l.next), (0, 24));
    // One line only, when asked.
    let one = TranscriptRange { offset: Some(0), lines: Some(1), ..Default::default() };
    let l = read(&p, &one);
    assert_eq!((l.data.as_slice(), l.next), (&b"first line\n"[..], 11));
}

#[test]
fn a_timelines_tail_keeps_the_newest_that_fit_and_says_where_it_begins() {
    let line = |i: usize| format!(r#"{{"type":"user","message":{{"content":"message {i}"}}}}"#);
    let text: String = (0..50).map(|i| line(i) + "\n").collect();
    let (_d, p) = file(&text);
    let (newest, l) = items_of(&p, r(None, Some(1 << 20), Some(300)));
    assert!(newest.len() > 1 && newest.len() < 50, "{newest:?}");
    assert!(newest.last().unwrap().starts_with(&format!("{}.0", text.len() - line(49).len() - 1)));
    assert!(newest[0].starts_with(&format!("{}.0", l.offset)), "the page begins at its oldest record");
    // Every page before it, until the start: each record once.
    let (mut count, mut before) = (newest.len(), l.offset);
    while before > 0 {
        let older = TranscriptRange { tail: Some(1 << 20), before: Some(before), max: Some(300), ..Default::default() };
        let (ids, l) = items_of(&p, older);
        assert!(l.offset < before, "a page always goes further back");
        count += ids.len();
        before = l.offset;
    }
    assert_eq!(count, 50);
}

#[test]
fn a_record_too_long_or_with_too_much_to_show_says_so() {
    let cx = fleetlayer_timeline::Context { format: "claude-jsonl", home: "", subagent: false };
    let blocks: Vec<Value> = (0..150).map(|_| json!({"type": "text", "text": "x".repeat(20_000)})).collect();
    let big = json!({"type": "assistant", "message": {"content": blocks}}).to_string();
    let out = String::from_utf8(timeline_line(cx, None, 7, &big, big.len() as u64, &[])).unwrap();
    assert_eq!(out.lines().count(), 1);
    assert!(out.contains("can't be shown") && out.contains("\"7.0\""), "{out}");
}

#[test]
fn an_epoch_names_the_file_by_its_first_line() {
    let (_d, p) = file("{\"type\":\"us");
    assert_eq!(epoch(&p), None, "no whole line yet");
    std::fs::write(&p, "{\"type\":\"user\"}\n").unwrap();
    let first = epoch(&p).unwrap();
    std::fs::write(&p, "{\"type\":\"user\"}\n{\"type\":\"assistant\"}\n").unwrap();
    assert_eq!(epoch(&p).as_deref(), Some(first.as_str()), "it grew: the same transcript");
    std::fs::write(&p, "{\"type\":\"summary\"}\n").unwrap();
    assert_ne!(epoch(&p).as_deref(), Some(first.as_str()), "replaced: another");
}

#[test]
fn only_whole_lines_come_back() {
    let (_d, p) = file("{\"a\":1}\n{\"b\":2}\n{\"c\":");
    let l = read(&p, &r(None, None, None));
    assert_eq!((l.offset, text(&l), l.next, l.size), (0, "{\"a\":1}\n{\"b\":2}\n", 16, 21));
    // Following on from where the last read stopped: the half-written line waits.
    let l = read(&p, &r(Some(16), None, None));
    assert_eq!((l.offset, l.data.len(), l.next), (16, 0, 16));
    let l = read(&p, &r(Some(0), None, Some(10)));
    assert_eq!((text(&l), l.next), ("{\"a\":1}\n", 8), "a limit cuts at the last whole line");
}

#[test]
fn a_tail_starts_at_a_line() {
    let (_d, p) = file("line one\nline two\nline three\n");
    let l = read(&p, &r(None, Some(14), None));
    assert_eq!((l.offset, text(&l)), (18, "line three\n"), "the line that begins inside the tail");
    let l = read(&p, &r(None, Some(20), None));
    assert_eq!((l.offset, text(&l)), (9, "line two\nline three\n"), "a tail that starts on a line keeps it");
    assert_eq!(read(&p, &r(None, Some(1000), None)).offset, 0);
}

/// The overseer's case: a transcript whose last lines are each longer than the tail and than a read. Each comes
/// back cut, still JSON in Claude Code's shape, never as nothing.
#[test]
fn a_tail_shorter_than_the_last_line_still_returns_it_cut() {
    let big = "x".repeat(3 << 20);
    let (_d, p) = file(&format!("{}{}{}", line("user", "hello"), line("tool_result", &big), line("tool_result", &big)));
    let l = read(&p, &r(None, Some(1000), None));
    assert_eq!(l.cut, 1);
    let v = values(&l);
    assert_eq!(v.len(), 1);
    assert_eq!(v[0]["type"], "user");
    let cut = v[0]["message"]["content"][0]["content"].as_str().unwrap();
    assert!(cut.ends_with("…[cut: 3.1 MB]") && cut.len() < TRANSCRIPT_CHUNK_MAX as usize, "{}", cut.len());
    assert!(v[0][l::TRANSCRIPT_CUT_KEY]["bytes"].as_u64().unwrap() > 3 << 20);
    assert_eq!(l.next, l.size);
    assert!(l.data.len() <= TRANSCRIPT_CHUNK_MAX as usize);
}

/// Following a transcript page by page across over-long lines: every line comes once, in order, and `next` always
/// lands on the start of a line in the file.
#[test]
fn pages_stay_on_lines_across_cut_lines() {
    let mut all = String::new();
    for i in 0..6 {
        let body = if i % 2 == 1 { "y".repeat(50_000) } else { format!("turn {i}") };
        all.push_str(&line("assistant", &body));
    }
    let (_d, p) = file(&all);
    let mut range = TranscriptRange { offset: Some(0), max: Some(30_000), line_max: Some(4096), ..Default::default() };
    let mut got = vec![];
    loop {
        let l = read(&p, &range);
        if l.data.is_empty() {
            assert_eq!(l.next, l.size);
            break;
        }
        assert!(l.next == l.size || all.as_bytes()[l.next as usize - 1] == b'\n');
        got.extend(values(&l));
        range.offset = Some(l.next);
    }
    assert_eq!(got.len(), 6);
    for (i, v) in got.iter().enumerate() {
        let t = v["message"]["content"][0]["text"].as_str().unwrap();
        if i % 2 == 1 {
            assert!(t.len() < 4096 && t.ends_with("…[cut: 50 KB]"), "{i}: {}", t.len());
        } else {
            assert_eq!(t, format!("turn {i}"));
            assert!(v.get(l::TRANSCRIPT_CUT_KEY).is_none());
        }
    }
}

/// `types` keeps the conversation and passes over tool results, so a tail of a transcript full of them still
/// brings back the newest turns; the newest are the ones kept when they don't all fit.
#[test]
fn types_keep_the_newest_turns() {
    let mut all = String::new();
    for i in 0..20 {
        all.push_str(&line("user", &format!("question {i}")));
        all.push_str(&line("tool_result", &"z".repeat(100_000)));
        all.push_str(&line("assistant", &format!("answer {i}")));
    }
    let (_d, p) = file(&all);
    let types = Some(vec!["user".to_string(), "assistant".to_string()]);
    let range = TranscriptRange { tail: Some(10 << 20), max: Some(1000), types, ..Default::default() };
    let l = read(&p, &range);
    let v = values(&l);
    assert!(v.len() >= 4, "{}", v.len());
    assert_eq!(v.last().unwrap()["message"]["content"][0]["text"], "answer 19");
    assert!(v.iter().all(|v| v["message"]["content"][0]["type"] == "text"));
    assert_eq!(l.next, l.size);
    // The tool results between the first line sent and the end were passed over.
    assert_eq!(l.skipped as usize, v.len() / 2);
    // A forward read with the same filter.
    let range = TranscriptRange { offset: Some(0), types: range.types.clone(), ..Default::default() };
    let l = read(&p, &range);
    assert_eq!((values(&l).len(), l.skipped, l.offset, l.next), (40, 20, 0, l.size));
}

/// A Codex rollout's turns are `response_item` lines: `types: user,assistant` keeps its messages and tool calls, and
/// passes over tool output, reasoning and Codex's own events (sc-12674: the overseer read nothing of a Codex session).
#[test]
fn types_read_a_codex_rollouts_conversation() {
    let item = |payload: &str| format!("{{\"timestamp\":\"t\",\"type\":\"response_item\",\"payload\":{payload}}}\n");
    let all = [
        r#"{"type":"session_meta","payload":{"id":"x"}}"#.to_string() + "\n",
        item(r#"{"type":"message","role":"user","content":[{"type":"input_text","text":"run it"}]}"#),
        item(r#"{"type":"reasoning","summary":[]}"#),
        item(r#"{"type":"function_call","name":"exec","arguments":"{}"}"#),
        item(r#"{"type":"custom_tool_call_output","call_id":"c","output":"lots"}"#),
        r#"{"type":"event_msg","payload":{"type":"token_count"}}"#.to_string() + "\n",
        item(r#"{"type":"message","role":"assistant","content":[{"type":"output_text","text":"done"}]}"#),
    ]
    .concat();
    let (_d, p) = file(&all);
    let types = Some(vec!["user".to_string(), "assistant".to_string()]);
    let range = TranscriptRange { offset: Some(0), types, ..Default::default() };
    let v = values(&read(&p, &range));
    let kinds: Vec<&str> = v.iter().map(|v| v["payload"]["type"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["message", "function_call", "message"]);
    let range = TranscriptRange { offset: Some(0), types: Some(vec!["tool_result".into()]), ..Default::default() };
    assert_eq!(values(&read(&p, &range))[0]["payload"]["output"], "lots");
}

/// A message that arrived while Claude was working is a `queued_command` attachment: `types: user` keeps it, and
/// passes over every other attachment.
#[test]
fn types_user_keeps_messages_queued_mid_turn() {
    let queued = r#"{"type":"attachment","attachment":{"type":"queued_command","origin":{"kind":"human"},"prompt":"Group them by machine."}}"#;
    let other = r#"{"type":"attachment","attachment":{"type":"skill_listing","content":"x"}}"#;
    let (_d, p) = file(&format!("{}{queued}\n{other}\n{}", line("user", "start"), line("assistant", "ok")));
    let range = TranscriptRange { offset: Some(0), types: Some(vec!["user".into()]), ..Default::default() };
    let v = values(&read(&p, &range));
    assert_eq!(v.len(), 2, "{v:?}");
    assert_eq!(v[1]["attachment"]["prompt"], "Group them by machine.");
}

/// A line too long to read whole becomes a marker with its type and its start.
#[test]
fn a_line_too_long_to_read_whole_becomes_a_marker() {
    let big = format!("{{\"type\":\"user\",\"message\":{{\"content\":\"{}\"}}}}\n", "q".repeat(LINE_MEM_MAX + 10));
    let (_d, p) = file(&format!("{}{big}", line("assistant", "hi")));
    let l = read(&p, &r(None, Some(10), None));
    let v = values(&l);
    assert_eq!((v.len(), l.cut), (1, 1));
    assert_eq!(v[0]["type"], "user");
    let cut = &v[0][l::TRANSCRIPT_CUT_KEY];
    assert_eq!(cut["bytes"].as_u64().unwrap() as usize, big.len() - 1);
    assert!(cut["head"].as_str().unwrap().starts_with("{\"type\":\"user\""));
    assert!(cut["head"].as_str().unwrap().ends_with("…[cut: 67.1 MB]"));
}

#[test]
fn before_ends_a_read_for_paging_backwards() {
    let (_d, p) = file("one\ntwo\nthree\nfour\n");
    let range = TranscriptRange { tail: Some(10), before: Some(14), ..Default::default() };
    let l = read(&p, &range);
    assert_eq!((text(&l), l.offset, l.next), ("two\nthree\n", 4, 14));
}

fn tfile(dir: &Path, session: &str, agent: Option<&str>, text: &str) -> ext::TranscriptFile {
    let p = dir.join(format!("{session}-{}.jsonl", agent.unwrap_or("main")));
    std::fs::write(&p, text).unwrap();
    ext::TranscriptFile {
        session_id: session.into(),
        agent_id: agent.map(str::to_string),
        path: p.to_string_lossy().into_owned(),
        format: "claude-jsonl".into(),
    }
}

fn later() -> std::time::Instant {
    std::time::Instant::now() + std::time::Duration::from_secs(30)
}

/// "Who has this ID?": every transcript's lines holding the text, whatever its case, with where each starts, its
/// type and time, and the text around it; at most `per` hits in one transcript and `limit` in all.
#[test]
fn a_search_finds_the_text_in_every_transcript_whatever_its_case() {
    let dir = tempfile::tempdir().unwrap();
    let first = r#"{"type":"user","timestamp":"2026-11-28T05:00:00Z","message":{"content":"look at SC-4242 please"}}"#;
    let a = tfile(
        dir.path(),
        "s-a",
        None,
        &format!("{}\n{first}\n{}\n", line("assistant", "hi").trim(), line("assistant", "sc-4242 done").trim()),
    );
    let b = tfile(dir.path(), "s-b", Some("a1b2"), &line("assistant", "nothing here"));
    let c = tfile(
        dir.path(),
        "s-c",
        Some("c3d4"),
        &line("assistant", &format!("{}Sc-4242{}", "x".repeat(1000), "y".repeat(1000))),
    );
    let found = search_files(vec![a, b, c], "sc-4242", 50, 3, later(), &mut |w: &str| w.to_string());
    assert_eq!((found.searched, found.partial), (3, false));
    assert_eq!(found.hits.len(), 3);
    let first_hit = found.hits.iter().find(|h| h.session_id == "s-a").unwrap();
    let hi = line("assistant", "hi");
    assert_eq!(first_hit.offset as usize, hi.len());
    assert_eq!(
        (first_hit.kind.as_deref(), first_hit.timestamp.as_deref()),
        (Some("user"), Some("2026-11-28T05:00:00Z"))
    );
    assert!(first_hit.excerpt.contains("look at SC-4242 please"), "{}", first_hit.excerpt);
    let sub = found.hits.iter().find(|h| h.session_id == "s-c").unwrap();
    assert_eq!(sub.agent_id.as_deref(), Some("c3d4"));
    assert!(sub.excerpt.starts_with('…') && sub.excerpt.ends_with('…') && sub.excerpt.len() < 400, "{}", sub.excerpt);
    assert!(sub.excerpt.contains("Sc-4242"));

    let a = tfile(dir.path(), "s-a", None, &line("assistant", "sc-4242").repeat(10));
    let found = search_files(vec![a.clone()], "SC-4242", 50, 3, later(), &mut |w: &str| w.to_string());
    assert_eq!(found.hits.len(), 3, "at most per_session in one transcript");
    let found = search_files(vec![a.clone(), a], "SC-4242", 2, 3, later(), &mut |w: &str| w.to_string());
    assert_eq!((found.hits.len(), found.partial), (2, true), "the limit stops it, with a transcript left");
}

/// Files are read a piece at a time, never a line whole: a text split across two pieces is still found, once a
/// line, with the line's own start, even deep inside a line far longer than a piece.
#[test]
fn a_search_reads_pieces_and_finds_text_across_them_once_a_line() {
    let dir = tempfile::tempdir().unwrap();
    let long = line("tool_result", &format!("{}ORDER-77881 and order-77881 again", "z".repeat(5000)));
    let short = line("assistant", "see order-77881");
    let f = tfile(dir.path(), "s", None, &format!("{long}{short}"));
    for chunk in [7, 16, 1000, 1 << 20] {
        let found =
            search_files_in(vec![f.clone()], "order-77881", 50, 10, later(), chunk, &mut |w: &str| w.to_string());
        let offsets: Vec<u64> = found.hits.iter().map(|h| h.offset).collect();
        assert_eq!(offsets, [0, long.len() as u64], "chunk {chunk}: one hit a line, at the line's start");
        assert_eq!(found.hits[0].kind.as_deref(), Some("user"));
        assert!(found.hits[0].excerpt.contains("ORDER-77881"), "{}", found.hits[0].excerpt);
        assert!(found.hits[0].excerpt.len() < 400);
    }
}

/// A text that shares six characters with a delivered secret finds nothing, answered as a search that found
/// nothing, so hit or miss can't recover the secret a character at a time.
#[test]
fn a_search_for_a_piece_of_a_secret_finds_nothing() {
    let s = fleetlayer_secrets::Secret { reference: "op://v/i/f".into(), value: "tok_9f8e7d6c5b4a".into() };
    let scrubber = fleetlayer_secrets::scrub::Scrubber::new(std::slice::from_ref(&s));
    assert!(scrubber.overlaps("tok_9f", SECRET_OVERLAP));
    assert!(!scrubber.overlaps("order-77881", SECRET_OVERLAP));
}

/// The text around a hit is redacted before it's cut, so a secret beside an ID never shows.
#[test]
fn a_search_excerpt_is_redacted() {
    let dir = tempfile::tempdir().unwrap();
    let f = tfile(dir.path(), "s", None, &line("assistant", "deploy key tok_9f8e7d6c for order-77881 today"));
    let found =
        search_files(vec![f], "order-77881", 50, 3, later(), &mut |w: &str| w.replace("tok_9f8e7d6c", "[REDACTED x]"));
    let e = &found.hits[0].excerpt;
    assert!(e.contains("[REDACTED x] for order-77881") && !e.contains("9f8e"), "{e}");
}

/// Text found only inside encoded data (a pasted picture's base64) isn't a hit; the same text in words beside it is,
/// and its excerpt leaves the data out.
#[test]
fn a_hit_inside_a_blob_is_not_a_hit() {
    let dir = tempfile::tempdir().unwrap();
    let blob = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk".repeat(4);
    let f = tfile(dir.path(), "s", None, &line("assistant", &format!("image {blob} attached")));
    let found = search_files(vec![f], "SUhE", 50, 3, later(), &mut |w: &str| w.to_string());
    assert!(found.hits.is_empty(), "{:?}", found.hits);
    let g = tfile(dir.path(), "t", None, &line("assistant", &format!("the bug {blob} is in the image picker")));
    let found = search_files(vec![g], "image picker", 50, 3, later(), &mut |w: &str| w.to_string());
    let e = &found.hits[0].excerpt;
    assert!(e.contains("the bug … is in the image picker") && !e.contains("SUhE"), "{e}");
}

#[test]
fn the_top_level_type_is_found_in_a_head() {
    assert_eq!(top_level_type(br#"{"message":{"type":"x"},"type" : "assistant","#).as_deref(), Some("assistant"));
    assert_eq!(top_level_type(br#"{"a":"\"type\"","type":"user""#).as_deref(), Some("user"));
    assert_eq!(top_level_type(br#"{"message":{"type":"x","content":"#), None);
}

/// A delivered secret in a transcript line, as Claude Code writes one (inside a JSON string, so JSON-escaped), is
/// redacted before the line is cut, and the copy still decodes.
#[test]
fn secrets_are_redacted_before_a_line_is_cut() {
    let home = tempfile::tempdir().unwrap();
    let s = fleetlayer_secrets::Secret {
        reference: "op://vault/item/token".into(),
        value: "tok_\"quoted\"_9f8e7d6c5b4a".into(),
    };
    fleetlayer_secrets::registry::register(home.path(), "1password", std::slice::from_ref(&s)).unwrap();
    let secrets = crate::secrets::Secrets::new(home.path().to_path_buf());
    let scrubber = secrets.scrubber();
    // The secret sits where a cut would split it.
    let body = format!("{}the token is {}{}", "a".repeat(2000), s.value, "b".repeat(5000));
    let (_d, p) = file(&line("assistant", &body));
    for line_max in [None, Some(2030)] {
        let range = TranscriptRange { line_max, ..Default::default() };
        let l = read_range(&p, &range, &mut |_, b: &[u8]| {
            scrubber.scrub(&String::from_utf8_lossy(b)).0.into_owned().into_bytes()
        })
        .unwrap();
        let out = text(&l);
        assert!(!out.contains("9f8e") && !out.contains("tok_"), "{out}");
        let v = values(&l);
        let t = v[0]["message"]["content"][0]["text"].as_str().unwrap();
        assert!(line_max.is_some() || t.contains("the token is [REDACTED op://vault/item/token]"), "{t}");
    }
}
