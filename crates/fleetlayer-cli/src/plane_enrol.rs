//! `fleetlayer plane chain add-device` and `join`: adding a device to your chain with a typed code
//! (`docs/device-chains.md`, "Add a device"; `fleetlayer_plane::enrol`). `add-device` runs on a device already on your
//! chain (E) and prints a code; `join` runs on the new device (N) with that code. The plane only relays their messages:
//! you type N's numbers on E, then E's confirmation on N, and E signs the link that adds N, which N proves.
//!
//! What the plane or the other side sends is shown only as this side's own words for it ([`ending`]) or after
//! [`chain::shown_safely`], and any failure ends the enrolment at the plane, so the other side stops waiting.

use std::time::Duration;

use fleetlayer_plane::enrol::{self as en, Ended, Existing, Message, New, Target};

use super::*;
use crate::plane_root::{DeviceKeys, base_url, check_pin, new_passphrase, pin_for, place, private_dir, write_pins};

/// How long one wait for the other device's message may take: the control plane answers within 30 s.
const WAIT: Duration = Duration::from_secs(45);
/// How often, and how far apart, the new device looks for its link on the chain after proving it.
const JOIN_TRIES: u32 = 5;
const JOIN_EVERY: Duration = Duration::from_secs(3);

/// What a second device using the code means, as the control plane's relay says it.
const RACED: &str = "someone else used this code: start again from add-device on the device that's already on the \
                     chain, and type the new code only on the device you're adding";

/// Text from the control plane or the other device, if it's safe to show and short; else nothing.
fn shown(text: &str, most: usize) -> Option<&str> {
    (text.chars().count() <= most && chain::shown_safely(text) && !text.chars().any(char::is_control)).then_some(text)
}

/// Why an enrolment ended, in this side's words for the codes it knows.
pub fn ending(code: &str, reason: &str) -> String {
    match code {
        "m.mismatched_sas" => en::MISMATCH.into(),
        "fleetlayer.mismatched_confirmation" => en::CONFIRMATION_MISMATCH.into(),
        "fleetlayer.raced" => RACED.into(),
        "fleetlayer.expired" => "the enrolment lapsed after ten minutes: start again".into(),
        "fleetlayer.ended" => "the other device ended the enrolment: start again".into(),
        _ => {
            let code = if code.bytes().all(|b| b.is_ascii_lowercase() || b == b'.' || b == b'_') { code } else { "?" };
            match shown(reason, 300) {
                Some(r) => format!("the other device ended the enrolment ({code}): {r}"),
                None => format!("the other device ended the enrolment ({code}): start again"),
            }
        }
    }
}

/// One enrolment at the control plane, as one side: its ID, this side's token, and the last message read.
struct Relay<'a> {
    client: &'a reqwest::Client,
    base: String,
    id: String,
    token: String,
    after: i64,
}

impl Relay<'_> {
    fn url(&self) -> String {
        format!("{}/v1/chains/enrolments/{}", self.base, self.id)
    }

    async fn send(&self, m: &Message) -> anyhow::Result<()> {
        match self.post(m).await {
            Sent::Taken(_) => Ok(()),
            Sent::Refused(e) | Sent::Unknown(e) => Err(e),
        }
    }

    async fn post(&self, m: &Message) -> Sent {
        let body = serde_json::to_string(m).unwrap_or_default();
        post(self.client, &format!("{}/messages", self.url()), Some(&self.token), None, body).await
    }

    /// The other side's next message. Its ending, if it ended, as an error in this side's words.
    async fn next(&mut self) -> anyhow::Result<Message> {
        match self.next_or_end().await? {
            Ok(m) => Ok(m),
            Err((_, why)) => bail!("{why}"),
        }
    }

    /// The other side's next message, or how the enrolment ended: `(outcome, why)`.
    async fn next_or_end(&mut self) -> anyhow::Result<Result<Message, (String, String)>> {
        loop {
            let url = format!("{}/messages?after={}", self.url(), self.after);
            let r = self
                .client
                .get(&url)
                .bearer_auth(&self.token)
                .timeout(WAIT)
                .send()
                .await
                .with_context(|| url.clone())?;
            let status = r.status();
            let v: Value = r.json().await.with_context(|| url.clone())?;
            if !status.is_success() {
                bail!("{url}: {}", status.as_u16());
            }
            if let Some(first) = v["messages"].as_array().and_then(|m| m.first()) {
                self.after = first["seq"].as_i64().unwrap_or(self.after);
                return Ok(Ok(serde_json::from_value(first["message"].clone()).context("the other device's message")?));
            }
            if let Some(e) = v["ended"].as_object() {
                let text = |k: &str| e.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
                return Ok(Err((text("outcome"), ending(&text("code"), &text("reason")))));
            }
        }
    }

    /// Tell the other side why this side ended, and give the reason as the error.
    async fn fail(&self, e: Ended, transaction_id: &str) -> anyhow::Error {
        let _ = self.send(&e.cancel(transaction_id)).await;
        anyhow!("{}", e.reason)
    }

    /// End it at the control plane; its messages go.
    async fn end(&self) {
        let _ = self.client.delete(self.url()).bearer_auth(&self.token).send().await;
    }
}

