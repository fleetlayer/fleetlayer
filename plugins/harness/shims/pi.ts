// fleetlayer-harness shim for pi (installed by `fleetlayer-harness pi` as ~/.pi/agent/extensions/fleetlayer.ts; it
// rewrites this file when it changes, and takes it out with `install: false`). Part of Fleetlayer (Apache-2.0).
//
// It lets Fleetlayer's pi plugin reach this pi process: a registration file and a Unix socket in
// ~/.local/state/fleetlayer/harness/pi/ (0700), named after the process. Over the socket the plugin delivers a message
// (`pi.sendUserMessage`, steered into a running turn), says what a person wrote (their words and pictures, as their
// own user message), follows what the session waits on (an extension's dialog), and answers that dialog.
//
// To know a dialog's choices and answer it, it wraps select, confirm and input on the UI object pi gives every
// extension: each call shows as a prompt with its options, and an answer from Fleetlayer dismisses pi's dialog
// (through the AbortSignal pi's dialogs take) and hands the extension the value picked, as the terminal would. An
// answer in the terminal first wins. Where pi's UI object can't be wrapped, dialogs still show, without options, and
// the registration says so (`ui: "unwrappable"`). Nothing leaves the machine, and outside the socket it does nothing.
import * as fs from "node:fs";
import * as net from "node:net";
import * as os from "node:os";
import * as path from "node:path";

const PROTOCOL = 1;

