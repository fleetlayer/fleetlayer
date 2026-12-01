// fleetlayer-harness shim for OpenCode (installed by `fleetlayer-harness opencode` as
// ~/.config/opencode/plugins/fleetlayer.js; it rewrites this file when it changes, and takes it out with
// `install: false`). Part of Fleetlayer (Apache-2.0).
//
// It lets Fleetlayer's OpenCode plugin reach this OpenCode process: a registration file and a Unix socket in
// ~/.local/state/fleetlayer/harness/opencode/ (0700), named after the process. Over the socket the plugin delivers a
// message into a session through OpenCode's own API (`session.promptAsync`, so the TUI shows it as it shows any
// message) and follows what each session waits on (a permission or a question) and what it has queued. Nothing
// leaves the machine.
//
// OpenCode 1.19 has no queue events: a message typed (or delivered) while a session works is a user message at once,
// and when the turn ends the next answer takes in every one waiting. So a session's queue is the user messages that
// came while it was busy and that no answer has started on yet; their words come in their text parts.
import * as fs from "node:fs";
import * as net from "node:net";
import * as os from "node:os";
import * as path from "node:path";

const PROTOCOL = 1;

/// The answers to a permission prompt, as OpenCode's TUI offers them, in its API's words.
const PERMISSION_CHOICES = [
  { label: "Allow once", response: "once" },
  { label: "Always allow", response: "always" },
  { label: "Reject", response: "reject" },
];