/// Three numbers as typed: 1000 to 9191 each, apart by spaces, dashes or commas.
pub fn read_numbers(typed: &str) -> Option<[u16; 3]> {
    let n: Vec<u16> = typed
        .split(|c: char| c.is_whitespace() || c == '-' || c == ',')
        .filter(|s| !s.is_empty())
        .map(str::parse)
        .collect::<Result<_, _>>()
        .ok()?;
    let n: [u16; 3] = n.try_into().ok()?;
    n.iter().all(|x| (1000..=9191).contains(x)).then_some(n)
}

fn yes(answer: &str) -> bool {
    matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}

/// `add-device`, on a device already on your chain.
pub(super) async fn add_device(
    dir: &Path,
    client: &reqwest::Client,
    url: &str,
    passphrase: Option<&str>,
    all: &mut BTreeMap<String, ChainPins>,
    json_out: bool,
) -> anyhow::Result<()> {
    let c = context(dir, client, url, passphrase).await?;
    let roots = c.roots()?;
    let pins = all.entry(c.plane.clone()).or_default();
    let (mine, me) = own_chain(pins, &c.plane)?;
    let owner = Owner::Person { id: me.clone() };
    let admin = admin_of(&c.keys)?;
    let (token, _) = sign_in(client, &c, &mine, "command line").await?;
    let head = own_head(client, &c, &token, &mine, &roots, &owner, pins).await?;
    if head.device(&admin.kid).is_none() {
        bail!("this device ({}) isn't on your chain {mine}", admin.kid);
    }
    write_chain_pins(dir, all)?;
    let v = match post(client, &format!("{}/v1/chains/enrolments", c.base), Some(&token), None, "{}".into()).await {
        Sent::Taken(v) => v,
        Sent::Refused(e) | Sent::Unknown(e) => return Err(e),
    };
    let (id, code) = (v["id"].as_str().unwrap_or_default(), v["code"].as_str().unwrap_or_default());
    if json_out {
        println!("{}", json!({"id": id, "code": code, "root": c.root.root, "expires": v["expires"]}));
    }
    eprintln!(
        "On the new device, run:\n\n  fleetlayer plane chain join --url {url} --root {}\n\nand type this code when it \
         asks: {code}\n\nThe code works once, for ten minutes. Type it only on the device you're adding.",
        c.root.root
    );
    let mut relay = Relay { client, base: c.base.clone(), id: id.to_string(), token: token.clone(), after: 0 };
    let e = E { c: &c, roots: &roots, mine: &mine, me: &me, owner: &owner, token: &token };
    let added = e.run(&mut relay, all).await;
    // Whatever happened, the enrolment ends, so the new device stops waiting.
    relay.end().await;
    let d = added?;
    write_chain_pins(dir, all)?;
    if json_out {
        println!("{}", json!({"chain": mine, "added": d.key.kid, "label": d.label}));
    } else {
        println!("Added {} ({}, {}) to your chain {mine}.", d.label, d.kind.name(), d.key.kid);
    }
    Ok(())
}

/// E's side, once the code is out.
struct E<'a> {
    c: &'a Plane,
    roots: &'a [root::State],
    mine: &'a str,
    me: &'a str,
    owner: &'a Owner,
    token: &'a str,
}

