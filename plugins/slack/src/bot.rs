//! The Slack side: hold the Socket Mode connection, save each event the config routes before acknowledging it, publish
//! and send what's saved, post what agents send, and keep the health the plugin reports.
//!
//! - The tokens are read from their files when the plugin starts (and again after a failure), and never leave this
//!   process: agents reach Slack only through the plugin's socket.
//! - An envelope is acknowledged only after its items are in a queue on disk, so a crash before that makes Slack send
//!   it again, and the dedupe keys (`slack:<conversation>:<ts>`) drop the repeat.
//! - Socket Mode has no replay: after the connection was down, each configured channel's history since its newest
//!   message seen is read back (up to 1,000 messages).

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::{SinkExt, StreamExt};
use jiff::Timestamp;
use serde_json::{Value, json};
use tokio::sync::{Mutex, Notify};
use tokio_tungstenite::tungstenite::Message as Ws;

use crate::api::{Api, ApiError};
use crate::config::{Config, Conversation, expand, read_token_file};
use crate::render::{self, Names};
use crate::route::{self, Me};
use crate::store::{Item, Position, Queue, Target, private_dir};

/// Ping the socket this often; with nothing heard for `SILENT`, it's taken as dead and opened again.
const PING_EVERY: Duration = Duration::from_secs(30);
const SILENT: Duration = Duration::from_secs(90);
/// The connection being down this long is a problem.
const DOWN_STALE: Duration = Duration::from_secs(120);
/// An item waiting this long is a problem.
const WAIT_STALE: Duration = Duration::from_secs(600);
/// A message to a session that hasn't got through by then is given up on, and the thread is told.
const SEND_GIVE_UP: Duration = Duration::from_secs(1800);
/// How often the token and the bot's channels are checked.
const CHECK_EVERY: Duration = Duration::from_secs(300);
/// The most messages read back into one conversation after a gap.
const BACKFILL_MAX: usize = 1_000;
/// The most a post's text may be.
pub const MAX_POST: usize = 16 * 1024;
/// A user's name is looked up again after this long.
const NAME_TTL: Duration = Duration::from_secs(3600);
/// At most one "I can't take this from you" answer per user per this long.
const TURN_AWAY_EVERY: Duration = Duration::from_secs(3600);
/// The most mentions and DMs one Slack user gets through to sessions per hour; past it they're told to wait.
const SENDS_PER_USER_HOUR: usize = 20;
/// Names remembered at most (users looked up, or tried).
const NAMES_MAX: usize = 5_000;

/// What the connection, the processors, the post socket and the status report share.
pub struct Shared {
    pub cfg: Config,
    pub convs: Vec<Conversation>,
    pub dir: PathBuf,
    pub home: PathBuf,
    /// The shared tool's `<name>@<node>`, for reply lines.
    pub tool: Option<String>,
    pub api: Api,
    pub tokens: Mutex<Option<(String, String)>>,
    pub me: Mutex<Me>,
    pub names: Mutex<Names>,
    name_fetched: Mutex<HashMap<String, Instant>>,
    turned_away: Mutex<HashMap<String, Instant>>,
    /// Each user's recent messages that went to sessions, for the hourly limit.
    recent_sends: Mutex<HashMap<String, Vec<Instant>>>,
    pub events: Mutex<Queue>,
    pub sends: Mutex<Queue>,
    pub position: Mutex<Position>,
    pub events_ready: Notify,
    pub sends_ready: Notify,
    pub people: HashMap<String, String>,
    pub health: Mutex<Health>,
    /// The threads a mention started, followed for their sessions (`follow_threads`), kept in `threads.json`.
    threads: Mutex<route::Threads>,
}

#[derive(Default)]
pub struct Health {
    pub started: Option<Instant>,
    pub connected: bool,
    /// When the connection last came up, or went down.
    pub since: Option<Timestamp>,
    pub since_at: Option<Instant>,
    pub ever_connected: bool,
    pub socket_error: Option<String>,
    pub token_error: Option<String>,
    pub last_check: Option<Timestamp>,
    /// Each configured channel: `member`, `not a member`, or why it couldn't be checked.
    pub members: BTreeMap<String, String>,
    pub received: u64,
    pub published: u64,
    pub sent: u64,
    pub turned_away: u64,
    pub refused: u64,
    pub given_up: u64,
    pub backfilled: u64,
}

/// Why a message from Slack didn't reach its session, for the answer in its thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Away {
    /// `from:` doesn't admit its sender.
    NotAdmitted,
    /// Its sender is over the hourly limit.
    TooMany,
}

