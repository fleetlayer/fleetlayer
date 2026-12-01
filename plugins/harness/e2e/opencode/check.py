"""End-to-end check of `fleetlayer-harness opencode` against a real OpenCode (1.19). Part of Fleetlayer (Apache-2.0).
Run by ./run.

It talks to the plugin as a node would (JSON-RPC lines on stdio), lets it install its shim, starts OpenCode in tmux and
types into it: messages typed while a turn works show as the session's queue, oldest first, and leave it once the next
answer takes them in.
"""
import json, os, subprocess, sys, threading, time

plugin_bin, tmux, work = sys.argv[1:4]
T = [tmux, "-L", "fl-e2e-opencode"]
fails = 0
def check(what, ok, got=""):
    global fails
    print(("ok   " if ok else "FAIL ") + what + ("" if ok else ": " + str(got)[:500]))
    fails += 0 if ok else 1

p = subprocess.Popen([plugin_bin, "opencode"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, bufsize=1,
                     env=dict(os.environ, FLEETLAYER_LOG="info"))
answers, notes, lock, nid = {}, [], threading.Lock(), [0]
def reader():
    for line in p.stdout:
        try: m = json.loads(line)
        except Exception: continue
        if "id" in m and ("result" in m or "error" in m):
            answers[m["id"]] = m
        elif m.get("method"):
            if "id" in m:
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
def wait_for(pred, secs=15):
    end = time.time() + secs
    while time.time() < end:
        r = pred()
        if r: return r
        time.sleep(0.3)
    return None
def queued_now(since=0):
    with lock: ns = notes[since:]
    q = [n["params"]["update"]["_meta"]["fleetlayer.dev/session"]["queued"] for n in ns
         if n["method"] == "session/update" and "queued" in n["params"]["update"].get("_meta", {}).get("fleetlayer.dev/session", {})]
    return q[-1] if q else None

node = {"protocol": 1, "node": "e2e", "machine": "m", "user": os.environ.get("USER", "u"), "home": os.environ["HOME"], "config": {}}
init = call("initialize", {"protocolVersion": 1, "clientInfo": {"name": "e2e", "version": "0"},
                           "clientCapabilities": {"_meta": {"fleetlayer.dev/node": node}}})
role = init.get("result", {}).get("agentCapabilities", {}).get("_meta", {}).get("fleetlayer.dev/plugin", {}).get("roles", {}).get("harness", {})
check("the plugin speaks for opencode and says it reports a queue",
      role.get("harnesses") == ["opencode"] and "queue" in (role.get("capabilities") or {}), role)
shim = os.path.join(os.environ["HOME"], ".config/opencode/plugins/fleetlayer.js")
check("and installs its shim", bool(wait_for(lambda: os.path.exists(shim) and "queued" in open(shim).read(), 15)))

subprocess.run(T + ["new-session", "-d", "-s", "c", "-x", "140", "-y", "40", f"cd {work} && opencode"])
time.sleep(10)
keys("SLOW one", "Enter")
sid = wait_for(lambda: [x["sessionId"] for x in call("session/list", {}).get("result", {}).get("sessions", [])], 15)
check("the session is listed", bool(sid))
time.sleep(3)
mark = len(notes)
keys("queued two", "Enter")
time.sleep(2)
keys("queued three", "Enter")
q = wait_for(lambda: (lambda x: x if x and len(x) == 2 else None)(queued_now(mark)), 10)
check("what's typed while it works is its queue, oldest first", bool(q) and [m["text"] for m in q] == ["queued two", "queued three"], queued_now(mark))
check("each with when it was typed", bool(q) and all(m.get("at") for m in q), q)
listed = [x for x in call("session/list", {}).get("result", {}).get("sessions", []) if x["sessionId"] == sid[0]] if sid else []
check("and the listing has it too", bool(listed) and len(listed[0]["_meta"]["fleetlayer.dev/session"].get("queued") or []) == 2, listed)
check("the turn that started first isn't queued", bool(q) and all(m["text"] != "SLOW one" for m in q))
gone = wait_for(lambda: queued_now(mark) == [], 40)
check("once the answer takes them in, the queue is empty", gone is not None, (queued_now(mark), screen()[-500:]))

# A permission prompt answered from elsewhere, through OpenCode's own API: the command runs.
caps = role.get("capabilities", {}).get("prompts", {}).get("answer", {})
check("its permission prompts can be answered from elsewhere, and only those", caps.get("only") == ["permission"], caps)
mark = len(notes)
keys("RUN: touch answered-from-elsewhere", "Enter")
def prompt_now(since):
    with lock: ns = notes[since:]
    ps = [n["params"]["update"]["_meta"]["fleetlayer.dev/session"]["prompt"] for n in ns
          if n["method"] == "session/update" and "prompt" in n["params"]["update"].get("_meta", {}).get("fleetlayer.dev/session", {})]
    return ps[-1] if ps else None
asked = wait_for(lambda: (lambda x: x if x and x.get("kind") == "permission" else None)(prompt_now(mark)), 20)
check("a permission prompt shows, with OpenCode's three choices", bool(asked) and [o["label"] for o in asked.get("options", [])] == ["Allow once", "Always allow", "Reject"], asked)
if asked and sid:
    r = call("_fleetlayer.dev/harness/answer", {"sessionId": sid[0], "prompt": asked["id"], "answers": [{"pick": 1}]})
    check("answered from here", "result" in r, r)
    done = wait_for(lambda: os.path.exists(os.path.join(work, "answered-from-elsewhere")), 20)
    check("and the command ran", bool(done), screen()[-500:])
    check("the prompt goes once answered", wait_for(lambda: prompt_now(mark) is None, 10) is not None or prompt_now(mark) is None, prompt_now(mark))
    r = call("_fleetlayer.dev/harness/answer", {"sessionId": sid[0], "prompt": asked["id"], "answers": [{"pick": 1}]})
    check("and isn't answered again", r.get("error", {}).get("code") == -32015, r)

p.terminate()
print("all passed" if not fails else f"{fails} failed")
sys.exit(1 if fails else 0)