impl E<'_> {
    /// The protocol, to the link on the chain: the device it added.
    async fn run(&self, relay: &mut Relay<'_>, all: &mut BTreeMap<String, ChainPins>) -> anyhow::Result<Device> {
        let (c, me) = (self.c, self.me);
        let start = match relay.next().await? {
            Message::Start(s) => s,
            _ => bail!("the new device didn't start: start again"),
        };
        let txn = start.transaction_id.clone();
        let (mut e, accept) = match Existing::started(me, admin_of(&c.keys)?, &start) {
            Ok(x) => x,
            Err(err) => return Err(relay.fail(err, &txn).await),
        };
        let d = e.asks().clone();
        if !yes(&ask(&format!("Add {} ({}) to your chain ({me})? [y/N] ", d.label, d.kind.name()), false)?) {
            bail!("not added: nothing was signed");
        }
        relay.send(&accept).await?;
        let reply = match relay.next().await? {
            Message::Key(k) => e.their_key(&k),
            _ => Err(e.wrong_message()),
        };
        match reply {
            Ok(m) => relay.send(&m).await?,
            Err(err) => return Err(relay.fail(err, &txn).await),
        }
        let typed = loop {
            match read_numbers(&ask("Type the three numbers the new device shows: ", false)?) {
                Some(n) => break n,
                None => eprintln!("That's three numbers from 1000 to 9191, like 1234 5678 9012."),
            }
        };
        let confirmation = match e.typed(typed) {
            Ok(c) => c,
            Err(err) => return Err(relay.fail(err, &txn).await),
        };
        eprintln!("Numbers match. Type this on the new device: {}", en::show_confirmation(confirmation));
        let reply = match relay.next().await? {
            Message::Mac(m) => e.their_macs(&m),
            _ => Err(e.wrong_message()),
        };
        match reply {
            Ok(m) => relay.send(&m).await?,
            Err(err) => return Err(relay.fail(err, &txn).await),
        }
        // The chain as it is now: it may have moved while the person typed.
        let pins = all.entry(c.plane.clone()).or_default();
        let head = own_head(relay.client, c, self.token, self.mine, self.roots, self.owner, pins).await?;
        match e.link(&head, now()) {
            Ok(m) => relay.send(&m).await?,
            Err(err) => return Err(relay.fail(err, &txn).await),
        }
        let signer = |b: &[u8]| Some(c.keys.sign.sign_raw(b).to_vec());
        let link = match relay.next().await? {
            Message::Proof(p) => e.proved(&p, &signer),
            _ => Err(e.wrong_message()),
        };
        let link = match link {
            Ok(l) => l,
            Err(err) => return Err(relay.fail(err, &txn).await),
        };
        match post(relay.client, &format!("{}/v1/chains", c.base), None, None, json!({"link": link}).to_string()).await
        {
            Sent::Taken(_) => {}
            Sent::Refused(err) | Sent::Unknown(err) => {
                return Err(err.context("the control plane didn't take the link: start again"));
            }
        }
        // Believe it once the chain shows it.
        let pins = all.entry(c.plane.clone()).or_default();
        let after = own_head(relay.client, c, self.token, self.mine, self.roots, self.owner, pins).await?;
        if after.device(&d.key.kid).is_none() {
            bail!("the control plane answered as if it took the link, but {} isn't on chain {}", d.key.kid, self.mine);
        }
        Ok(d)
    }
}

/// Your own chain as the control plane serves it now, checked.
async fn own_head(
    client: &reqwest::Client,
    c: &Plane,
    token: &str,
    mine: &str,
    roots: &[root::State],
    owner: &Owner,
    pins: &mut ChainPins,
) -> anyhow::Result<chain::State> {
    let links = fetch_links(client, &c.base, token, &format!("/{mine}")).await?;
    let s = checked(&links, roots, owner, pins, now())?;
    if s.chain != mine {
        bail!("the control plane served chain {}, not this device's own chain {mine}: don't act on it", s.chain);
    }
    Ok(s)
}

/// What `join` is given.
pub(super) struct Join {
    pub url: String,
    pub root: String,
    pub code: Option<String>,
    pub label: String,
}