fn load_threads(dir: &std::path::Path) -> route::Threads {
    std::fs::read(dir.join("threads.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn save_threads(dir: &std::path::Path, t: &route::Threads) {
    let written = serde_json::to_vec(t)
        .map_err(std::io::Error::other)
        .and_then(|b| crate::store::write_private(&dir.join("threads.json"), &b));
    if let Err(e) = written {
        tracing::warn!(error = %e, "keeping the followed threads");
    }
}

fn short(t: Timestamp) -> String {
    t.strftime("%Y-%m-%d %H:%M UTC").to_string()
}

impl Shared {
    pub fn new(cfg: Config, convs: Vec<Conversation>, home: PathBuf, tool: Option<String>) -> Self {
        let dir = cfg.state_dir(&home);
        if let Err(e) = private_dir(&dir) {
            tracing::error!(error = %e, dir = %dir.display(), "making the state directory");
        }
        let people = cfg.people.clone().into_iter().collect();
        let threads = Mutex::new(load_threads(&dir));
        Shared {
            api: Api::new(cfg.api_url()),
            events: Mutex::new(Queue::load(&dir, "events.json")),
            sends: Mutex::new(Queue::load(&dir, "sends.json")),
            position: Mutex::new(Position::load(&dir)),
            cfg,
            convs,
            dir,
            home,
            tool,
            tokens: Mutex::new(None),
            me: Mutex::new(Me::default()),
            names: Mutex::new(Names::default()),
            name_fetched: Mutex::new(HashMap::new()),
            turned_away: Mutex::new(HashMap::new()),
            recent_sends: Mutex::new(HashMap::new()),
            events_ready: Notify::new(),
            sends_ready: Notify::new(),
            people,
            health: Mutex::new(Health { started: Some(Instant::now()), ..Default::default() }),
            threads,
        }
    }

    fn read_tokens(&self) -> Result<(String, String), String> {
        let bot = read_token_file(&expand(&self.home, &self.cfg.bot_token_file), "xoxb-")?;
        let app = read_token_file(&expand(&self.home, &self.cfg.app_token_file), "xapp-")?;
        Ok((bot, app))
    }

    pub async fn bot_token(&self) -> Result<String, String> {
        self.tokens
            .lock()
            .await
            .as_ref()
            .map(|t| t.0.clone())
            .ok_or_else(|| "the plugin hasn't read its tokens yet".into())
    }

    /// One line for a person when the plugin isn't doing its job, and the numbers behind it.
    pub async fn status(&self) -> (Option<String>, Value) {
        let h = self.health.lock().await;
        let (events, events_since, events_error) = {
            let q = self.events.lock().await;
            (q.len(), q.first().map(|i| i.since), q.first().and_then(|i| i.error.clone()))
        };
        let (sends, sends_since, sends_error) = {
            let q = self.sends.lock().await;
            (q.len(), q.first().map(|i| i.since), q.first().and_then(|i| i.error.clone()))
        };
        let now = Instant::now();
        let up_for = h.started.map_or(Duration::ZERO, |s| now.duration_since(s));
        let down_for = match (h.connected, h.since_at) {
            (true, _) => Duration::ZERO,
            (false, Some(at)) => now.duration_since(at),
            (false, None) => up_for,
        };
        let mut problem = None;
        if let Some(e) = &h.token_error {
            problem = Some(e.clone());
        } else if down_for > DOWN_STALE {
            let since = match (h.ever_connected, h.since) {
                (true, Some(t)) => format!("has been down since {}", short(t)),
                _ => "hasn't come up since the plugin started".to_string(),
            };
            let why = h.socket_error.as_deref().unwrap_or("no answer from Slack");
            problem = Some(format!("Slack's Socket Mode connection {since}: {why}"));
        }
        if problem.is_none() {
            let out: Vec<String> =
                h.members.iter().filter(|(_, s)| s.as_str() != "member").map(|(c, s)| format!("{c} ({s})")).collect();
            if !out.is_empty() {
                problem = Some(format!(
                    "the bot isn't in {}: /invite it there so their messages reach Fleetlayer",
                    out.join(", ")
                ));
            }
        }
        for (what, n, since, error) in [
            ("event(s)", events, events_since, events_error),
            ("message(s) for sessions", sends, sends_since, sends_error),
        ] {
            if problem.is_none()
                && let Some(since) = since
                && Timestamp::now().duration_since(since).as_secs() > WAIT_STALE.as_secs() as i64
            {
                let why = error.as_deref().unwrap_or("not taken yet");
                problem = Some(format!("{n} Slack {what} have waited since {} to get through: {why}", short(since)));
            }
        }
        let detail = json!({
            "connected": h.connected,
            "since": h.since,
            "socketError": h.socket_error,
            "lastCheckAt": h.last_check,
            "channels": h.members,
            "received": h.received,
            "published": h.published,
            "sent": h.sent,
            "turnedAway": h.turned_away,
            "refused": h.refused,
            "givenUp": h.given_up,
            "backfilled": h.backfilled,
            "eventsWaiting": events,
            "sendsWaiting": sends,
        });
        (problem, detail)
    }

    async fn set_connected(&self, up: bool, error: Option<String>) {
        let mut h = self.health.lock().await;
        if h.connected != up || h.since.is_none() {
            h.since = Some(Timestamp::now());
            h.since_at = Some(Instant::now());
        }
        h.connected = up;
        if up {
            h.ever_connected = true;
            h.socket_error = None;
        } else if error.is_some() {
            h.socket_error = error;
        }
    }

    /// A user's name, looked up once an hour at most.
    async fn learn_user(&self, user: &str) {
        if !crate::config::user_id_ok(user) {
            return;
        }
        {
            let mut fetched = self.name_fetched.lock().await;
            if fetched.get(user).is_some_and(|t| t.elapsed() < NAME_TTL) {
                return;
            }
            if fetched.len() >= NAMES_MAX {
                fetched.clear();
                let mut n = self.names.lock().await;
                let bot = n.bot_user.clone();
                n.users.retain(|id, _| Some(id) == bot.as_ref());
            }
            fetched.insert(user.to_string(), Instant::now());
        }
        let Ok(bot) = self.bot_token().await else { return };
        match self.api.user_info(&bot, user).await {
            Ok(v) => {
                let u = &v["user"];
                let name = [&u["profile"]["display_name"], &u["profile"]["real_name"], &u["real_name"], &u["name"]]
                    .into_iter()
                    .filter_map(|n| n.as_str())
                    .find(|n| !n.trim().is_empty())
                    .map(str::to_string);
                if let Some(n) = name {
                    self.names.lock().await.users.insert(user.to_string(), render::clean_name(&n));
                }
            }
            Err(e) => tracing::info!(user, error = %e, "looking up a Slack user's name"),
        }
    }

    /// Learn the names a message needs (its sender and the first two `<@U…>` in its text) before it's rendered. Each
    /// lookup is quick or skipped (`users.info` waits 5 s at most), and each ID is tried once an hour at most, so a
    /// message full of made-up mentions can't hold up the queue.
    async fn learn_names(&self, m: &Value) {
        let mut users = vec![];
        if let Some(u) = m["user"].as_str() {
            users.push(u.to_string());
        }
        let text = m["text"].as_str().unwrap_or_default();
        for part in text.split("<@").skip(1).take(2) {
            let id: String = part.chars().take_while(|c| c.is_ascii_alphanumeric()).collect();
            if !id.is_empty() && part[id.len()..].starts_with('>') {
                users.push(id);
            }
        }
        users.sort();
        users.dedup();
        users.truncate(3);
        for u in users {
            self.learn_user(&u).await;
        }
    }

    /// Check the bot token and each configured channel's membership; learn the names behind them.
    pub async fn check_once(&self) {
        // The files are read again at every check, so a rotated token takes effect without a restart.
        if let Ok(t) = self.read_tokens() {
            let mut held = self.tokens.lock().await;
            if held.as_ref().is_some_and(|h| *h != t) {
                tracing::info!("the token files changed: using the new tokens");
                *held = Some(t);
            }
        }
        let Ok(bot) = self.bot_token().await else { return };
        match self.api.auth_test(&bot).await {
            Ok(v) => {
                let user = v["user_id"].as_str().unwrap_or_default().to_string();
                *self.me.lock().await =
                    Me { user: user.clone(), bot_id: v["bot_id"].as_str().unwrap_or_default().into() };
                {
                    let mut n = self.names.lock().await;
                    n.workspace_url = v["url"].as_str().map(str::to_string);
                    n.bot_user = Some(user.clone()).filter(|u| !u.is_empty());
                    if let Some(name) = v["user"].as_str() {
                        n.users.insert(user, name.to_string());
                    }
                }
                self.health.lock().await.token_error = None;
            }
            Err(e) => {
                if e.is_auth() {
                    self.health.lock().await.token_error = Some(format!("Slack refused the bot token: {e}"));
                }
                tracing::warn!(error = %e, "auth.test");
                return;
            }
        }
        let mut members = BTreeMap::new();
        for c in &self.convs {
            let state = match self.api.conversation_info(&bot, &c.id).await {
                Ok(v) => {
                    if let Some(name) = v["channel"]["name"].as_str() {
                        self.names.lock().await.conversations.insert(c.id.clone(), name.to_string());
                    }
                    if v["channel"]["is_member"].as_bool() == Some(false) {
                        "not a member".to_string()
                    } else {
                        "member".to_string()
                    }
                }
                Err(e) if e.code.as_deref() == Some("channel_not_found") => "not a member".to_string(),
                Err(e) => e.message,
            };
            let label = match self.names.lock().await.conversations.get(&c.id) {
                Some(n) => format!("#{n} {}", c.id),
                None => c.id.clone(),
            };
            members.insert(label, state);
        }
        let mut h = self.health.lock().await;
        h.members = members;
        h.last_check = Some(Timestamp::now());
    }

    /// Save what one Events API payload routes to, before it's acknowledged. Answers whom to tell what (someone
    /// turned away, someone over the hourly limit): that's done after the envelope is acknowledged (Slack wants it
    /// within 3 s).
    pub async fn take(&self, payload: &Value) -> Option<(String, String, String, Away)> {
        let ev = &payload["event"];
        let me = self.me.lock().await.clone();
        let mut r = {
            let mut threads = self.threads.lock().await;
            let before = threads.clone();
            let r = route::route_with(&self.cfg, &self.convs, &me, ev, &mut threads, Timestamp::now().as_millisecond());
            if *threads != before {
                save_threads(&self.dir, &threads);
            }
            r
        };
        self.health.lock().await.received += 1;
        let mut flooded = None;
        let mut kept = vec![];
        for i in r.items.drain(..) {
            if matches!(i.target, Target::Session { .. }) && !self.within_limit(&i.message).await {
                let conv = i.message["channel"].as_str().unwrap_or_default().to_string();
                let ts = i.message["ts"].as_str().unwrap_or_default();
                let thread = i.message["thread_ts"].as_str().unwrap_or(ts).to_string();
                let user = i.message["user"].as_str().unwrap_or_default().to_string();
                flooded = Some((conv, thread, user, Away::TooMany));
                continue;
            }
            kept.push(i);
        }
        self.save(kept, r.seen).await;
        flooded.or(r.turned_away.map(|(c, t, u)| (c, t, u, Away::NotAdmitted)))
    }

    /// Whether this message's sender is still under the hourly limit of messages to sessions; counts it when so.
    pub(crate) async fn within_limit(&self, m: &Value) -> bool {
        let user = m["user"].as_str().unwrap_or_default().to_string();
        let mut recent = self.recent_sends.lock().await;
        if recent.len() > NAMES_MAX {
            recent.retain(|_, v| v.iter().any(|t| t.elapsed() < Duration::from_secs(3600)));
        }
        let times = recent.entry(user).or_default();
        times.retain(|t| t.elapsed() < Duration::from_secs(3600));
        if times.len() >= SENDS_PER_USER_HOUR {
            return false;
        }
        times.push(Instant::now());
        true
    }

    async fn save(&self, items: Vec<Item>, seen: Option<(String, String)>) {
        let mut events = vec![];
        let mut sends = vec![];
        {
            let mut p = self.position.lock().await;
            for i in items {
                match i.target {
                    Target::Channel { .. } => events.push(i),
                    Target::Session { .. } => {
                        if p.first_send(&format!("{}:{:?}", i.key, i.target)) {
                            sends.push(i);
                        }
                    }
                }
            }
            if let Some((conv, ts)) = seen {
                p.saw(&conv, &ts);
            }
            // The queues are saved before the position: a crash between them reads a message twice, never loses it.
            if !events.is_empty() {
                self.events.lock().await.push(events);
                self.events_ready.notify_one();
            }
            if !sends.is_empty() {
                self.sends.lock().await.push(sends);
                self.sends_ready.notify_one();
            }
            p.save(&self.dir);
        }
    }

    /// Tell someone, once an hour at most, that their message didn't reach an agent.
    pub async fn turn_away(&self, conv: &str, thread: &str, user: &str, why: Away) {
        self.health.lock().await.turned_away += 1;
        {
            let mut t = self.turned_away.lock().await;
            if t.len() > NAMES_MAX {
                t.retain(|_, at| at.elapsed() < TURN_AWAY_EVERY);
            }
            let key = format!("{why:?}:{user}");
            if t.get(&key).is_some_and(|at| at.elapsed() < TURN_AWAY_EVERY) {
                return;
            }
            t.insert(key, Instant::now());
        }
        let text = match why {
            Away::NotAdmitted => {
                "I only take requests from people who are set up in Fleetlayer, so this didn't reach an agent. \
                 Ask whoever runs Fleetlayer here to add you."
            }
            Away::TooMany => {
                "You've sent me a lot of requests in the last hour, so this one didn't reach an agent. Try again later."
            }
        };
        self.reply(conv, thread, text).await;
    }

    async fn reply(&self, conv: &str, thread: &str, text: &str) {
        let Ok(bot) = self.bot_token().await else { return };
        if let Err(e) = self.api.post_message(&bot, conv, text, Some(thread)).await {
            tracing::warn!(error = %e, conv, "answering in a thread");
        }
    }

    /// Fill the gap after the connection was down: each configured channel's messages since its newest one seen. A
    /// channel never seen starts from now.
    pub async fn backfill(&self) {
        let Ok(bot) = self.bot_token().await else { return };
        let me = self.me.lock().await.clone();
        let now = format!("{}.000000", Timestamp::now().as_second());
        for c in &self.convs {
            let oldest = self.position.lock().await.newest.get(&c.id).cloned();
            let Some(oldest) = oldest else {
                self.position.lock().await.saw(&c.id, &now);
                continue;
            };
            let mut messages: Vec<Value> = vec![];
            let mut cursor: Option<String> = None;
            loop {
                match self.api.history(&bot, &c.id, 200, Some(&oldest), cursor.as_deref()).await {
                    Ok(v) => {
                        messages.extend(v["messages"].as_array().cloned().unwrap_or_default());
                        cursor = v["response_metadata"]["next_cursor"]
                            .as_str()
                            .filter(|s| !s.is_empty())
                            .map(str::to_string);
                        if cursor.is_none() || messages.len() >= BACKFILL_MAX {
                            break;
                        }
                    }
                    Err(e) => {
                        tracing::warn!(conv = %c.id, error = %e, "reading back a channel's history");
                        break;
                    }
                }
            }
            if messages.is_empty() {
                continue;
            }
            // Newest first from Slack; oldest first into the queues.
            messages.reverse();
            let newest = messages
                .iter()
                .filter_map(|m| m["ts"].as_str())
                .max_by(|a, b| crate::store::ts_cmp(a, b))
                .map(str::to_string);
            let items = route::backfill(&self.cfg, c, &me, &messages);
            self.health.lock().await.backfilled += items.len() as u64;
            tracing::info!(conv = %c.id, messages = messages.len(), items = items.len(), "read back after a gap");
            self.save(items, newest.map(|ts| (c.id.clone(), ts))).await;
        }
        self.position.lock().await.save(&self.dir);
    }
}

/// Read the tokens, check them, then hold the Socket Mode connection until the plugin stops.
pub async fn run(shared: Arc<Shared>) {
    loop {
        match shared.read_tokens() {
            Ok(t) => {
                *shared.tokens.lock().await = Some(t);
                shared.health.lock().await.token_error = None;
                break;
            }
            Err(e) => {
                tracing::error!(error = %e, "reading the Slack tokens");
                shared.health.lock().await.token_error = Some(format!("can't read a Slack token: {e}"));
                tokio::time::sleep(Duration::from_secs(60)).await;
            }
        }
    }
    // Socket Mode opens only once the bot knows who it is: before that it couldn't tell its own messages apart, and
    // an agent answering in a channel it hears would hear itself.
    loop {
        shared.check_once().await;
        if !shared.me.lock().await.user.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_secs(30)).await;
    }
    {
        let shared = shared.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(CHECK_EVERY).await;
                shared.check_once().await;
            }
        });
    }
    let mut backoff = Duration::from_secs(2);
    loop {
        let started = Instant::now();
        let error = connect_once(&shared).await.err();
        if let Some(e) = &error {
            tracing::warn!(error = %e, "the Socket Mode connection ended");
        }
        shared.set_connected(false, error).await;
        if started.elapsed() > Duration::from_secs(60) {
            backoff = Duration::from_secs(2);
        }
        tokio::time::sleep(backoff).await;
        backoff = (backoff * 2).min(Duration::from_secs(60));
    }
}

