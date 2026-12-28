use super::*;

/// A daemon for tests: answers initialize and records what it's sent, then sends one approval request.
async fn fake_daemon(dir: &Path) -> (PathBuf, mpsc::UnboundedReceiver<Value>) {
    let path = dir.join("app-server-control.sock");
    let listener = tokio::net::UnixListener::bind(&path).unwrap();
    let (seen_tx, seen) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let ws = tokio_tungstenite::accept_async(stream).await.unwrap();
        let (mut sink, mut source) = ws.split();
        while let Some(Ok(Message::Text(t))) = source.next().await {
            let v: Value = serde_json::from_str(&t).unwrap();
            let _ = seen_tx.send(v.clone());
            match v["method"].as_str() {
                Some("initialize") => {
                    let answer = json!({"id": v["id"], "result": {"userAgent": "codex"}});
                    sink.send(Message::text(answer.to_string())).await.unwrap();
                    let ask = json!({"id": 0, "method": "item/commandExecution/requestApproval",
                        "params": {"threadId": "t1", "turnId": "u1", "itemId": "i1", "command": "rm -rf build", "startedAtMs": 1}});
                    sink.send(Message::text(ask.to_string())).await.unwrap();
                    let refresh = json!({"id": 1, "method": "account/chatgptAuthTokens/refresh", "params": {}});
                    sink.send(Message::text(refresh.to_string())).await.unwrap();
                }
                Some("thread/loaded/list") => {
                    let answer = json!({"id": v["id"], "result": {"data": ["t1"]}});
                    sink.send(Message::text(answer.to_string())).await.unwrap();
                }
                Some("turn/steer") => {
                    let answer = json!({"id": v["id"], "error": {"code": -32600, "message": "no turn is running"}});
                    sink.send(Message::text(answer.to_string())).await.unwrap();
                }
                _ => {}
            }
        }
    });
    (path, seen)
}

#[tokio::test]
async fn attaches_calls_and_answers_what_it_understands() {
    let d = tempfile::tempdir().unwrap();
    let (path, mut seen) = fake_daemon(d.path()).await;
    let (client, mut incoming) = Client::connect(&path, "0.0.0").await.unwrap();
    let init = seen.recv().await.unwrap();
    assert_eq!(init["params"]["capabilities"]["requiredHumanApproval"], true, "human approvals reach it");
    assert_eq!(seen.recv().await.unwrap()["method"], "initialized");
    assert_eq!(client.call("thread/loaded/list", json!({})).await.unwrap()["data"][0], "t1");
    assert_eq!(client.call("turn/steer", json!({})).await.unwrap_err(), "no turn is running");
    // The daemon's requests come through as such; answering one names its ID.
    let Incoming::Request { id, method, params } = incoming.recv().await.unwrap() else { panic!() };
    assert_eq!(
        (method.as_str(), params["command"].as_str()),
        ("item/commandExecution/requestApproval", Some("rm -rf build"))
    );
    client.respond(&id, json!({"decision": "accept"})).unwrap();
    // Skip the calls above, then the answer.
    let answer = loop {
        let v = seen.recv().await.unwrap();
        if v.get("result").is_some() {
            break v;
        }
    };
    assert_eq!((answer["id"].as_i64(), answer["result"]["decision"].as_str()), (Some(0), Some("accept")));
}

/// A daemon with a queue for thread `t`: `steer` and `start` say whether those calls succeed, and `taken` names an
/// item the daemon starts itself just before Fleetlayer's delete reaches it.
struct Queue {
    items: Vec<Value>,
    /// None: the connection closes on a steer, before any answer.
    steer: Option<bool>,
    start: bool,
    taken: Option<String>,
}

