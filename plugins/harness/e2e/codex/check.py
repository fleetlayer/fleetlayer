"""End-to-end check of `fleetlayer-harness codex` against a real Codex (0.172) TUI and its app-server daemon.
Part of Fleetlayer (Apache-2.0). Run by ./run, which starts the TUI and the fake model first.

It talks to the plugin as a node would (JSON-RPC lines on stdio) and drives the TUI through tmux: the thread is
listed, a person's words with a picture go in, a say while Codex works is steered, what another client queues in the daemon shows and is sent now, a command approval shows with
its choices and is answered from here, one the terminal answers first is gone, a prompt typed in the TUI is the
person's turn, a spawned agent is listed under its session with its own transcript, and the transcript is the
rollout.
"""
import json, os, subprocess, sys, threading, time
from daemon import Daemon

plugin_bin, tmux, work, png = sys.argv[1:5]
T = [tmux, "-L", "fl-e2e-codex"]
fails = 0
def check(what, ok, got=""):
    global fails
    print(("ok   " if ok else "FAIL ") + what + ("" if ok else ": " + str(got)[:400]))
    fails += 0 if ok else 1

p = subprocess.Popen([plugin_bin, "codex"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, bufsize=1,
                     env=dict(os.environ, FLEETLAYER_LOG="info"))
answers, notes, lock, nid = {}, [], threading.Lock(), [0]
def reader():
    for line in p.stdout:
        try: m = json.loads(line)
        except Exception: continue
        if "id" in m and ("result" in m or "error" in m):
            answers[m["id"]] = m
        elif m.get("method"):
            if "id" in m:  # a request from the plugin to the node: answer it empty
                p.stdin.write(json.dumps({"jsonrpc": "2.0", "id": m["id"], "result": {}}) + "\n"); p.stdin.flush()
            with lock: notes.append(m)
threading.Thread(target=reader, daemon=True).start()
def call(method, params, wait=20):
    nid[0] += 1; i = nid[0]
    p.stdin.write(json.dumps({"jsonrpc": "2.0", "id": i, "method": method, "params": params}) + "\n"); p.stdin.flush()
    end = time.time() + wait
    while time.time() < end and i not in answers: time.sleep(0.05)
    return answers.get(i, {"error": {"message": "no answer"}})
def keys(text=None, *rest):
    if text: subprocess.run(T + ["send-keys", "-t", "c", "-l", text]); time.sleep(0.5)
    for k in rest: subprocess.run(T + ["send-keys", "-t", "c", k]); time.sleep(0.3)
def screen():
    return "\n".join(l for l in subprocess.run(T + ["capture-pane", "-p", "-t", "c"], capture_output=True, text=True).stdout.splitlines() if l.strip())
def meta_updates(since):
    with lock: ns = notes[since:]
    out = []
    for n in ns:
        if n["method"] == "session/update":
            m = n["params"]["update"].get("_meta", {}).get("fleetlayer.dev/session", {})
            out.append((n["params"]["sessionId"], m))
    return out
def wait_for(pred, secs=15):
    end = time.time() + secs
    while time.time() < end:
        r = pred()
        if r: return r
        time.sleep(0.3)
    return None

node = {"protocol": 1, "node": "e2e", "machine": "m", "user": os.environ.get("USER", "u"), "home": os.environ["HOME"], "config": {}}
init = call("initialize", {"protocolVersion": 1, "clientInfo": {"name": "e2e", "version": "0"},
                           "clientCapabilities": {"_meta": {"fleetlayer.dev/node": node}}})
role = init.get("result", {}).get("agentCapabilities", {}).get("_meta", {}).get("fleetlayer.dev/plugin", {}).get("roles", {}).get("harness", {})
check("the plugin speaks for codex, taking says and answers", role.get("harnesses") == ["codex"] and role.get("say") and role.get("answer"), role)

def listed():
    r = call("session/list", {})
    ss = [s for s in r.get("result", {}).get("sessions", []) if s.get("cwd", "").rstrip("/") == work]
    return ss[0] if ss else None
s = wait_for(listed, 30)
check("the person's thread is listed, in its folder", bool(s), call("session/list", {}))
if not s: sys.exit(1)
sid = s["sessionId"]
check("with its status", s["_meta"]["fleetlayer.dev/session"].get("status") == "idle", s)

r = call("_fleetlayer.dev/harness/say", {"sessionId": sid, "text": "from the phone", "images": [{"path": png, "mediaType": "image/png"}], "messageId": "m1"})
check("a say while it's idle", r.get("result", {}).get("done") == "said", r)
check("shows in the person's TUI", wait_for(lambda: "from the phone" in screen() and "pong: from the phone" in screen()), screen()[-500:])

call("_fleetlayer.dev/harness/say", {"sessionId": sid, "text": "SLOW please", "messageId": "m2"})
time.sleep(2)
r = call("_fleetlayer.dev/harness/say", {"sessionId": sid, "text": "steered from the phone", "messageId": "m3"})
check("a say while it works is steered", r.get("result", {}).get("done") == "steered", r)

# The daemon's queue: what another client (the Codex app) queues while it works shows in meta.queued, and send now
# steers it into the running turn.
d = Daemon(os.path.join(os.environ.get("CODEX_HOME", os.path.expanduser("~/.codex")), "app-server-control", "app-server-control.sock"))
mark = len(notes)
for i, t in enumerate(["queued by the app", "queued again"]):
    d.call("thread/queue/add", {"threadId": sid, "clientUserMessageId": "app-%d" % i,
                                "input": [{"type": "text", "text": t, "text_elements": []}]})
def queued_now(since):
    q = [m["queued"] for i, m in meta_updates(since) if i == sid and "queued" in m]
    return q[-1] if q else None
q = wait_for(lambda: (lambda x: x if x and len(x) == 2 else None)(queued_now(mark)), 10)
check("what another client queues shows in meta.queued, oldest first", bool(q) and [m["text"] for m in q] == ["queued by the app", "queued again"], q)
listed_q = [x for x in call("session/list", {}).get("result", {}).get("sessions", []) if x["sessionId"] == sid]
check("and in the listing", bool(listed_q) and len(listed_q[0]["_meta"]["fleetlayer.dev/session"].get("queued") or []) == 2, listed_q)
mark = len(notes)
r = call("_fleetlayer.dev/harness/send_now", {"sessionId": sid})
check("send now goes through Codex's API", "result" in r, r)
check("and the queue empties while the turn still runs", wait_for(lambda: queued_now(mark) == [], 5) is not None and d.call("thread/queue/list", {"threadId": sid}).get("result", {}).get("data") == [], queued_now(mark))
time.sleep(21)
shown = screen()
said = [l.strip() for l in shown.splitlines() if l.strip().startswith("›")]
check("the turn read both, once each, in the running turn", said.count("› queued by the app") == 1 and said.count("› queued again") == 1 and said.index("› queued by the app") == said.index("› SLOW please") + 2, said)

mark = len(notes)
keys("typed in the terminal", "Enter")
turn = wait_for(lambda: [m for i, m in meta_updates(mark) if i == sid and m.get("turn")])
check("a prompt typed in the TUI is the person's turn", bool(turn) and turn[0]["turn"]["cause"] == "person", turn)
time.sleep(3)

mark = len(notes)
keys("RUN: touch approved-from-the-phone", "Enter")
prompt = wait_for(lambda: [m["prompt"] for i, m in meta_updates(mark) if i == sid and m.get("prompt")])
check("a command approval shows, with the command and its choices", bool(prompt) and prompt[0]["tool"]["input"]["command"] and [o["label"] for o in prompt[0].get("options", [])] == ["Yes", "No"], prompt)
if prompt:
    pid = prompt[0]["id"]
    bad = call("_fleetlayer.dev/harness/answer", {"sessionId": sid, "prompt": "codex-old", "answers": [{"pick": 1}]})
    check("an old prompt isn't answered", bad.get("error", {}).get("code") == -32015, bad)
    r = call("_fleetlayer.dev/harness/answer", {"sessionId": sid, "prompt": pid, "answers": [{"pick": 1}]})
    check("answered from here", "result" in r, r)
    check("and the command ran", wait_for(lambda: os.path.exists(os.path.join(work, "approved-from-the-phone")), 15), screen()[-600:])
time.sleep(3)

mark = len(notes)
keys("RUN: touch answered-in-the-terminal", "Enter")
prompt = wait_for(lambda: [m["prompt"] for i, m in meta_updates(mark) if i == sid and m.get("prompt")])
if prompt:
    wait_for(lambda: "Press enter to confirm" in screen(), 10)  # the TUI draws its dialog a moment after the request
    keys(None, "Enter")  # the TUI's first choice, Yes
    gone = wait_for(lambda: [1 for i, m in meta_updates(mark) if i == sid and "prompt" in m and m["prompt"] is None])
    check("answered in the terminal first: the prompt goes", bool(gone))
    r = call("_fleetlayer.dev/harness/answer", {"sessionId": sid, "prompt": prompt[0]["id"], "answers": [{"pick": 2}]})
    check("and isn't answered again", r.get("error", {}).get("code") == -32015, r)
else:
    check("a second approval showed", False, screen()[-600:])

# Stop: a slow turn stopped through the daemon (turn/interrupt), then nothing left to stop.
call("_fleetlayer.dev/harness/say", {"sessionId": sid, "text": "SLOW stop me", "messageId": "m9"})
time.sleep(3)
r = call("_fleetlayer.dev/harness/interrupt", {"sessionId": sid})
check("a running turn stops through Codex's API", "result" in r, r)
idle = wait_for(lambda: [x for x in call("session/list", {}).get("result", {}).get("sessions", [])
                         if x["sessionId"] == sid and x["_meta"]["fleetlayer.dev/session"].get("status") == "idle"], 10)
check("and the thread is idle again, well before the slow reply", bool(idle), screen()[-400:])
r = call("_fleetlayer.dev/harness/interrupt", {"sessionId": sid})
check("an idle thread has nothing to stop", r.get("error", {}).get("code") == -32012, r)

# Subagents: one spawned through Codex's multi-agent tools is listed under its parent, never as a session of its own,
# with its task and its own rollout, and finished once its turn ends.
call("_fleetlayer.dev/harness/say", {"sessionId": sid, "text": "SPAWN: SLOW look around", "messageId": "m10"})
subs = wait_for(lambda: call("_fleetlayer.dev/harness/subagents", {"sessionId": sid}).get("result", {}).get("subagents"), 15)
check("a spawned agent is listed under its parent, with its task, while it works",
      bool(subs) and len(subs) == 1 and subs[0].get("description") == "SLOW look around" and not subs[0].get("finished")
      and subs[0].get("kind") and subs[0].get("startedAt"), subs)
agent = subs[0]["agentId"] if subs else "none"
ids = [x["sessionId"] for x in call("session/list", {}).get("result", {}).get("sessions", [])]
check("and isn't a session of its own", agent not in ids and sid in ids, ids)
r = call("_fleetlayer.dev/harness/transcript", {"sessionId": sid, "agentId": agent})
check("its transcript is its own rollout", r.get("result", {}).get("path", "").endswith("-%s.jsonl" % agent), r)
r = call("_fleetlayer.dev/harness/transcript", {"sessionId": agent, "agentId": agent})
check("and isn't given as another session's subagent", "error" in r, r)
listed_t = [t for t in call("_fleetlayer.dev/harness/transcripts", {}).get("result", {}).get("transcripts", []) if t.get("agentId") == agent]
check("the transcripts list it under its parent", bool(listed_t) and listed_t[0]["sessionId"] == sid, listed_t)
done = wait_for(lambda: [a for a in call("_fleetlayer.dev/harness/subagents", {"sessionId": sid}).get("result", {}).get("subagents", []) if a.get("finished")], 35)
check("and it's finished once its turn ends", bool(done), call("_fleetlayer.dev/harness/subagents", {"sessionId": sid}))

r = call("_fleetlayer.dev/harness/transcript", {"sessionId": sid})
res = r.get("result", {})
check("the transcript is the rollout, as codex-jsonl", res.get("format") == "codex-jsonl" and os.path.isfile(res.get("path", "")), r)
if res.get("path"):
    text = open(res["path"]).read()
    check("which has the person's words", "from the phone" in text and "typed in the terminal" in text)
# A new sign-in: claude-auth-manager signs Codex in and touches the signal file; the daemon reads a sign-in only when it
# starts, so the plugin restarts it once no thread is working (the status says so meanwhile), and the TUI reconnects.
home = os.environ["HOME"]
signal = os.path.join(home, ".local/state/fleetlayer/codex-signin-changed")
seen = os.path.join(home, ".local/state/fleetlayer/harness/codex/codex-signin-seen")
os.makedirs(os.path.dirname(signal), exist_ok=True)
stamp = "e2e-%d" % time.time()
call("_fleetlayer.dev/harness/say", {"sessionId": sid, "text": "SLOW while the sign-in changes", "messageId": "m11"})
time.sleep(3)
mark = len(notes)
open(signal, "w").write(stamp)
def status_says(since):
    with lock: ns = notes[since:]
    return [n for n in ns if n["method"] == "_fleetlayer.dev/plugin/status" and "codexSignin" in n["params"].get("detail", {})]
check("a new sign-in while a thread works waits, and the status says so", bool(wait_for(lambda: status_says(mark), 12)), [n["method"] for n in notes[mark:]])
check("and the daemon isn't restarted yet", not os.path.exists(seen) or open(seen).read() != stamp)
restarted = wait_for(lambda: os.path.exists(seen) and open(seen).read() == stamp, 40)
check("once the turn ends, the daemon restarts for the new sign-in", bool(restarted))
time.sleep(6)
r = call("_fleetlayer.dev/harness/say", {"sessionId": sid, "text": "after the restart", "messageId": "m12"}, wait=30)
check("and the session carries on: the TUI reconnected and a say goes in", "result" in r and wait_for(lambda: "pong: after the restart" in screen(), 20), (r, screen()[-400:]))

MCP_STUB = r"""
import json, sys
for line in sys.stdin:
    m = json.loads(line)
    if "id" not in m: continue
    r = {"protocolVersion": m["params"].get("protocolVersion", "2025-06-18"), "capabilities": {"tools": {}},
         "serverInfo": {"name": "fake", "version": "0"}} if m.get("method") == "initialize" else {"tools": []} if m.get("method") == "tools/list" else {}
    sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": m["id"], "result": r}) + "\n"); sys.stdout.flush()
"""
# A start: the thread is created through the daemon, with Fleetlayer's MCP server, then opened by its ID.
fake = os.path.join(work, "fake-fleetlayer")
with open(fake, "w") as f:
    # It records how it was started, then answers MCP's handshake with no tools (a resume waits for its servers).
    f.write("#!/bin/sh\n{ echo \"args: $*\"; env | grep -E '^FLEETLAYER_' | sort; } >> " + os.path.join(work, "mcp.log") + "\n"
            "exec python3 -c '" + MCP_STUB + "'\n")
os.chmod(fake, 0o755)
os.makedirs(os.path.join(work, "started"), exist_ok=True)
req = {"harness": "codex", "cwd": os.path.join(work, "started"), "name": "e2e-start",
       "mcp": {"command": fake, "args": ["mcp", "serve"], "env": {"FLEETLAYER_SESSION_ID": "@start-e2e", "FLEETLAYER_SOCKET": "/run/node.sock"}}}
r = call("_fleetlayer.dev/harness/create", req, wait=40)
tid = r.get("result", {}).get("sessionId")
check("a start's thread is created through the daemon", bool(tid), r)
if tid:
    mcp = wait_for(lambda: os.path.exists(os.path.join(work, "mcp.log")) and open(os.path.join(work, "mcp.log")).read(), 15) or ""
    check("with Fleetlayer's MCP server, which names the session and the node's socket",
          "args: mcp serve" in mcp and "FLEETLAYER_SESSION_ID=@start-e2e" in mcp and "FLEETLAYER_SOCKET=/run/node.sock" in mcp, mcp)
    subprocess.run(T + ["new-window", "-t", "c:", "-n", "started", f"cd {work}/started && codex resume {tid}"])
    time.sleep(8)
    shown = subprocess.run(T + ["capture-pane", "-p", "-t", "c:started"], capture_output=True, text=True).stdout
    check("and `codex resume <id>` opens it in the TUI, through the daemon", "e2e-start" in shown and "Running without the shared background server" not in shown, shown[-500:])
    listed2 = call("session/list", {}).get("result", {}).get("sessions", [])
    check("listed under its ID, named after the tab", any(x["sessionId"] == tid and x.get("title") == "e2e-start" for x in listed2), listed2)

# A resume: Codex keeps a thread's config only while its daemon runs, so after a restart the started thread has lost
# Fleetlayer's MCP server; the plugin gives it again (thread/resume with the server) before `codex resume <id>`.
if tid:
    subprocess.run(T + ["kill-server"])
    subprocess.run(["codex", "app-server", "daemon", "stop"], capture_output=True)
    time.sleep(2)
    req = dict(req, mcp=dict(req["mcp"], env={"FLEETLAYER_SESSION_ID": "@start-resumed", "FLEETLAYER_SOCKET": "/run/node.sock"}), resume=tid)
    r = call("_fleetlayer.dev/harness/create", req, wait=40)
    check("a resume gives the same thread, through a daemon started for it", r.get("result", {}).get("sessionId") == tid, r)
    subprocess.run(T + ["new-session", "-d", "-s", "c", "-x", "120", "-y", "40", f"cd {work}/started && codex resume {tid}"])
    mcp = wait_for(lambda: "@start-resumed" in open(os.path.join(work, "mcp.log")).read() and open(os.path.join(work, "mcp.log")).read(), 20) or ""
    check("and the resumed thread has Fleetlayer's MCP server again, under the resume's name", "FLEETLAYER_SESSION_ID=@start-resumed" in mcp, mcp[-400:])
    # A resume's first prompt goes in through the daemon (the node hands it to the plugin as a delivery once the
    # session is listed): typed into the pane, it could land in a screen Codex shows first and be lost (sc-8652).
    r = call("_fleetlayer.dev/session/deliver", {"sessionId": tid, "address": "", "deliveryId": "start-1", "kind": "wake",
                                               "subkind": "start", "untrusted": False, "from": {"label": "start"},
                                               "text": "resume prompt"}, wait=30)
    check("a resumed thread takes its first prompt through the daemon", r.get("result", {}).get("via") == "harness_channel", r)
    check("and it reaches the thread", wait_for(lambda: "pong: resume prompt" in screen(), 30), screen()[-500:])
    r = call("_fleetlayer.dev/harness/create", dict(req, resume="../etc"), wait=10)
    check("a resume names a thread ID, nothing else", "error" in r, r)

p.terminate()
print("all passed" if not fails else f"{fails} failed")
sys.exit(1 if fails else 0)