/// One Socket Mode connection, from `apps.connections.open` until it closes, goes quiet, or Slack asks for a new one.
async fn connect_once(shared: &Arc<Shared>) -> Result<(), String> {
    let app = shared.tokens.lock().await.as_ref().map(|t| t.1.clone()).ok_or("no app token")?;
    let url = shared
        .api
        .connections_open(&app)
        .await
        .map_err(|e: ApiError| if e.is_auth() { format!("{e} (the app-level token)") } else { e.message })?;
    let (ws, _) =
        tokio_tungstenite::connect_async(url.as_str()).await.map_err(|e| format!("connecting to Slack: {e}"))?;
    let (mut tx, mut rx) = ws.split();
    let mut ping = tokio::time::interval(PING_EVERY);
    ping.tick().await;
    let mut heard = Instant::now();
    loop {
        tokio::select! {
            frame = rx.next() => {
                heard = Instant::now();
                let text = match frame {
                    None => return Err("Slack closed the connection".into()),
                    Some(Err(e)) => return Err(format!("the connection failed: {e}")),
                    Some(Ok(Ws::Text(t))) => t.to_string(),
                    Some(Ok(Ws::Ping(p))) => {
                        let _ = tx.send(Ws::Pong(p)).await;
                        continue;
                    }
                    Some(Ok(Ws::Close(_))) => return Err("Slack closed the connection".into()),
                    Some(Ok(_)) => continue,
                };
                let Ok(env) = serde_json::from_str::<Value>(&text) else {
                    tracing::warn!("a frame from Slack that isn't JSON");
                    continue;
                };
                match env["type"].as_str().unwrap_or_default() {
                    "hello" => {
                        tracing::info!("Socket Mode connected");
                        shared.set_connected(true, None).await;
                        let shared = shared.clone();
                        tokio::spawn(async move { shared.backfill().await });
                    }
                    // Slack asks for a new connection (every few hours, or before its servers restart).
                    "disconnect" => {
                        let why = env["reason"].as_str().unwrap_or("no reason").to_string();
                        tracing::info!(reason = %why, "Slack asked for a new connection");
                        let _ = tx.close().await;
                        return Ok(());
                    }
                    kind => {
                        if kind == "events_api"
                            && let Some((conv, thread, user, why)) = shared.take(&env["payload"]).await
                        {
                            let shared = shared.clone();
                            tokio::spawn(async move { shared.turn_away(&conv, &thread, &user, why).await });
                        }
                        // Interactivity and slash commands aren't used yet: acknowledged so Slack doesn't retry.
                        if let Some(id) = env["envelope_id"].as_str() {
                            let ack = json!({"envelope_id": id}).to_string();
                            if tx.send(Ws::Text(ack.into())).await.is_err() {
                                return Err("couldn't acknowledge an event".into());
                            }
                        }
                    }
                }
            }
            _ = ping.tick() => {
                if heard.elapsed() > SILENT {
                    return Err(format!("nothing heard from Slack for {}s", heard.elapsed().as_secs()));
                }
                if tx.send(Ws::Ping(Vec::new().into())).await.is_err() {
                    return Err("the connection failed".into());
                }
            }
        }
    }
}