async fn queue_daemon(dir: &Path, q: Queue) -> (Follower, mpsc::UnboundedReceiver<Value>) {
    let path = dir.join("app-server-control.sock");
    let listener = tokio::net::UnixListener::bind(&path).unwrap();
    let (seen_tx, seen) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        let mut q = q;
        let (stream, _) = listener.accept().await.unwrap();
        let ws = tokio_tungstenite::accept_async(stream).await.unwrap();
        let (mut sink, mut source) = ws.split();
        let mut n = 0;
        while let Some(Ok(Message::Text(t))) = source.next().await {
            let v: Value = serde_json::from_str(&t).unwrap();
            let p = &v["params"];
            let method = v["method"].as_str().unwrap_or_default().to_string();
            if method != "initialized" {
                let _ = seen_tx.send(json!({"method": method, "params": p}));
            }
            let r: Result<Value, &str> = match method.as_str() {
                "initialize" => Ok(json!({})),
                "thread/queue/list" => Ok(json!({"data": q.items})),
                "thread/queue/delete" => {
                    let id = p["queuedSubmissionId"].as_str().unwrap();
                    let before = q.items.len();
                    q.items.retain(|i| i["id"] != id);
                    Ok(json!({"deleted": before != q.items.len() && q.taken.as_deref() != Some(id)}))
                }
                "turn/steer" if q.steer == Some(true) => Ok(json!({"turnId": p["expectedTurnId"]})),
                "turn/steer" if q.steer.is_none() => break,
                "turn/steer" => Err("no active turn to steer"),
                "turn/start" if q.start => Ok(json!({"turn": {"id": "u2"}})),
                "turn/start" => Err("thread already has an active or pending turn"),
                "thread/queue/add" => {
                    n += 1;
                    let item = json!({"id": format!("back-{n}"), "input": p["input"],
                        "clientUserMessageId": p["clientUserMessageId"]});
                    q.items.push(item.clone());
                    Ok(json!({"queuedSubmission": item}))
                }
                "thread/queue/reorder" => {
                    let ids = p["queuedSubmissionIds"].as_array().unwrap().clone();
                    let mut items = q.items.clone();
                    items.sort_by_key(|i| ids.iter().position(|x| *x == i["id"]));
                    q.items = items;
                    Ok(json!({}))
                }
                "thread/loaded/list" => Ok(json!({"data": ["t"]})),
                "thread/unsubscribe" => Ok(json!({"status": "unsubscribed"})),
                "thread/resume" => Ok(json!({"thread": {"id": "t", "updatedAt": jiff::Timestamp::now().as_second(),
                                                        "status": {"type": "idle"}}})),
                _ => continue,
            };
            let answer = match r {
                Ok(result) => json!({"id": v["id"], "result": result}),
                Err(m) => json!({"id": v["id"], "error": {"code": -32600, "message": m}}),
            };
            sink.send(Message::text(answer.to_string())).await.unwrap();
        }
    });
    let (client, _incoming) = Client::connect(&path, "0.0.0").await.unwrap();
    let f = Follower::default();
    *f.client.lock().unwrap() = Some(client);
    let t = Thread {
        cwd: None,
        name: None,
        path: None,
        model: None,
        tokens: None,
        status: Status::Working,
        turn_id: Some("u1".into()),
        waiting: None,
        asked: None,
        turn: None,
        queued: vec![],
        parent: None,
        last: std::time::Instant::now(),
        idle_since: None,
    };
    f.threads.lock().unwrap().insert("t".into(), t);
    (f, seen)
}

/// A thread left quiet past [`QUIET_FOR`] drops off the list, unless a running TUI shows it: a session messaged once
/// a day kept losing its channel 12 hours after each turn, and the next day's scheduled message failed (sc-13363).
#[test]
fn a_quiet_thread_a_tui_shows_stays_listed() {
    let f = Follower::default();
    let id = "019b0c2e-1111-7000-8000-000000000001";
    let quiet = std::time::Instant::now().checked_sub(QUIET_FOR + Duration::from_secs(60)).unwrap();
    let t = Thread {
        cwd: None,
        name: None,
        path: None,
        model: None,
        tokens: None,
        status: Status::Idle,
        turn_id: None,
        waiting: None,
        asked: None,
        turn: None,
        queued: vec![],
        parent: None,
        last: quiet,
        idle_since: None,
    };
    f.threads.lock().unwrap().insert(id.into(), t);
    assert!(f.listed().is_empty(), "quiet, and no TUI shows it");
    f.set_tuis(vec![format!("/opt/homebrew/bin/codex --remote unix:///x.sock resume {id}")]);
    assert_eq!(f.listed().len(), 1, "a TUI shows it: still listed");
    f.set_tuis(vec![format!("codex resume {id}-other"), "codex".into()]);
    assert!(f.listed().is_empty(), "only a TUI naming the whole ID counts");
}

/// A closed Codex session's thread is let go of: unsubscribed, no longer listed, and not followed again while the
/// daemon still has it loaded, until a resume through Fleetlayer follows it again (sc-12601).
#[tokio::test]
async fn a_closed_thread_is_let_go_of_until_it_is_resumed() {
    let d = tempfile::tempdir().unwrap();
    let q = Queue { items: vec![], steer: Some(false), start: false, taken: None };
    let (f, mut seen) = queue_daemon(d.path(), q).await;
    assert_eq!(f.listed().len(), 1);
    f.release("t").await.unwrap();
    assert!(f.listed().is_empty(), "no longer listed");
    assert!(!f.attach_new(&f.client().unwrap()).await, "still loaded, but not followed again");
    assert!(f.listed().is_empty());
    let c = calls(&mut seen);
    assert!(c.contains(&"thread/unsubscribe".to_string()) && !c.contains(&"thread/resume".to_string()), "{c:?}");
    // Resumed through Fleetlayer: followed again
    f.give_mcp("t", None, &[]).await.unwrap();
    assert_eq!(f.listed().len(), 1, "followed again");
}