/// `join`, on the new device.
pub(super) async fn join(
    dir: &Path,
    client: &reqwest::Client,
    j: Join,
    passphrase: Option<&str>,
    all: &mut BTreeMap<String, ChainPins>,
    json_out: bool,
) -> anyhow::Result<()> {
    let base = base_url(&j.url)?;
    let root_pins = read_pins(dir)?;
    let (plane, versions, root, _) = fetch_for(client, &base, &root_pins, Some(&j.root), false, None).await?;
    check_pin(root_pins.get(&plane), &versions, &root)?;
    let key_path = device_path(dir, &plane);
    if key_path.exists() {
        bail!(
            "this device has a key for control plane {plane} already ({}): it joins one chain \
            there",
            key_path.display()
        );
    }
    let roots = chain::root_states(&versions, Some(&root.root), now()).map_err(|e| anyhow!(e))?;
    // Everything that can stop here is asked and checked before the code is used: it works once.
    let keys = DeviceKeys::generate()?;
    let admin = admin_of(&keys)?;
    let device = Device { key: admin.clone(), kind: Kind::Cli, label: j.label.clone(), login: None };
    en::device_ok(&device).map_err(|e| anyhow!("{}", e.reason))?;
    let code = match j.code {
        Some(c) => c,
        None => ask("The code from add-device: ", false)?,
    };
    let passphrase = new_passphrase(passphrase)?;
    let body = json!({"code": code.trim()}).to_string();
    let v = match post(client, &format!("{base}/v1/chains/enrolments/join"), None, None, body).await {
        Sent::Taken(v) => v,
        Sent::Refused(e) | Sent::Unknown(e) => return Err(e),
    };
    let field = |k: &str| v[k].as_str().unwrap_or_default().to_string();
    let mut relay = Relay { client, base: base.clone(), id: field("id"), token: field("token"), after: 0 };
    let person = field("person");
    let handle = v["handle"].as_str().filter(|h| shown(h, 64).is_some() && !h.contains(char::is_whitespace));
    if !chain::is_person(&person) || (v["handle"].is_string() && handle.is_none()) {
        relay.end().await;
        bail!("the control plane named a person or handle that can't be shown: not joined, and nothing was sent");
    }
    let who = handle.map_or_else(|| person.clone(), |h| format!("{h} ({person})"));
    let n = N { base: &base, plane: &plane, versions: &versions, root: &root, roots: &roots, label: &j.label };
    let target = Target { plane: plane.clone(), root: root.root.clone(), person: person.clone() };
    let joining = Joining { who: &who, target, device, keys, passphrase: &passphrase, key_path: &key_path };
    let joined = n.run(&mut relay, joining).await;
    relay.end().await;
    let joined = joined?;
    let pins = all.entry(plane.clone()).or_default();
    pins.mine = Some(joined.state.chain.clone());
    pins.person = Some(person.clone());
    pins.seen.insert(joined.state.chain.clone(), Seen { seq: joined.state.seq, hash: joined.state.hash.clone() });
    write_chain_pins(dir, all)?;
    write_pins(dir, &place(root_pins, &base, &plane, pin_for(&root, &base, None), false))?;
    if json_out {
        println!(
            "{}",
            json!({"chain": joined.state.chain, "person": person, "kid": admin.kid, "addedBy": joined.added_by})
        );
    } else {
        let by = shown(&joined.added_by, 64).unwrap_or("a device on the chain");
        println!(
            "Joined {who}'s chain {}, added by {by}. This device ({}) signs in with its own key.",
            joined.state.chain, admin.kid
        );
    }
    Ok(())
}

/// N's side: the control plane it pinned, once it holds the enrolment.
struct N<'a> {
    base: &'a str,
    plane: &'a str,
    versions: &'a [Version],
    root: &'a root::State,
    roots: &'a [root::State],
    label: &'a str,
}

/// What N joins with: whose chain (as shown), the target, its device and keys, and where its key goes.
struct Joining<'a> {
    who: &'a str,
    target: Target,
    device: Device,
    keys: DeviceKeys,
    passphrase: &'a crate::plane_root::Secret,
    key_path: &'a Path,
}

/// Whether the new device is on the chain, as far as it can tell.
enum OnChain {
    Yes(Box<en::Joined>),
    /// The chain was read and lacks the link, or the control plane refused this device's key.
    No(String),
    /// It couldn't tell: the control plane didn't answer.
    Unsure(anyhow::Error),
}