/// Publish the events queue, oldest first, until the plugin stops.
pub async fn publish_loop<F, Fut>(shared: Arc<Shared>, publish: F)
where
    F: Fn(fleetlayer_protocol::ext::Event) -> Fut,
    Fut: std::future::Future<Output = Result<Value, fleetlayer_protocol::rpc::RpcError>>,
{
    use fleetlayer_protocol::rpc::code;
    let mut backoff = Duration::from_secs(2);
    loop {
        let next = shared.events.lock().await.first().cloned();
        let Some(item) = next else {
            backoff = Duration::from_secs(2);
            let _ = tokio::time::timeout(Duration::from_secs(30), shared.events_ready.notified()).await;
            continue;
        };
        let Target::Channel { channel } = &item.target else {
            shared.events.lock().await.pop();
            continue;
        };
        let conv_id = item.message["channel"].as_str().unwrap_or_default();
        let Some(conv) = route::conversation(&shared.convs, conv_id) else {
            // Its channel left the config since it was saved.
            shared.events.lock().await.pop();
            continue;
        };
        shared.learn_names(&item.message).await;
        let event = {
            let names = shared.names.lock().await;
            render::event(conv, channel, &item.message, &names, &shared.people, shared.tool.as_deref())
        };
        match publish(event).await {
            Ok(r) => {
                tracing::info!(channel, key = %item.key, duplicate = r["duplicate"].as_bool() == Some(true), "published");
                shared.events.lock().await.pop();
                shared.health.lock().await.published += 1;
                backoff = Duration::from_secs(2);
            }
            Err(e) if e.code == code::INVALID_PARAMS => {
                tracing::error!(error = %e.message, key = %item.key, "the node refused an event as malformed; dropping it");
                shared.events.lock().await.pop();
            }
            Err(e) => {
                tracing::info!(error = %e.message, "an event wasn't published yet");
                shared.events.lock().await.note(&e.message);
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(Duration::from_secs(60));
            }
        }
    }
}