fn item(id: &str, text: &str) -> Value {
    json!({"id": id, "input": [{"type": "text", "text": text, "text_elements": []}], "clientUserMessageId": format!("app-{id}")})
}

fn calls(seen: &mut mpsc::UnboundedReceiver<Value>) -> Vec<String> {
    let mut out = vec![];
    while let Ok(v) = seen.try_recv() {
        let p = &v["params"];
        let what = p["queuedSubmissionId"]
            .as_str()
            .map(str::to_string)
            .or_else(|| p["input"][0]["text"].as_str().map(str::to_string));
        out.push(format!("{} {}", v["method"].as_str().unwrap(), what.unwrap_or_default()).trim().to_string());
    }
    out
}

#[test]
fn a_queue_item_reads_as_its_words_at_the_time_its_id_tells() {
    let now = jiff::Timestamp::now();
    let q = Queued::from(&item("01a2304a-f225-7483-824f-61aece38e3e0", "hi"), now).unwrap();
    assert_eq!(q.at.as_millisecond(), 0x01a2304af225);
    let mut with_picture = item("x", "look");
    with_picture["input"].as_array_mut().unwrap().push(json!({"type": "localImage", "path": "/p.png"}));
    let q = Queued::from(&with_picture, now).unwrap();
    assert_eq!((q.at, q.message().text.as_str()), (now, "look\n[picture]"));
}

#[tokio::test]
async fn words_whose_steer_got_no_answer_arent_started_again_or_typed() {
    let d = tempfile::tempdir().unwrap();
    let q = Queue { items: vec![], steer: None, start: true, taken: None };
    let (f, mut seen) = queue_daemon(d.path(), q).await;
    calls(&mut seen); // the client's own initialize
    let e = f.say("t", "hello", &[], Some("d1")).await.unwrap_err();
    assert!(matches!(&e, SayError::Unsure(m) if m.starts_with(NO_ANSWER)), "{e:?}");
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(calls(&mut seen), ["turn/steer hello"], "no turn/start after it");
    // nothing attached now: the node may type it in
    assert!(matches!(f.say("t", "hello", &[], None).await, Err(SayError::NoChannel(_))));
}

#[tokio::test]
async fn a_message_for_a_thread_waiting_on_an_answer_waits_in_its_queue_never_typed_into_the_question() {
    let d = tempfile::tempdir().unwrap();
    let q = Queue { items: vec![], steer: Some(true), start: true, taken: None };
    let (f, mut seen) = queue_daemon(d.path(), q).await;
    calls(&mut seen); // the client's own initialize
    let asking = ask("item/permissions/requestApproval", json!({"threadId": "t", "reason": "network"}));
    f.threads.lock().unwrap().get_mut("t").unwrap().waiting = Some(asking);
    // the person is told to answer first
    assert!(matches!(f.say("t", "hello", &[], None).await, Err(SayError::Waiting(_))));
    assert!(calls(&mut seen).is_empty());
    // a message another session sent with --queue waits in Codex's own queue
    assert_eq!(f.deliver("t", "from ci", "d1").await.unwrap(), "queued");
    assert_eq!(calls(&mut seen), ["thread/queue/add from ci"]);
}

/// A question the agent asked without stopping, as Codex 0.178 sends it (the item from sc-13310's session, in the
/// app-server's shape).
fn async_question() -> Value {
    json!({"type": "agentMessage", "id": "call_29a8", "phase": "final_answer", "delivery": "async",
        "text": "Which motion do you mean for the charge itself?\n- Starts slowly\n- Grows faster at first",
        "questions": [{"title": "I'll keep the dot moving continuously. Which motion do you mean for the charge itself?",
            "options": ["Starts slowly, speeds up in the middle, then slows down but keeps growing until it bursts",
                "Grows faster at first, then keeps growing at a slower pace until it bursts",
                "The dot stays small and moves around while light gathers around it"]}]})
}

