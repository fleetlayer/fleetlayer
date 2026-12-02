#!/usr/bin/env python3
"""A made-up ACP agent for fleetlayer-acp's tests: it speaks ACP v1 over stdio with no model behind it.

- A prompt is answered "pong: <text>", streamed in two chunks, after a tool call that completes.
- "ASK" in a prompt asks permission first (session/request_permission) and says which option was picked.
- "SLOW" in a prompt keeps the turn running until session/cancel (then stopReason "cancelled").
- session/load replays a line of history, as real agents do.
- FAKE_ACP_VERSION sets the protocol version it answers with (to test a refused version).
"""
import json
import os
import sys
import threading

lock = threading.Lock()
next_id = [1000]
waiting = {}  # request id -> (event, [answer])
cancelled = set()


def send(msg):
    with lock:
        sys.stdout.write(json.dumps(msg) + "\n")
        sys.stdout.flush()


def update(session, u):
    send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session, "update": u}})


def chunk(session, text):
    update(session, {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}})


def ask(session):
    with lock:
        next_id[0] += 1
        rid = next_id[0]
    ev = threading.Event()
    box = []
    waiting[rid] = (ev, box)
    send({"jsonrpc": "2.0", "id": rid, "method": "session/request_permission", "params": {
        "sessionId": session,
        "toolCall": {"toolCallId": "t-ask", "title": "touch /tmp/x", "kind": "execute",
                     "rawInput": {"command": "touch /tmp/x"}},
        "options": [{"optionId": "yes", "name": "Allow", "kind": "allow_once"},
                    {"optionId": "no", "name": "Reject", "kind": "reject_once"}]}})
    ev.wait()
    return box[0]


def prompt(rid, p):
    session = p["sessionId"]
    text = " ".join(b.get("text", "") for b in p["prompt"])
    if "ASK" in text:
        outcome = ask(session)["outcome"]
        chunk(session, "picked " + (outcome.get("optionId") or outcome["outcome"]) + ". ")
    if "SLOW" in text:
        while session not in cancelled:
            threading.Event().wait(0.05)
        cancelled.discard(session)
        send({"jsonrpc": "2.0", "id": rid, "result": {"stopReason": "cancelled"}})
        return
    update(session, {"sessionUpdate": "tool_call", "toolCallId": "t1", "title": "echo", "kind": "execute",
                     "status": "in_progress", "rawInput": {"command": "echo"}})
    update(session, {"sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "completed",
                     "content": [{"type": "content", "content": {"type": "text", "text": "ok"}}]})
    chunk(session, "pong: ")
    chunk(session, text)
    send({"jsonrpc": "2.0", "id": rid, "result": {"stopReason": "end_turn"}})


def main():
    for line in sys.stdin:
        msg = json.loads(line)
        method, rid, p = msg.get("method"), msg.get("id"), msg.get("params") or {}
        if method is None:
            if rid in waiting:
                ev, box = waiting.pop(rid)
                box.append(msg.get("result") or {})
                ev.set()
            continue
        if method == "initialize":
            v = int(os.environ.get("FAKE_ACP_VERSION", "1"))
            send({"jsonrpc": "2.0", "id": rid, "result": {"protocolVersion": v,
                  "agentCapabilities": {"loadSession": True}, "authMethods": []}})
        elif method == "session/new":
            sid = "fake-" + str(os.getpid())
            send({"jsonrpc": "2.0", "id": rid, "result": {"sessionId": sid, "modes": {
                "currentModeId": "default", "availableModes": [{"id": "default", "name": "Default"},
                                                               {"id": "plan", "name": "Plan"}]}}})
        elif method == "session/load":
            chunk(p["sessionId"], "history replayed")
            send({"jsonrpc": "2.0", "id": rid, "result": {}})
        elif method == "session/set_mode":
            send({"jsonrpc": "2.0", "id": rid, "result": {}})
        elif method == "session/prompt":
            threading.Thread(target=prompt, args=(rid, p), daemon=True).start()
        elif method == "session/cancel":
            cancelled.add(p["sessionId"])
            for r, (ev, box) in list(waiting.items()):
                pass
        elif rid is not None:
            send({"jsonrpc": "2.0", "id": rid, "error": {"code": -32601, "message": "unknown " + method}})


main()