/// The policy's answer about one message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum May {
    Yes,
    No(String),
    /// An `ask:` rule: the person is asked; the sender tries again once it's approved.
    Asked,
}

/// What the sends loop needs from the node: the policy's answer, and the message itself.
#[async_trait::async_trait]
pub trait Node: Send + Sync {
    /// May `person:<handle>` message `service:slack/<route>` in `tenant`?
    async fn may(&self, tenant: &str, person: &str, route: &str) -> Result<May, fleetlayer_protocol::rpc::RpcError>;
    async fn send(&self, to: &str, text: &str) -> Result<(), fleetlayer_protocol::rpc::RpcError>;
}

/// Send the sends queue to its sessions, oldest first, until the plugin stops.
pub async fn send_loop(shared: Arc<Shared>, node: Arc<dyn Node>) {
    use fleetlayer_protocol::rpc::code;
    let mut backoff = Duration::from_secs(2);
    loop {
        let next = shared.sends.lock().await.first().cloned();
        let Some(item) = next else {
            backoff = Duration::from_secs(2);
            let _ = tokio::time::timeout(Duration::from_secs(30), shared.sends_ready.notified()).await;
            continue;
        };
        let Target::Session { session, route } = &item.target else {
            shared.sends.lock().await.pop();
            continue;
        };
        let m = &item.message;
        let conv = m["channel"].as_str().unwrap_or_default().to_string();
        let ts = m["ts"].as_str().unwrap_or_default();
        let thread = m["thread_ts"].as_str().unwrap_or(ts).to_string();
        let user = m["user"].as_str().unwrap_or_default();
        // Asked each time it's tried, so a rule changed meanwhile applies.
        if let (Some(tenant), Some(person)) = (&shared.cfg.tenant, shared.people.get(user)) {
            match node.may(tenant, person, route).await {
                Ok(May::Yes) => {}
                Ok(May::Asked) => {
                    tracing::info!(person, route, "a Slack message to a session waits for approval");
                    shared.sends.lock().await.pop();
                    shared.health.lock().await.refused += 1;
                    shared
                        .reply(&conv, &thread, "This needs approval in Fleetlayer first. Ask again once it's approved.")
                        .await;
                    continue;
                }
                Ok(May::No(why)) => {
                    tracing::info!(person, route, why, "the policy refused a Slack message to a session");
                    shared.sends.lock().await.pop();
                    shared.health.lock().await.refused += 1;
                    shared
                        .reply(
                            &conv,
                            &thread,
                            "Fleetlayer's access policy doesn't let you ask this agent, so this didn't reach it.",
                        )
                        .await;
                    continue;
                }
                Err(e) => {
                    shared.sends.lock().await.note(&format!("the policy couldn't be asked: {}", e.message));
                    tokio::time::sleep(backoff).await;
                    backoff = (backoff * 2).min(Duration::from_secs(60));
                    continue;
                }
            }
        }
        shared.learn_names(m).await;
        let text = {
            let names = shared.names.lock().await;
            let note = match shared.convs.iter().find(|c| c.id == conv) {
                Some(c) => c.note.as_deref(),
                None => shared.cfg.dms.as_ref().and_then(|d| d.note.as_deref()),
            };
            render::session_text(m, &names, &shared.people, shared.tool.as_deref(), note.map(str::trim))
        };
        match node.send(session, &text).await {
            Ok(()) => {
                tracing::info!(session, key = %item.key, "sent to a session");
                shared.sends.lock().await.pop();
                shared.health.lock().await.sent += 1;
                backoff = Duration::from_secs(2);
                // Only a DM that got through may be answered by the tool.
                if route == "dm" && conv.starts_with('D') {
                    let mut p = shared.position.lock().await;
                    p.add_dm(&conv);
                    p.save(&shared.dir);
                }
                if let Ok(bot) = shared.bot_token().await {
                    let body = json!({"channel": conv, "timestamp": ts, "name": "eyes"});
                    if let Err(e) = shared.api.post(&bot, "reactions.add", &body).await {
                        tracing::info!(error = %e, "reacting to a message that reached its session");
                    }
                }
            }
            Err(e) if e.code == code::REFUSED => {
                tracing::info!(session, error = %e.message, "the control plane refused a Slack message to a session");
                shared.sends.lock().await.pop();
                shared.health.lock().await.refused += 1;
                shared.reply(&conv, &thread, "Fleetlayer's access policy doesn't let this reach its agent.").await;
            }
            Err(e) => {
                let waited = Timestamp::now().duration_since(item.since).as_secs();
                if waited > SEND_GIVE_UP.as_secs() as i64 {
                    tracing::warn!(session, error = %e.message, "giving up on a Slack message to a session");
                    shared.sends.lock().await.pop();
                    shared.health.lock().await.given_up += 1;
                    // The thread may hold strangers: the session's name and the node's error stay in the log.
                    let text = format!(
                        "This didn't reach its agent within {} minutes. Ask again later.",
                        SEND_GIVE_UP.as_secs() / 60
                    );
                    shared.reply(&conv, &thread, &text).await;
                    continue;
                }
                shared.sends.lock().await.note(&e.message);
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(Duration::from_secs(120));
            }
        }
    }
}