/// A question asked without stopping shows as the thread's prompt, with its options and room to type, until the
/// person answers or writes to the session; another session's message leaves it showing (sc-13310).
#[tokio::test]
async fn a_question_asked_without_stopping_shows_until_the_person_answers() {
    let d = tempfile::tempdir().unwrap();
    let q = Queue { items: vec![], steer: Some(true), start: true, taken: None };
    let (f, mut seen) = queue_daemon(d.path(), q).await;
    calls(&mut seen); // the client's own initialize
    let n = |method: &str, params: Value| Incoming::Notification { method: method.into(), params };
    let said = json!({"type": "agentMessage", "id": "m0", "text": "Working on it", "delivery": null});
    assert!(f.take(n("item/completed", json!({"threadId": "t", "item": said}))).is_empty(), "not a question");
    let asked = json!({"threadId": "t", "item": async_question()});
    assert_eq!(f.take(n("item/completed", asked.clone())), [Change::Prompt("t".into())]);
    let p = f.threads.lock().unwrap()["t"].prompt().unwrap();
    assert_eq!((p.id.as_str(), p.kind), ("codex-ask-call_29a8", PromptKind::Question));
    let q = &p.questions[0];
    assert!(q.question.starts_with("I'll keep the dot moving"));
    assert_eq!(q.options.iter().map(|o| o.n).collect::<Vec<_>>(), [1, 2, 3, 4]);
    assert_eq!((q.options[3].label.as_str(), q.other), ("Type something", Some(4)));
    // Messages still go in while it shows: it doesn't stop the agent.
    assert_eq!(f.say("t", "hello", &[], None).await.unwrap(), "steered");
    calls(&mut seen);
    let msg = |c: Value| n("item/started", json!({"threadId": "t", "item": {"type": "userMessage", "clientId": c}}));
    assert!(f.take(msg(json!("fleetlayer-d_ci/1"))).is_empty(), "another session's message");
    assert!(f.threads.lock().unwrap()["t"].asked.is_some());
    // Answered from the phone: the option picked goes in as the person's words, and the question goes.
    assert_eq!(f.answer("t", "codex-ask-other", &[]).await, Err(None), "not the question showing");
    let pick = ext::PromptAnswer { pick: Some(2), ..Default::default() };
    f.answer("t", "codex-ask-call_29a8", &[pick]).await.unwrap();
    assert_eq!(
        calls(&mut seen),
        ["turn/steer Grows faster at first, then keeps growing at a slower pace until it bursts"]
    );
    assert!(f.threads.lock().unwrap()["t"].prompt().is_none());
    assert_eq!(f.answer("t", "codex-ask-call_29a8", &[]).await, Err(None), "answered");
    // The person's own words in its place: typed in the TUI, or sent from their phone.
    f.take(n("item/completed", asked.clone()));
    assert_eq!(f.take(msg(Value::Null)), [Change::Prompt("t".into()), Change::Turn("t".into())]);
    f.take(n("item/completed", asked));
    assert_eq!(f.take(msg(json!("fleetlayer-p_nathan/9"))), [Change::Prompt("t".into())]);
    assert!(f.threads.lock().unwrap()["t"].asked.is_none());
}

/// Typed words answer it, and several questions answer each under its own (sc-13310).
#[test]
fn an_answer_to_a_question_asked_without_stopping_is_the_option_or_the_words() {
    let one = asked_of(&async_question()).unwrap();
    let typed = ext::PromptAnswer { pick: Some(4), text: Some(" Something else ".into()), ..Default::default() };
    assert_eq!(async_answer(&one, std::slice::from_ref(&typed)).unwrap(), "Something else");
    let none = ext::PromptAnswer { pick: Some(4), ..Default::default() };
    assert!(async_answer(&one, &[none]).is_err(), "Type something with nothing typed");
    assert!(async_answer(&one, &[]).is_err());
    let mut two = async_question();
    two["questions"].as_array_mut().unwrap().push(json!({"title": "Which colour?", "options": null}));
    let two = asked_of(&two).unwrap();
    assert_eq!(two.questions[1].options.len(), 1, "only room to type");
    let first = ext::PromptAnswer { pick: Some(1), ..Default::default() };
    let said = async_answer(&two, &[first, typed]).unwrap();
    assert!(said.ends_with("until it bursts\n\nWhich colour?\nSomething else"), "{said}");
}

#[tokio::test]
async fn send_now_steers_each_queued_item_into_the_turn_once_it_is_out_of_the_queue() {
    let d = tempfile::tempdir().unwrap();
    let q = Queue { items: vec![item("a", "one"), item("b", "two")], steer: Some(true), start: true, taken: None };
    let (f, mut seen) = queue_daemon(d.path(), q).await;
    seen.recv().await.unwrap();
    f.send_now("t").await.unwrap();
    assert_eq!(
        calls(&mut seen),
        [
            "thread/queue/list",
            "thread/queue/delete a",
            "turn/steer one",
            "thread/queue/delete b",
            "turn/steer two",
            "thread/queue/list"
        ]
    );
    assert!(f.threads.lock().unwrap()["t"].queued.is_empty());
}