export default function (pi: any) {
  const dir = path.join(process.env.HOME || os.homedir(), ".local/state/fleetlayer/harness/pi");
  const base = path.join(dir, String(process.pid));
  let session: { id: string; cwd: string; file?: string; title?: string } | null = null;
  let ctx: any = null;
  // A dialog pi reports but the shim didn't wrap (an editor, a custom screen): shown, not answerable.
  let shown: any = null;
  // The wrapped dialogs showing now, innermost last: each its prompt, how an answer becomes the dialog's value, and
  // how to hand that value over.
  const dialogs: { prompt: any; decode: (a: any) => { value?: any; error?: string }; answerWith: (v: any) => void }[] =
    [];
  const prompt = () => (dialogs.length ? dialogs[dialogs.length - 1].prompt : shown);
  // Whether pi's dialogs are wrapped: "wrapped", "unwrappable", or "headless" (no UI: print or JSON mode).
  let ui: string | null = null;
  // What pi has queued while it works (typed ahead, steered in, or a follow-up), oldest first, until it takes each in.
  let queued: { text: string; at: string }[] = [];
  // The latest prompt the person typed in pi's own terminal: what started (or will start) a turn.
  let turn: { cause: string; at: string; detail?: string } | null = null;
  // The messages said lately, by their ID, with what became of them: a retry is answered, never sent twice.
  const said = new Map<string, string>();
  const watchers = new Set<net.Socket>();
  let server: net.Server | null = null;
  const newId = () => "ui-" + Date.now().toString(36) + "-" + Math.random().toString(36).slice(2, 8);

  const register = () => {
    try {
      fs.mkdirSync(dir, { recursive: true, mode: 0o700 });
      const reg = {
        protocol: PROTOCOL,
        harness: "pi",
        pid: process.pid,
        socket: base + ".sock",
        address: process.env.HERDR_PANE_ID || null,
        ui,
        sessions: session ? [session] : [],
      };
      fs.writeFileSync(base + ".json.tmp", JSON.stringify(reg), { mode: 0o600 });
      fs.renameSync(base + ".json.tmp", base + ".json");
    } catch {}
  };
  const state = () =>
    JSON.stringify({ type: "state", sessions: session ? [{ id: session.id, prompt: prompt(), queued, turn }] : [] }) +
    "\n";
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

  // One wrapped dialog: shown as `p` until it's answered here or in the terminal, whichever comes first.
  const take = (p: any, decode: (a: any) => { value?: any; error?: string }, run: (o: any) => Promise<any>, opts: any) =>
    new Promise((resolve, reject) => {
      const ac = new AbortController();
      const signal = opts?.signal ? AbortSignal.any([opts.signal, ac.signal]) : ac.signal;
      let settled = false;
      const entry = { prompt: p, decode, answerWith: (_v: any) => {} };
      const finish = (ok: boolean, v: any) => {
        if (settled) return;
        settled = true;
        const i = dialogs.indexOf(entry);
        if (i >= 0) dialogs.splice(i, 1);
        tell();
        if (ok) resolve(v);
        else reject(v);
      };
      // The value first, then pi's dialog dismissed: what the dismissal returns is ignored.
      entry.answerWith = (v: any) => {
        finish(true, v);
        ac.abort();
      };
      dialogs.push(entry);
      tell();
      try {
        run({ ...opts, signal }).then(
          (v: any) => finish(true, v),
          (e: any) => finish(false, e),
        );
      } catch (e) {
        finish(false, e);
      }
    });

  const pick = (a: any, n: number) => {
    const k = Number(a?.pick);
    return Number.isInteger(k) && k >= 1 && k <= n ? k : null;
  };

  // Take over pi's dialogs on its shared UI object, once per object (pi may give a new one after a reload).
  const wrap = (c: any) => {
    if (!c) return;
    if (!c.hasUI) {
      ui = ui || "headless";
      return;
    }
    const u = c.ui;
    if (u && u.__fleetlayer) return;
    const shape = u && ["select", "confirm", "input"].every((m) => typeof u[m] === "function");
    if (!shape) {
      ui = "unwrappable";
      register();
      return;
    }
    const select = u.select.bind(u), confirm = u.confirm.bind(u), input = u.input.bind(u);
    const mine = {
      select: (title: string, options: string[], opts?: any) =>
        take(
          {
            id: newId(),
            kind: "question",
            questions: [{ header: "", question: String(title), options: (options || []).map((l, i) => ({ n: i + 1, label: String(l) })) }],
          },
          (a) => {
            const k = pick(a, (options || []).length);
            return k ? { value: options[k - 1] } : { error: "pick one of the options by its number" };
          },
          (o) => select(title, options, o),
          opts,
        ),
      confirm: (title: string, message: string, opts?: any) => {
        const yesNo = [{ n: 1, label: "Yes" }, { n: 2, label: "No" }];
        const asQuestion = opts?.blockedKind === "question";
        const p = asQuestion
          ? { id: newId(), kind: "question", questions: [{ header: "", question: [title, message].filter(Boolean).join("\n"), options: yesNo }] }
          : { id: newId(), kind: "permission", tool: { name: String(title), input: { description: String(message ?? "") } }, options: yesNo };
        return take(
          p,
          (a) => {
            const k = pick(a, 2);
            return k ? { value: k === 1 } : { error: "pick 1 (Yes) or 2 (No)" };
          },
          (o) => confirm(title, message, o),
          opts,
        );
      },
      input: (title: string, placeholder?: string, opts?: any) =>
        take(
          {
            id: newId(),
            kind: "question",
            questions: [{ header: "", question: String(title), options: [{ n: 1, label: placeholder ? String(placeholder) : "Type something" }], other: 1 }],
          },
          (a) => (typeof a?.text === "string" ? { value: a.text } : { error: "this one takes text" }),
          (o) => input(title, placeholder, o),
          opts,
        ),
    };
    try {
      Object.assign(u, mine);
      Object.defineProperty(u, "__fleetlayer", { value: true });
    } catch {}
    ui = u.select === mine.select && u.__fleetlayer ? "wrapped" : "unwrappable";
    register();
  };

  const answerLine = (c: net.Socket, v: any) => c.end(JSON.stringify(v) + "\n");

  const listen = () => {
    if (server) return;
    try {
      fs.mkdirSync(dir, { recursive: true, mode: 0o700 });
      fs.unlinkSync(base + ".sock");
    } catch {}
    server = net.createServer((c) => {
      let buf = "";
      c.on("error", () => {});
      c.on("close", () => watchers.delete(c));
      c.on("data", (d) => {
        buf += d;
        if (buf.length > 1 << 20) {
          c.destroy(); // a request is a line of a few kilobytes at most
          return;
        }
        let i;
        while ((i = buf.indexOf("\n")) >= 0) {
          const line = buf.slice(0, i);
          buf = buf.slice(i + 1);
          let req: any;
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
            if (!session || req.sessionId !== session.id) {
              c.end(JSON.stringify({ ok: false, code: "gone", error: "this pi is in another session now" }) + "\n");
              return;
            }
            try {
              const idle = !ctx || ctx.isIdle();
              pi.sendUserMessage(String(req.text), idle ? undefined : { deliverAs: "steer" });
              c.end(JSON.stringify({ ok: true }) + "\n");
            } catch (e) {
              c.end(JSON.stringify({ ok: false, code: "failed", error: String(e) }) + "\n");
            }
          } else if (req.type === "say") {
            if (!session || req.sessionId !== session.id) {
              answerLine(c, { ok: false, code: "gone", error: "this pi is in another session now" });
              return;
            }
            const id = typeof req.messageId === "string" && req.messageId ? req.messageId : null;
            if (id && said.has(id)) {
              answerLine(c, { ok: true, done: said.get(id) });
              return;
            }
            try {
              const images = (Array.isArray(req.images) ? req.images : []).map((i: any) => ({
                type: "image",
                data: fs.readFileSync(String(i.path)).toString("base64"),
                mimeType: String(i.mediaType),
              }));
              const content = images.length ? [{ type: "text", text: String(req.text) }, ...images] : String(req.text);
              const idle = !ctx || ctx.isIdle();
              pi.sendUserMessage(content, idle ? undefined : { deliverAs: "steer" });
              const done = idle ? "said" : "steered";
              if (id) {
                said.set(id, done);
                if (said.size > 200) said.delete(said.keys().next().value as string);
              }
              answerLine(c, { ok: true, done });
            } catch (e) {
              answerLine(c, { ok: false, code: "failed", error: String(e) });
            }
          } else if (req.type === "answer") {
            const top = dialogs[dialogs.length - 1];
            if (!session || req.sessionId !== session.id || !top || top.prompt.id !== req.prompt) {
              answerLine(c, { ok: false, code: "gone", error: "that prompt isn't showing any more" });
              return;
            }
            const r = top.decode(Array.isArray(req.answers) ? req.answers[0] : undefined);
            if (r.error) {
              answerLine(c, { ok: false, code: "failed", error: r.error });
              return;
            }
            top.answerWith(r.value);
            answerLine(c, { ok: true });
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
  };

  pi.on("session_start", async (_event: any, c: any) => {
    ctx = c;
    const sm = c.sessionManager;
    const id = sm.getSessionId?.();
    if (!id) return;
    session = { id, cwd: sm.getCwd?.() || process.cwd(), file: sm.getSessionFile?.() || undefined, title: sm.getSessionName?.() || undefined };
    shown = null;
    wrap(c);
    listen();
    register();
    tell();
  });
  pi.on("session_shutdown", async (event: any) => {
    if (event?.reason === "quit") {
      session = null;
      cleanup();
      server?.close();
      server = null;
    }
  });
  for (const e of ["agent_start", "turn_start"])
    pi.on(e, async (_e: any, c: any) => {
      ctx = c;
      wrap(c);
    });
  // Settled: nothing more runs by itself, so nothing waits in the queue (after Esc, pi has put it back in the editor).
  pi.on("agent_settled", async (_e: any, c: any) => {
    ctx = c;
    wrap(c);
    if (queued.length) {
      queued = [];
      tell();
    }
  });
  // What reaches pi: typed in its terminal (a person's turn), and whatever it queues while it works. Never changed.
  pi.on("input", async (event: any) => {
    const now = new Date().toISOString();
    let changed = false;
    if (event?.source === "interactive") {
      turn = { cause: "person", at: now, detail: "typed" };
      changed = true;
    }
    if (event?.streamingBehavior === "steer" || event?.streamingBehavior === "followUp") {
      queued.push({ text: String(event.text ?? ""), at: now });
      changed = true;
    }
    if (changed) tell();
  });
  // A user message pi takes in leaves the queue: that one by its text, else the oldest (pi takes them in order).
  pi.on("message_start", async (event: any) => {
    const m = event?.message;
    if (!queued.length || m?.role !== "user") return;
    const t = typeof m.content === "string" ? m.content : (m.content || []).filter((p: any) => p?.type === "text").map((p: any) => p.text).join("\n");
    const i = queued.findIndex((q) => q.text === t);
    queued.splice(i >= 0 ? i : 0, 1);
    tell();
  });
  // A dialog the shim didn't wrap (an editor, a custom screen, or every dialog where wrapping isn't possible) shows
  // as a prompt to answer in the terminal. A wrapped one reports itself.
  pi.on("ui_prompt_start", async (event: any, c: any) => {
    ctx = c;
    if (dialogs.length) return;
    shown = {
      id: newId(),
      kind: event?.kind === "confirm" ? "permission" : "question",
      questions: [{ header: "", question: event?.title || "pi is waiting for an answer", options: [] }],
    };
    tell();
  });
  pi.on("ui_prompt_end", async () => {
    shown = null;
    tell();
  });
}