/// The conversation an agent names, by its ID only (a name can be changed by anyone in Slack, and a policy rule on
/// `tool:slack/post/<channel>` must see the one name it can trust), and whether posting there is allowed: a
/// configured channel, or a DM conversation whose message reached a session while `dms:` is on.
pub async fn find(shared: &Shared, id: &str) -> Result<(String, bool), String> {
    if let Some(c) = shared.convs.iter().find(|c| c.id == id) {
        return Ok((c.id.clone(), c.post));
    }
    if shared.cfg.dms.is_some() && id.starts_with('D') && shared.position.lock().await.dms.contains(id) {
        return Ok((id.to_string(), true));
    }
    let names = shared.names.lock().await;
    let known: Vec<String> = shared
        .convs
        .iter()
        .map(|c| match names.conversations.get(&c.id) {
            Some(n) => format!("{} (#{n})", c.id),
            None => c.id.clone(),
        })
        .collect();
    Err(format!(
        "there's no Slack conversation {id:?} here: give its ID, from the event or message (the channels are {})",
        known.join(", ")
    ))
}

/// An agent's text with Slack's broadcast mentions (`<!channel>`, `<!here>`, `<!everyone>`) made plain words, so
/// text an agent was talked into can't notify a whole channel.
pub fn no_broadcasts(text: &str) -> String {
    let re = regex::Regex::new(r"<!(channel|here|everyone)(\|[^>]*)?>").expect("a regex");
    re.replace_all(text, "@$1").into_owned()
}