/// The turn ends between the delete and the steer: the item starts the next turn with the same words, and what's
/// left stays queued behind it. Nothing is lost or sent twice.
#[tokio::test]
async fn send_now_racing_the_turns_end_starts_the_next_turn_with_the_same_words() {
    let d = tempfile::tempdir().unwrap();
    let q = Queue { items: vec![item("a", "one"), item("b", "two")], steer: Some(false), start: true, taken: None };
    let (f, mut seen) = queue_daemon(d.path(), q).await;
    seen.recv().await.unwrap();
    f.send_now("t").await.unwrap();
    assert_eq!(
        calls(&mut seen),
        ["thread/queue/list", "thread/queue/delete a", "turn/steer one", "turn/start one", "thread/queue/list"]
    );
    let left: Vec<String> = f.threads.lock().unwrap()["t"].queued.iter().map(|q| q.message().text).collect();
    assert_eq!(left, ["two"]);
}

/// The daemon started an item itself before the delete reached it: it isn't steered in a second time.
#[tokio::test]
async fn an_item_the_daemon_already_started_isnt_sent_again() {
    let d = tempfile::tempdir().unwrap();
    let q = Queue {
        items: vec![item("a", "one"), item("b", "two")],
        steer: Some(true),
        start: true,
        taken: Some("a".into()),
    };
    let (f, mut seen) = queue_daemon(d.path(), q).await;
    seen.recv().await.unwrap();
    f.send_now("t").await.unwrap();
    assert_eq!(
        calls(&mut seen),
        ["thread/queue/list", "thread/queue/delete a", "thread/queue/delete b", "turn/steer two", "thread/queue/list"]
    );
}

/// Neither a steer nor a new turn takes it: it goes back to the head of the queue, ahead of the rest.
#[tokio::test]
async fn an_item_nothing_takes_goes_back_to_the_head_of_the_queue() {
    let d = tempfile::tempdir().unwrap();
    let q = Queue { items: vec![item("a", "one"), item("b", "two")], steer: Some(false), start: false, taken: None };
    let (f, mut seen) = queue_daemon(d.path(), q).await;
    seen.recv().await.unwrap();
    assert!(f.send_now("t").await.unwrap_err().contains("put back"));
    f.queue_read(&f.client().unwrap(), "t").await;
    let left: Vec<String> = f.threads.lock().unwrap()["t"].queued.iter().map(|q| q.message().text).collect();
    assert_eq!(left, ["one", "two"]);
    let c = calls(&mut seen);
    assert!(
        c.contains(&"thread/queue/add one".to_string()) && c.contains(&"thread/queue/reorder".to_string()),
        "{c:?}"
    );
}