impl N<'_> {
    async fn run(&self, relay: &mut Relay<'_>, j: Joining<'_>) -> anyhow::Result<en::Joined> {
        if !yes(&ask(&format!("Join {}'s device chain on control plane {}? [y/N] ", j.who, self.plane), false)?) {
            bail!("not joined: nothing was sent");
        }
        let (mut n, start) = New::start(j.target, j.device).map_err(|e| anyhow!("{}", e.reason))?;
        let txn = n.transaction_id().to_string();
        relay.send(&start).await?;
        let reply = match relay.next().await? {
            Message::Accept(a) => n.accepted(&a),
            _ => Err(n.wrong_message()),
        };
        match reply {
            Ok(m) => relay.send(&m).await?,
            Err(err) => return Err(relay.fail(err, &txn).await),
        }
        let numbers = match relay.next().await? {
            Message::Key(k) => n.their_key(&k),
            _ => Err(n.wrong_message()),
        };
        let numbers = match numbers {
            Ok(x) => x,
            Err(err) => return Err(relay.fail(err, &txn).await),
        };
        eprintln!("Type these numbers on your other device: {} {} {}", numbers[0], numbers[1], numbers[2]);
        let confirmation = loop {
            let typed = ask(
                "Type the confirmation your other device shows (it shows one only if the numbers matched; leave it \
                 empty to stop): ",
                false,
            )?;
            if typed.trim().is_empty() {
                return Err(relay.fail(n.wrong_message(), &txn).await.context("stopped: nothing was added"));
            }
            match en::read_confirmation(&typed) {
                Some(c) => break c,
                None => eprintln!("That's six digits, like 123 456."),
            }
        };
        match n.confirmed(confirmation) {
            Ok(m) => relay.send(&m).await?,
            Err(err) => return Err(relay.fail(err, &txn).await),
        }
        let checked_macs = match relay.next().await? {
            Message::Mac(m) => n.their_macs(&m),
            _ => Err(n.wrong_message()),
        };
        if let Err(err) = checked_macs {
            return Err(relay.fail(err, &txn).await);
        }
        let to_prove = match relay.next().await? {
            Message::Link(t) => t,
            _ => return Err(relay.fail(n.wrong_message(), &txn).await),
        };
        // The key is kept before it proves anything, so a device the chain takes always has it.
        private_dir(j.key_path.parent().unwrap_or(Path::new(".")))?;
        create_private(j.key_path, &crate::plane_root::seal_device_key(&j.keys, j.passphrase)?)?;
        let proved = {
            let signer = |b: &[u8]| Some(j.keys.sign.sign_raw(b).to_vec());
            n.to_prove(&to_prove, &signer, None)
        };
        let proof = match proved {
            Ok(m) => m,
            Err(err) => {
                let _ = std::fs::remove_file(j.key_path);
                return Err(relay.fail(err, &txn).await);
            }
        };
        if let Sent::Refused(e) = relay.post(&proof).await {
            let _ = std::fs::remove_file(j.key_path);
            return Err(e.context("the control plane didn't pass on the proof: nothing was added"));
        }
        // What the relay says next doesn't decide it: the chain does. Wait for E to finish, then look.
        let _ = relay.next_or_end().await;
        let chain_id = to_prove.link.chain.clone().unwrap_or_default();
        let c = Plane {
            base: self.base.to_string(),
            plane: self.plane.to_string(),
            versions: self.versions.to_vec(),
            root: self.root.clone(),
            keys: j.keys,
        };
        let mut last = OnChain::Unsure(anyhow!("not looked yet"));
        for i in 0..JOIN_TRIES {
            if i > 0 {
                tokio::time::sleep(JOIN_EVERY).await;
            }
            last = self.on_chain(relay.client, &c, &chain_id, &n).await;
            if let OnChain::Yes(_) = last {
                break;
            }
        }
        match last {
            OnChain::Yes(joined) => Ok(*joined),
            OnChain::No(why) => {
                let _ = std::fs::remove_file(j.key_path);
                bail!("this device hasn't joined: {why}")
            }
            OnChain::Unsure(e) => Err(e.context(format!(
                "couldn't tell whether this device joined: its key is kept in {}. If your other device says it added \
                 it, run `fleetlayer plane chain show --url {}` here later; if not, delete that file and start again",
                j.key_path.display(),
                self.base
            ))),
        }
    }

    /// Sign in with this device's key on the chain, read the chain and look for the link it proved.
    async fn on_chain(&self, client: &reqwest::Client, c: &Plane, chain_id: &str, n: &New) -> OnChain {
        let kid = match admin_of(&c.keys) {
            Ok(a) => a.kid,
            Err(e) => return OnChain::Unsure(e),
        };
        // Only a plain refusal says the key isn't there: a rate limit, a timeout or a server error says nothing.
        let url = format!("{}/v1/chains/challenge", c.base);
        let body = json!({"chain": chain_id, "kid": kid}).to_string();
        let asked = client.post(&url).header("content-type", "application/json").body(body).send().await;
        match asked.map(|r| r.status().as_u16()) {
            Ok(s) if (200..300).contains(&s) => {}
            Ok(400 | 401 | 403 | 404) => {
                return OnChain::No("the control plane says this device's key isn't on that chain".into());
            }
            Ok(s) => return OnChain::Unsure(anyhow!("{url}: {s}")),
            Err(e) => return OnChain::Unsure(anyhow!("{url}: {e}")),
        }
        let token = match sign_in(client, c, chain_id, self.label).await {
            Ok((t, _)) => t,
            Err(e) => return OnChain::Unsure(e),
        };
        let links = match fetch_links(client, &c.base, &token, &format!("/{chain_id}")).await {
            Ok(l) => l,
            Err(e) => return OnChain::Unsure(e),
        };
        match n.joined(&links, self.roots, now()) {
            Ok(joined) => OnChain::Yes(Box::new(joined)),
            Err(e) => OnChain::No(e.reason),
        }
    }
}