impl Shared {
    /// Post `text` where an agent says, in a thread when `thread` is given. Answers the new message's `ts`.
    pub async fn post(&self, name: &str, text: &str, thread: Option<&str>) -> Result<Value, String> {
        let (id, post) = find(self, name).await?;
        if !post {
            return Err(format!("posting to {name} is turned off (post: false in node.yaml)"));
        }
        if text.trim().is_empty() {
            return Err("say something: the text is empty".into());
        }
        if text.len() > MAX_POST {
            return Err(format!("the text is over {} KB", MAX_POST / 1024));
        }
        if let Some(t) = thread
            && !render::ts_ok(t)
        {
            return Err(format!("thread must be a message's ts (1700000000.000100), not {t:?}"));
        }
        let bot = self.bot_token().await?;
        let v = self.api.post_message(&bot, &id, &no_broadcasts(text), thread).await.map_err(|e| e.message)?;
        let ts = v["ts"].as_str().unwrap_or_default().to_string();
        let link = self.names.lock().await.link(&id, &ts, thread);
        Ok(json!({"channel": id, "ts": ts, "link": link}))
    }

    async fn rendered(&self, conv: &str, messages: &[Value]) -> Vec<Value> {
        for m in messages {
            self.learn_names(m).await;
        }
        let names = self.names.lock().await;
        messages
            .iter()
            .map(|m| {
                let ts = m["ts"].as_str().unwrap_or_default();
                let mut v = json!({
                    "ts": ts,
                    "sender": m["user"].as_str().or(m["bot_id"].as_str()),
                    "senderName": render::sender_name(m, &names),
                    "text": render::clip(&render::message_text(m, &names), render::MAX_TEXT),
                });
                if let Some(t) = m["thread_ts"].as_str().filter(|t| *t != ts) {
                    v["threadTs"] = json!(t);
                }
                if let Some(n) = m["reply_count"].as_u64() {
                    v["replies"] = json!(n);
                }
                if let Some(p) = m["user"].as_str().and_then(|u| self.people.get(u)) {
                    v["person"] = json!(format!("person:{p}"));
                }
                if let Some(l) = names.link(conv, ts, m["thread_ts"].as_str()) {
                    v["link"] = json!(l);
                }
                v
            })
            .collect()
    }