/// Lines as Codex 0.172 writes them (cut to the fields read), from a real run with a spawned agent.
const PARENT: &str = r#"{"timestamp":"2026-12-01T07:05:00.554Z","type":"session_meta","payload":{"session_id":"01a2306b-baa3-71e2-85f1-bcac9487df7f","id":"01a2306b-baa3-71e2-85f1-bcac9487df7f","cwd":"/w","source":"vscode","thread_source":"user"}}
{"timestamp":"2026-12-01T07:05:25.909Z","type":"response_item","payload":{"type":"function_call","name":"spawn_agent","namespace":"multi_agent_v1","arguments":"{\"message\": \"look around\"}","call_id":"call_1"}}
{"timestamp":"2026-12-01T07:05:26.181Z","type":"event_msg","payload":{"type":"item_completed","thread_id":"01a2306b-baa3-71e2-85f1-bcac9487df7f","item":{"type":"CollabAgentToolCall","id":"call_1","tool":"spawn_agent","status":"completed","sender_thread_id":"01a2306b-baa3-71e2-85f1-bcac9487df7f","receiver_thread_ids":["01a2306c-2e9f-7bf1-9261-6c23dd6f2ab7"],"receiver_agents":[{"thread_id":"01a2306c-2e9f-7bf1-9261-6c23dd6f2ab7","agent_nickname":"Sagan"}],"prompt":"look around","agents_states":{"01a2306c-2e9f-7bf1-9261-6c23dd6f2ab7":"pending_init"}}}}
{"timestamp":"2026-12-01T07:05:40.000Z","type":"event_msg","payload":{"type":"item_completed","thread_id":"01a2306b-baa3-71e2-85f1-bcac9487df7f","item":{"type":"CollabAgentToolCall","id":"call_2","tool":"wait_agent","status":"completed","sender_thread_id":"01a2306b-baa3-71e2-85f1-bcac9487df7f","receiver_thread_ids":["01a2306c-2e9f-7bf1-9261-6c23dd6f2ab7"],"prompt":null,"agents_states":{}}}}
"#;
const CHILD: &str = r#"{"timestamp":"2026-12-01T07:05:26.180Z","type":"session_meta","payload":{"session_id":"01a2306b-baa3-71e2-85f1-bcac9487df7f","id":"01a2306c-2e9f-7bf1-9261-6c23dd6f2ab7","parent_thread_id":"01a2306b-baa3-71e2-85f1-bcac9487df7f","source":{"subagent":{"thread_spawn":{"parent_thread_id":"01a2306b-baa3-71e2-85f1-bcac9487df7f","depth":1,"agent_nickname":"Sagan","agent_role":null}}},"thread_source":"subagent","agent_nickname":"Sagan"}}
{"timestamp":"2026-12-01T07:05:26.200Z","type":"event_msg","payload":{"type":"task_started","turn_id":"u1"}}
{"timestamp":"2026-12-01T07:05:46.300Z","type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"pong: look around"}]}}
"#;

#[test]
fn a_rollouts_spawns_name_each_child_once_with_its_task_and_nickname() {
    let d = tempfile::tempdir().unwrap();
    let (parent, child_file) = (d.path().join("p.jsonl"), d.path().join("c.jsonl"));
    std::fs::write(&parent, PARENT).unwrap();
    // A wait on the same child doesn't make a second one.
    assert_eq!(
        spawned(&parent),
        [Spawned {
            id: "01a2306c-2e9f-7bf1-9261-6c23dd6f2ab7".into(),
            nickname: Some("Sagan".into()),
            prompt: Some("look around".into()),
        }]
    );
    std::fs::write(&child_file, CHILD).unwrap();
    let c = child(&child_file).unwrap();
    assert_eq!((c.parent.as_deref(), c.role, c.finished), (Some("01a2306b-baa3-71e2-85f1-bcac9487df7f"), None, false));
    // Its turn ended: finished.
    let done = r#"{"timestamp":"2026-12-01T07:05:46.400Z","type":"event_msg","payload":{"type":"task_complete","turn_id":"u1"}}"#;
    std::fs::write(&child_file, format!("{CHILD}{done}\n")).unwrap();
    assert!(child(&child_file).unwrap().finished);
    // A thread of its own has no parent.
    assert_eq!(parent_of(&parent), None);
    assert_eq!(parent_of(&child_file).as_deref(), Some("01a2306b-baa3-71e2-85f1-bcac9487df7f"));
}

#[test]
fn a_subagents_thread_isnt_a_session_and_its_approval_shows_on_its_parent() {
    let f = Follower::default();
    let thread = |parent: Option<&str>| Thread {
        cwd: None,
        name: None,
        path: None,
        model: None,
        tokens: None,
        status: Status::Working,
        turn_id: None,
        waiting: None,
        asked: None,
        turn: None,
        queued: vec![],
        parent: parent.map(str::to_string),
        last: std::time::Instant::now(),
        idle_since: None,
    };
    f.threads.lock().unwrap().insert("p".into(), thread(None));
    f.threads.lock().unwrap().insert("c".into(), thread(Some("p")));
    assert_eq!(f.listed().iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(), ["p"]);
    let ask = Incoming::Request {
        id: json!(7),
        method: "item/commandExecution/requestApproval".into(),
        params: json!({"threadId": "c", "turnId": "u", "itemId": "i", "command": "touch x"}),
    };
    assert_eq!(f.take(ask), [Change::Prompt("p".into())]);
    assert!(f.threads.lock().unwrap()["p"].waiting.is_some());
    let resolved = Incoming::Notification {
        method: "serverRequest/resolved".into(),
        params: json!({"threadId": "c", "requestId": 7}),
    };
    assert_eq!(f.take(resolved), [Change::Prompt("p".into())]);
    assert!(f.threads.lock().unwrap()["p"].waiting.is_none());
}

/// The daemon going away is noticed at once, not on the next send, so the plugin starts or finds a new one
/// instead of waiting on a dead connection.
#[tokio::test]
async fn a_daemon_that_goes_away_is_noticed_without_sending() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("app-server-control.sock");
    let listener = tokio::net::UnixListener::bind(&path).unwrap();
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let ws = tokio_tungstenite::accept_async(stream).await.unwrap();
        let (mut sink, mut source) = ws.split();
        let Some(Ok(Message::Text(t))) = source.next().await else { return };
        let v: Value = serde_json::from_str(&t).unwrap();
        sink.send(Message::text(json!({"id": v["id"], "result": {}}).to_string())).await.unwrap();
        // Then it stops.
    });
    let (client, _incoming) = Client::connect(&path, "0.0.0").await.unwrap();
    let end = std::time::Instant::now() + Duration::from_secs(5);
    while !client.is_closed() && std::time::Instant::now() < end {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(client.is_closed());
    let started = std::time::Instant::now();
    assert!(client.call("thread/loaded/list", json!({})).await.is_err());
    assert!(started.elapsed() < Duration::from_secs(1), "refused at once, not after the 15-second wait");
}

