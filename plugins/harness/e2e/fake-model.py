#!/usr/bin/env python3
"""A fake model for end-to-end tests of agent harnesses (no account, no tokens): OpenAI-compatible chat completions
for pi and OpenCode, OpenAI's Responses API for Codex, and Gemini's generateContent for Gemini CLI
(GOOGLE_GEMINI_BASE_URL). Part of Fleetlayer (Apache-2.0).

POST /v1/chat/completions (streaming or not): answers "pong: <the last user text>". When the last user text contains
`RUN: <command>`, it asks for the `bash` tool with that command instead (so a harness shows a permission prompt), and
after the tool result it answers "ran it". When it contains `SLOW`, it waits 20 seconds before answering (so a test
can deliver a message to a working session). For Codex, `SPAWN: <task>` calls its `spawn_agent` tool with that task
(a subagent, whose own turn then answers "pong: <task>"). GET /v1/models lists one model, `fake`. With
FAKE_DUMP_TOOLS=<file>, the tools of the latest request that offered any are written there.

Usage: fake-model.py [port]  (default 18080, on 127.0.0.1)
"""
import json
import os
import re
import sys
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer


def text_of(content):
    if isinstance(content, str):
        return content
    if isinstance(content, list):
        return "\n".join(p.get("text", "") for p in content if isinstance(p, dict))
    return ""


def reply_for(messages, tools=True):
    last = messages[-1] if messages else {}
    if last.get("role") == "tool":
        return {"text": "ran it"}
    user = next((text_of(m.get("content")) for m in reversed(messages) if m.get("role") == "user"), "")
    m = re.search(r"RUN: (.+)", user)
    # Only a request that offers tools gets a tool call (a compaction's summary request offers none).
    if m and tools:
        return {"tool": {"name": "bash", "arguments": json.dumps({"command": m.group(1).strip(), "description": "run it"})}}
    if "SLOW" in user:
        time.sleep(20)
    return {"text": "pong: " + user.strip().splitlines()[-1][:200] if user.strip() else "pong"}