    /// A conversation's latest top-level messages, oldest first.
    pub async fn history(&self, name: &str, limit: u32) -> Result<Vec<Value>, String> {
        let (id, _) = find(self, name).await?;
        let bot = self.bot_token().await?;
        let v = self.api.history(&bot, &id, limit, None, None).await.map_err(|e| e.message)?;
        let mut messages = v["messages"].as_array().cloned().unwrap_or_default();
        messages.reverse();
        Ok(self.rendered(&id, &messages).await)
    }

    /// A thread, oldest first: its first message, then the replies.
    pub async fn thread(&self, name: &str, ts: &str, limit: u32) -> Result<Vec<Value>, String> {
        let (id, _) = find(self, name).await?;
        let bot = self.bot_token().await?;
        let v = self.api.replies(&bot, &id, ts, limit).await.map_err(|e| e.message)?;
        let messages = v["messages"].as_array().cloned().unwrap_or_default();
        Ok(self.rendered(&id, &messages).await)
    }

    /// The configured conversations, for the tool.
    pub async fn list(&self) -> Vec<Value> {
        let names = self.names.lock().await;
        let h = self.health.lock().await;
        self.convs
            .iter()
            .map(|c| {
                let name = names.conversations.get(&c.id);
                let label = match name {
                    Some(n) => format!("#{n} {}", c.id),
                    None => c.id.clone(),
                };
                json!({
                    "id": c.id,
                    "name": name,
                    "channel": c.channel,
                    "session": c.session,
                    "post": c.post,
                    "member": h.members.get(&label).map(|s| s == "member"),
                    "routes": c.routes.iter().map(|r| json!({"match": r.pattern.as_str(), "sender": r.sender, "subject": r.subject})).collect::<Vec<_>>(),
                })
            })
            .collect()
    }
}