#[test]
fn a_daemon_of_another_user_is_never_reached() {
    let d = tempfile::tempdir().unwrap();
    let mine = d.path().join("s");
    std::fs::write(&mine, "").unwrap();
    assert!(ours(&mine).is_ok());
    // /etc/passwd belongs to root, not to whoever runs the tests (unless that's root).
    if nix::unistd::Uid::current().is_root() {
        return;
    }
    let theirs = d.path().join("link");
    std::os::unix::fs::symlink("/etc/passwd", &theirs).unwrap();
    assert!(ours(&theirs).unwrap_err().contains("another user"));
}

#[test]
fn a_turns_input_is_the_words_then_each_picture() {
    let v = input("look", &["/inbox/a.png".into()]);
    assert_eq!(v[0], json!({"type": "text", "text": "look", "text_elements": []}));
    assert_eq!(v[1], json!({"type": "localImage", "path": "/inbox/a.png"}));
}

fn ask(method: &str, params: Value) -> Waiting {
    let id = json!(7);
    let prompt = prompt_of(&id, method, &params).unwrap();
    Waiting { request: id, method: method.into(), params, prompt }
}

fn pick(n: u32) -> ext::PromptAnswer {
    ext::PromptAnswer { pick: Some(n), picks: vec![], text: None }
}

#[test]
fn a_command_approval_shows_its_command_and_the_choices_the_tui_always_has() {
    let w = ask(
        "item/commandExecution/requestApproval",
        json!({"threadId": "t", "command": "rm -rf build", "reason": "clean"}),
    );
    assert_eq!((w.prompt.kind, w.prompt.id.as_str()), (PromptKind::Permission, "codex-7"));
    assert_eq!(w.prompt.tool.as_ref().unwrap().input["command"], "rm -rf build");
    assert_eq!(w.prompt.options.iter().map(|o| o.label.as_str()).collect::<Vec<_>>(), APPROVE);
    assert_eq!(decision(&w, &[pick(1)]).unwrap(), json!({"decision": "accept"}));
    assert_eq!(decision(&w, &[pick(2)]).unwrap(), json!({"decision": "decline"}));
    assert!(decision(&w, &[pick(3)]).is_err(), "never a wrong answer");
}

#[test]
fn a_question_takes_its_options_and_text_where_codex_offers_it() {
    let w = ask(
        "item/tool/requestUserInput",
        json!({"threadId": "t", "questions": [
        {"id": "colour", "header": "Colour", "question": "Which?", "options": [{"label": "Red", "description": ""}, {"label": "Blue", "description": "b"}]},
        {"id": "name", "header": "", "question": "Its name?", "isOther": true}]}),
    );
    let q = &w.prompt.questions;
    assert_eq!((q[0].options.len(), q[0].other, q[1].other), (2, None, Some(1)));
    let text = ext::PromptAnswer { pick: None, picks: vec![], text: Some("Rex".into()) };
    assert_eq!(
        decision(&w, &[pick(2), text.clone()]).unwrap(),
        json!({"answers": {"colour": {"answers": ["Blue"]}, "name": {"answers": ["Rex"]}}})
    );
    assert!(decision(&w, &[text.clone(), text]).is_err(), "no text where it isn't offered");
    assert!(decision(&w, &[pick(2)]).is_err(), "one answer per question");
}

#[test]
fn node_yamls_flags_set_the_threads_approvals_and_sandbox() {
    let modes_of = |args: &[&str]| {
        let mut p = json!({"cwd": "/w"});
        modes(&mut p, &args.iter().map(|a| a.to_string()).collect::<Vec<_>>());
        p
    };
    let bypass = modes_of(&["--dangerously-bypass-approvals-and-sandbox"]);
    assert_eq!((&bypass["approvalPolicy"], &bypass["sandbox"]), (&json!("never"), &json!("danger-full-access")));
    assert_eq!(modes_of(&["--yolo"])["approvalPolicy"], "never");
    let set = modes_of(&["-a", "on-request", "--sandbox=workspace-write", "--search"]);
    assert_eq!((&set["approvalPolicy"], &set["sandbox"]), (&json!("on-request"), &json!("workspace-write")));
    let none = modes_of(&["--search"]);
    assert!(none.get("approvalPolicy").is_none() && none.get("sandbox").is_none(), "Codex's config decides");
}