export const FleetlayerHarness = async ({ client, directory }) => {
  const dir = path.join(process.env.HOME || os.homedir(), ".local/state/fleetlayer/harness/opencode");
  const base = path.join(dir, String(process.pid));
  /** id -> {id, cwd, title?} for the sessions this process has run or opened. */
  const sessions = new Map();
  /** The session this process works in now (the TUI shows one at a time): the only one it registers. */
  let current = null;
  /** id -> the prompt the session waits on. */
  const prompts = new Map();
  /** Sessions working now. */
  const busy = new Set();
  /** session id -> Map(message id -> {text, at, created}): user messages that came while it worked, oldest first. */
  const queues = new Map();
  /** message id -> its text so far (user messages' text parts arrive on their own). */
  const texts = new Map();
  /** User messages already seen: OpenCode sends a message again as it changes (a summary added), never new then. */
  const seenMessages = new Set();
  const queued = (id) =>
    [...(queues.get(id) || new Map()).values()].filter((q) => q.text).map((q) => ({ text: q.text, at: q.at }));
  const watchers = new Set();

  // A session named on the command line (`opencode -s <id>`) is this TUI's before it does anything.
  const argv = process.argv;
  for (let i = 0; i < argv.length; i++) {
    const m = argv[i].match(/^--session=(.+)$/);
    const id = m ? m[1] : (argv[i] === "-s" || argv[i] === "--session") && argv[i + 1];
    if (id && id.startsWith("ses")) {
      sessions.set(id, { id, cwd: directory });
      current = id;
    }
  }

  const register = () => {
    try {
      fs.mkdirSync(dir, { recursive: true, mode: 0o700 });
      const reg = {
        protocol: PROTOCOL,
        harness: "opencode",
        pid: process.pid,
        socket: base + ".sock",
        address: process.env.HERDR_PANE_ID || null,
        sessions: current && sessions.has(current) ? [sessions.get(current)] : [],
      };
      fs.writeFileSync(base + ".json.tmp", JSON.stringify(reg), { mode: 0o600 });
      fs.renameSync(base + ".json.tmp", base + ".json");
    } catch {}
  };
  const state = () =>
    JSON.stringify({
      type: "state",
      sessions: current ? [{ id: current, prompt: prompts.get(current) || null, queued: queued(current) }] : [],
    }) + "\n";
  const tell = () => {
    const line = state();
    for (const w of watchers) w.write(line);
  };
  const cleanup = () => {
    for (const f of [base + ".json", base + ".sock"]) {
      try {
        fs.unlinkSync(f);
      } catch {}
    }
  };

  try {
    fs.mkdirSync(dir, { recursive: true, mode: 0o700 });
    fs.unlinkSync(base + ".sock");
  } catch {}
  const server = net.createServer((c) => {
    let buf = "";
    c.on("error", () => {});
    c.on("close", () => watchers.delete(c));
    c.on("data", async (d) => {
      buf += d;
      if (buf.length > 1 << 20) {
        c.destroy(); // a request is a line of a few kilobytes at most
        return;
      }
      let i;
      while ((i = buf.indexOf("\n")) >= 0) {
        const line = buf.slice(0, i);
        buf = buf.slice(i + 1);
        let req;
        try {
          req = JSON.parse(line);
        } catch {
          c.end(JSON.stringify({ ok: false, code: "failed", error: "not JSON" }) + "\n");
          return;
        }
        if (req.type === "watch") {
          watchers.add(c);
          c.write(state());
        } else if (req.type === "deliver") {
          // Only into the session this OpenCode shows now: text never lands in another conversation. No session yet
          // (OpenCode makes one at the first prompt, and its TUI doesn't take a prompt from a plugin) answers
          // "unknown", so the node may type it in; another session ("gone") is refused.
          if (!current) {
            c.end(JSON.stringify({ ok: false, code: "unknown", error: "this OpenCode has no session yet" }) + "\n");
            return;
          }
          if (String(req.sessionId) !== current) {
            c.end(JSON.stringify({ ok: false, code: "gone", error: "this OpenCode is in another session now" }) + "\n");
            return;
          }
          try {
            const r = await client.session.promptAsync({
              path: { id: String(req.sessionId) },
              body: { parts: [{ type: "text", text: String(req.text) }] },
            });
            if (r && r.error) {
              const gone = r.response && r.response.status === 404;
              c.end(JSON.stringify({ ok: false, code: gone ? "gone" : "failed", error: JSON.stringify(r.error) }) + "\n");
            } else {
              c.end(JSON.stringify({ ok: true }) + "\n");
            }
          } catch (e) {
            c.end(JSON.stringify({ ok: false, code: "failed", error: String(e) }) + "\n");
          }
        } else if (req.type === "answer") {
          // A permission prompt that still shows in that session, answered as the TUI would. A question has no reply
          // a plugin can call, so it's answered in the terminal.
          const sid = String(req.sessionId);
          const p = prompts.get(sid);
          if (!p || p.id !== String(req.prompt)) {
            c.end(JSON.stringify({ ok: false, code: "gone", error: "that prompt isn't showing any more" }) + "\n");
            return;
          }
          if (p.kind !== "permission") {
            c.end(JSON.stringify({ ok: false, code: "failed", error: "answer OpenCode's questions in its terminal" }) + "\n");
            return;
          }
          const a = (req.answers || [])[0] || {};
          const choice = PERMISSION_CHOICES[Number(a.pick) - 1];
          if (!choice) {
            c.end(JSON.stringify({ ok: false, code: "failed", error: "pick 1, 2 or 3" }) + "\n");
            return;
          }
          try {
            const r = await client.postSessionIdPermissionsPermissionId({
              path: { id: sid, permissionID: p.id },
              body: { response: choice.response },
            });
            if (r && r.error) {
              const gone = r.response && r.response.status === 404;
              c.end(JSON.stringify({ ok: false, code: gone ? "gone" : "failed", error: JSON.stringify(r.error) }) + "\n");
            } else {
              clear(sid, p.id);
              c.end(JSON.stringify({ ok: true }) + "\n");
            }
          } catch (e) {
            c.end(JSON.stringify({ ok: false, code: "failed", error: String(e) }) + "\n");
          }
        } else {
          c.end(JSON.stringify({ ok: false, code: "failed", error: "unknown request" }) + "\n");
        }
      }
    });
  });
  server.on("error", () => {});
  server.listen(base + ".sock", () => {
    try {
      fs.chmodSync(base + ".sock", 0o600);
    } catch {}
  });
  process.on("exit", cleanup);
  register();

  /** A session this process knows; `active` (created, started a turn, asked something) makes it the current one. */
  const seen = (id, info, active) => {
    if (!id || (info && info.parentID)) return; // a subagent's session belongs to its parent's
    if (!active && !sessions.has(id)) return; // another session's update is no reason to list it
    const had = sessions.get(id);
    const next = { id, cwd: (info && info.directory) || (had && had.cwd) || directory, title: (info && info.title) || (had && had.title) };
    const switched = active && current !== id;
    if (switched) current = id;
    if (switched || !had || had.title !== next.title || had.cwd !== next.cwd) {
      sessions.set(id, next);
      register();
      if (switched) tell();
    }
  };
  const clear = (id, match) => {
    const p = prompts.get(id);
    if (p && (!match || p.id === match)) {
      prompts.delete(id);
      tell();
    }
  };

  return {
    event: async ({ event }) => {
      const p = event.properties || {};
      switch (event.type) {
        case "session.status":
          if (p.status && p.status.type === "busy") busy.add(p.sessionID);
          if (p.status && p.status.type === "idle") busy.delete(p.sessionID);
          break;
        case "message.updated": {
          const m = p.info || {};
          const q = queues.get(m.sessionID) || new Map();
          const first = m.role === "user" && !seenMessages.has(m.id);
          if (first) {
            seenMessages.add(m.id);
            if (seenMessages.size > 500) seenMessages.delete(seenMessages.values().next().value);
          }
          if (first && busy.has(m.sessionID)) {
            const created = (m.time && m.time.created) || Date.now();
            q.set(m.id, { text: texts.get(m.id) || "", at: new Date(created).toISOString(), created });
            queues.set(m.sessionID, q);
            if (q.get(m.id).text) tell();
          } else if (m.role === "assistant" && m.parentID && q.size) {
            // An answer started on one of them: it takes in that one and every one before it.
            const upTo = q.get(m.parentID);
            if (upTo) {
              for (const [id, x] of q) if (x.created <= upTo.created) q.delete(id);
              tell();
            }
          }
          break;
        }
        case "message.part.updated": {
          const part = p.part || {};
          if (part.type !== "text" || !part.messageID || part.synthetic) break;
          texts.set(part.messageID, part.text || "");
          if (texts.size > 200) texts.delete(texts.keys().next().value);
          const q = queues.get(part.sessionID);
          if (q && q.has(part.messageID)) {
            q.get(part.messageID).text = part.text || "";
            tell();
          }
          break;
        }
      }
      switch (event.type) {
        case "session.created":
          seen(p.info && p.info.id, p.info, true);
          break;
        case "session.updated":
          seen(p.info && p.info.id, p.info, false);
          break;
        case "session.status":
          if (p.status && p.status.type === "busy") seen(p.sessionID, null, true);
          break;
        case "session.deleted":
          if (p.info && sessions.delete(p.info.id)) {
            prompts.delete(p.info.id);
            if (current === p.info.id) current = null;
            register();
            tell();
          }
          break;
        case "permission.asked":
        case "permission.updated":
          seen(p.sessionID, null, true);
          prompts.set(p.sessionID, {
            id: p.id,
            kind: "permission",
            tool: { name: p.permission || p.type || "tool", input: p.metadata || { patterns: p.patterns || p.pattern } },
            // OpenCode's own choices, answered through its API (`answer`).
            options: PERMISSION_CHOICES.map((c, i) => ({ n: i + 1, label: c.label })),
          });
          tell();
          break;
        case "permission.replied":
          clear(p.sessionID, p.requestID || p.permissionID);
          break;
        case "question.asked":
          seen(p.sessionID, null, true);
          prompts.set(p.sessionID, {
            id: p.id,
            kind: "question",
            questions: (p.questions || []).map((q) => ({
              header: q.header || "",
              question: q.question || "",
              multiSelect: !!q.multiple,
              options: (q.options || []).map((o, n) => ({ n: n + 1, label: o.label || String(o), description: o.description })),
            })),
          });
          tell();
          break;
        case "question.replied":
        case "question.rejected":
          clear(p.sessionID, p.requestID);
          break;
        case "session.idle":
        case "session.error":
          clear(p.sessionID);
          if (queues.delete(p.sessionID)) tell();
          break;
      }
    },
  };
};