class H(BaseHTTPRequestHandler):
    def log_message(self, fmt, *args):
        sys.stderr.write("fake-model: " + fmt % args + "\n")

    def send_json(self, obj, code=200):
        body = json.dumps(obj).encode()
        self.send_response(code)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        if self.path.rstrip("/").endswith("/models"):
            self.send_json({"object": "list", "data": [{"id": "fake", "object": "model", "owned_by": "fake"}]})
        else:
            self.send_json({"error": "not found"}, 404)

    def do_POST(self):
        n = int(self.headers.get("content-length") or 0)
        req = json.loads(self.rfile.read(n) or b"{}")
        if ":" in self.path.split("?")[0].rsplit("/", 1)[-1]:
            return self.gemini(req)
        if self.path.split("?")[0].rstrip("/").endswith("/responses"):
            return self.openai_responses(req)
        with open("/tmp/fake-model-last.json", "w") as f:
            json.dump(req, f)
        r = reply_for(req.get("messages", []), bool(req.get("tools")))
        cid, now = "chatcmpl-fake", int(time.time())
        if r.get("tool"):
            call = {"index": 0, "id": "call_%d" % now, "type": "function", "function": r["tool"]}
            delta, finish = {"role": "assistant", "content": None, "tool_calls": [call]}, "tool_calls"
            message = {"role": "assistant", "content": None, "tool_calls": [call]}
        else:
            delta, finish = {"role": "assistant", "content": r["text"]}, "stop"
            message = {"role": "assistant", "content": r["text"]}
        usage = {"prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15}
        if not req.get("stream"):
            self.send_json({"id": cid, "object": "chat.completion", "created": now, "model": "fake",
                            "choices": [{"index": 0, "message": message, "finish_reason": finish}], "usage": usage})
            return
        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.end_headers()
        for chunk in (
            {"choices": [{"index": 0, "delta": delta, "finish_reason": None}]},
            {"choices": [{"index": 0, "delta": {}, "finish_reason": finish}]},
            {"choices": [], "usage": usage},
        ):
            chunk.update({"id": cid, "object": "chat.completion.chunk", "created": now, "model": "fake"})
            self.wfile.write(b"data: " + json.dumps(chunk).encode() + b"\n\n")
            self.wfile.flush()
        self.wfile.write(b"data: [DONE]\n\n")


    def openai_responses(self, req):
        """OpenAI's Responses API, streamed (Codex): a text reply, or a call of the shell tool the request offers."""
        messages = []
        for item in req.get("input", []):
            kind = item.get("type", "message")
            if kind == "function_call_output":
                messages.append({"role": "tool"})
            elif kind == "message":
                text = "".join(p.get("text", "") for p in item.get("content", []) if isinstance(p, dict))
                messages.append({"role": item.get("role", "user"), "content": text})
        tools = [t.get("name", "") for t in req.get("tools", []) if isinstance(t, dict)]
        if os.environ.get("FAKE_DUMP_TOOLS") and req.get("tools"):
            with open(os.environ["FAKE_DUMP_TOOLS"], "w") as f:
                json.dump(req.get("tools", []), f, indent=1)
        shell = next((n for n in tools if n in ("exec_command", "shell", "local_shell")), None) or next(
            (n for n in tools if "exec" in n or "shell" in n), None)
        now = int(time.time())
        rid = "resp_%d" % now
        user = next((m.get("content", "") for m in reversed(messages) if m.get("role") == "user"), "")
        spawn = re.search(r"SPAWN: (.+)", user)
        agents = any(t.get("name") == "multi_agent_v1" for t in req.get("tools", []) if isinstance(t, dict))
        spawning = spawn and agents and messages and messages[-1].get("role") == "user"
        r = {} if spawning else reply_for(messages, bool(shell))
        if spawning:
            # A subagent, through Codex's multi-agent tools: its task is the rest of the line.
            item = {"type": "function_call", "id": "fc_%d" % now, "call_id": "call_%d" % now, "name": "spawn_agent",
                    "namespace": "multi_agent_v1", "arguments": json.dumps({"message": spawn.group(1).strip()}),
                    "status": "completed"}
        elif r.get("tool"):
            args = json.loads(r["tool"]["arguments"])
            arguments = json.dumps({"cmd": args["command"], "command": ["bash", "-lc", args["command"]]})
            item = {"type": "function_call", "id": "fc_%d" % now, "call_id": "call_%d" % now, "name": shell,
                    "arguments": arguments, "status": "completed"}
        else:
            item = {"type": "message", "id": "msg_%d" % now, "role": "assistant", "status": "completed",
                    "content": [{"type": "output_text", "text": r["text"], "annotations": []}]}
        usage = {"input_tokens": 10, "output_tokens": 5, "total_tokens": 15,
                 "input_tokens_details": {"cached_tokens": 0}, "output_tokens_details": {"reasoning_tokens": 0}}
        response = {"id": rid, "object": "response", "created_at": now, "model": "fake", "status": "in_progress",
                    "output": []}
        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.end_headers()
        events = [("response.created", {"response": response}),
                  ("response.output_item.added", {"output_index": 0, "item": item})]
        if item["type"] == "message":
            events.append(("response.output_text.delta", {"output_index": 0, "content_index": 0,
                                                          "item_id": item["id"], "delta": r["text"]}))
        events += [("response.output_item.done", {"output_index": 0, "item": item}),
                   ("response.completed", {"response": dict(response, status="completed", output=[item],
                                                            usage=usage)})]
        for n, (name, data) in enumerate(events):
            data = dict(data, type=name, sequence_number=n)
            self.wfile.write(("event: %s\ndata: %s\n\n" % (name, json.dumps(data))).encode())
            self.wfile.flush()

    def gemini(self, req):
        """Gemini's generateContent, streamGenerateContent and countTokens (Gemini CLI with GOOGLE_GEMINI_BASE_URL)."""
        action = self.path.split("?")[0].rsplit(":", 1)[-1]
        if action == "countTokens":
            return self.send_json({"totalTokens": 10})
        messages = []
        for c in req.get("contents", []):
            for part in c.get("parts", []):
                if "functionResponse" in part:
                    messages.append({"role": "tool"})
                elif "text" in part:
                    messages.append({"role": "user" if c.get("role") == "user" else "assistant", "content": part["text"]})
        if req.get("generationConfig", {}).get("responseMimeType") == "application/json":
            # Gemini CLI's own side questions (routing, next speaker): a fixed answer that ends the turn.
            r = {"text": json.dumps({"reasoning": "fake", "next_speaker": "user", "model_choice": "flash"})}
        else:
            r = reply_for(messages)
        if r.get("tool"):
            part = {"functionCall": {"name": "run_shell_command", "args": json.loads(r["tool"]["arguments"])}}
        else:
            part = {"text": r["text"]}
        body = {"candidates": [{"content": {"role": "model", "parts": [part]}, "finishReason": "STOP", "index": 0}],
                "usageMetadata": {"promptTokenCount": 10, "candidatesTokenCount": 5, "totalTokenCount": 15},
                "modelVersion": "fake"}
        if action != "streamGenerateContent":
            return self.send_json(body)
        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.end_headers()
        self.wfile.write(b"data: " + json.dumps(body).encode() + b"\r\n\r\n")
        self.wfile.flush()


if __name__ == "__main__":
    port = int(sys.argv[1]) if len(sys.argv) > 1 else 18080
    ThreadingHTTPServer(("127.0.0.1", port), H).serve_forever()