#[test]
fn requests_that_arent_for_the_person_are_never_shown() {
    assert!(prompt_of(&json!(1), "account/chatgptAuthTokens/refresh", &json!({})).is_none());
    assert!(prompt_of(&json!(1), "item/tool/call", &json!({})).is_none());
    let p = ask("item/permissions/requestApproval", json!({"threadId": "t", "reason": "network"}));
    assert!(p.prompt.options.is_empty() && decision(&p, &[pick(1)]).is_err(), "shown, answered in Codex");
}

#[test]
fn a_threads_status_turn_and_prompt_follow_the_daemon() {
    let f = Follower::default();
    let t = Thread {
        cwd: None,
        name: None,
        path: None,
        model: None,
        tokens: None,
        status: Status::Idle,
        turn_id: None,
        waiting: None,
        asked: None,
        turn: None,
        queued: vec![],
        parent: None,
        last: std::time::Instant::now(),
        idle_since: None,
    };
    f.threads.lock().unwrap().insert("t".into(), t);
    let n = |method: &str, params: Value| Incoming::Notification { method: method.into(), params };
    assert_eq!(
        f.take(n("thread/status/changed", json!({"threadId": "t", "status": {"type": "active", "activeFlags": []}}))),
        [Change::Sessions]
    );
    f.take(n("turn/started", json!({"threadId": "t", "turn": {"id": "u1"}})));
    assert_eq!(f.threads.lock().unwrap()["t"].turn_id.as_deref(), Some("u1"));
    // The person typed in the TUI: their turn. One of ours: not.
    assert_eq!(
        f.take(n("item/started", json!({"threadId": "t", "item": {"type": "userMessage", "clientId": null}}))),
        [Change::Turn("t".into())]
    );
    assert!(
        f.take(n(
            "item/started",
            json!({"threadId": "t", "item": {"type": "userMessage", "clientId": "fleetlayer-m1"}})
        ))
        .is_empty()
    );
    let req = Incoming::Request {
        id: json!(3),
        method: "item/commandExecution/requestApproval".into(),
        params: json!({"threadId": "t", "command": "ls"}),
    };
    assert_eq!(f.take(req), [Change::Prompt("t".into())]);
    // Answered elsewhere first (the TUI): the prompt goes.
    assert!(
        f.take(n("serverRequest/resolved", json!({"threadId": "t", "requestId": 4}))).is_empty(),
        "another request"
    );
    assert_eq!(
        f.take(n("serverRequest/resolved", json!({"threadId": "t", "requestId": 3}))),
        [Change::Prompt("t".into())]
    );
    assert!(f.threads.lock().unwrap()["t"].waiting.is_none());
    f.take(n("turn/completed", json!({"threadId": "t", "turn": {"id": "u1"}})));
    assert!(f.threads.lock().unwrap()["t"].turn_id.is_none());
}

/// A thread idle for a moment between two turns of one chain of work still reads as working; one that stays idle
/// reads idle once it has settled (sc-13257: its parent was told it was done after its first line).
#[test]
fn a_thread_is_idle_only_once_it_stays_idle() {
    let f = Follower::default();
    let t = Thread {
        cwd: None,
        name: None,
        path: None,
        model: None,
        tokens: None,
        status: Status::Working,
        turn_id: None,
        waiting: None,
        asked: None,
        turn: None,
        queued: vec![],
        parent: None,
        last: std::time::Instant::now(),
        idle_since: None,
    };
    f.threads.lock().unwrap().insert("t".into(), t);
    let status = |kind: &str| Incoming::Notification {
        method: "thread/status/changed".into(),
        params: json!({"threadId": "t", "status": {"type": kind, "activeFlags": []}}),
    };
    let shown = || f.listed()[0].1.status;
    assert!(f.take(status("idle")).is_empty(), "not reported yet");
    assert_eq!(shown(), Status::Working);
    assert!(f.take(status("active")).is_empty(), "the next turn of the chain: nothing changed for anyone");
    assert_eq!(shown(), Status::Working);
    assert!(!f.settled());
    f.take(status("idle"));
    assert!(!f.settled(), "not settled yet");
    f.threads.lock().unwrap().get_mut("t").unwrap().idle_since =
        std::time::Instant::now().checked_sub(SETTLE + Duration::from_millis(1));
    assert!(f.settled(), "stayed idle: reported");
    assert_eq!(shown(), Status::Idle);
    assert!(!f.settled(), "once");
    assert_eq!(f.take(status("active")), [Change::Sessions], "working again after a real idle");
}
