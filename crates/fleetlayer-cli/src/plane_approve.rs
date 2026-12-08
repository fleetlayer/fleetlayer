//! `fleetlayer plane chain approve|deny <id>`: decide a request with this device's key on its own chain (sc-10931,
//! sc-10981, `fleetlayer_plane::approval`). It shows the request as the plane stored it, the very fields it signs,
//! asks the person to confirm at the terminal, and signs the decision bound to the plane and root pinned here and to
//! this device's own chain. Approving always asks for the passphrase at the terminal, never from the environment, so
//! an agent running as the person can't approve with it; refusing only narrows, and may use it.

use std::path::Path;

use anyhow::{anyhow, bail};
use fleetlayer_plane::approval::{self, Decision};
use fleetlayer_plane::chain::{Owner, shown_safely};
use serde_json::{Value, json};

use super::{ChainPins, admin_of, checked, context, fetch_links, own_chain, sign_in, write_chain_pins};
use crate::plane_root::ask;

/// The most lines of detail shown, all of which are signed.
const MAX_LINES: usize = 200;

/// The request as the control plane serves it, field by field.
struct Shown {
    id: String,
    from: String,
    verb: String,
    to: String,
    detail: Option<String>,
    detail_by: Option<String>,
    hold_ms: i64,
    created_at: i64,
    status: String,
    tenant: String,
}

fn field(v: &Value, k: &str) -> anyhow::Result<String> {
    v[k].as_str().map(str::to_string).ok_or_else(|| anyhow!("the control plane's request has no {k}"))
}

fn shown(v: &Value) -> anyhow::Result<Shown> {
    let r = &v["request"];
    Ok(Shown {
        id: field(r, "id")?,
        from: field(r, "from")?,
        verb: field(r, "verb")?,
        to: field(r, "to")?,
        detail: r["detail"].as_str().map(str::to_string),
        detail_by: r["detailBy"].as_str().map(str::to_string),
        hold_ms: r["holdMs"].as_i64().ok_or_else(|| anyhow!("the control plane's request has no holdMs"))?,
        created_at: r["createdAt"].as_i64().ok_or_else(|| anyhow!("the control plane's request has no createdAt"))?,
        status: field(r, "status")?,
        tenant: field(&v["fleet"], "id")?,
    })
}

/// How long a hold is, in words.
fn hold_words(ms: i64) -> String {
    let m = ms / 60_000;
    match ms {
        ..=0 => "once".to_string(),
        _ if m < 60 => format!("for {m} minute{}", if m == 1 { "" } else { "s" }),
        _ if m < 48 * 60 => format!("for {} hour{}", m / 60, if m / 60 == 1 { "" } else { "s" }),
        _ => format!("for {} days", m / (24 * 60)),
    }
}

/// What the person reads before deciding: only the fields that are signed, each refused if it could hide or reorder
/// text, and the detail labelled with who wrote it.
fn describe(r: &Shown) -> anyhow::Result<String> {
    for (name, v) in [("who asked", &r.from), ("what", &r.verb), ("on what", &r.to)] {
        if !shown_safely(v) {
            bail!("the request's {name} holds characters that hide or reorder text: decide it on another device");
        }
    }
    let mut out = format!(
        "Request {}: {}.\n  Who asked: {}\n  What: {} {}\n  How long: {}\n",
        r.id,
        fleetlayer_protocol::plain::ask_line(&r.from, &r.verb, &r.to),
        r.from,
        r.verb,
        r.to,
        hold_words(r.hold_ms)
    );
    if let Some(d) = &r.detail {
        if !d.lines().all(shown_safely) {
            bail!("the request's detail holds characters that hide or reorder text: decide it on another device");
        }
        let by = match r.detail_by.as_deref() {
            Some("fleetlayer") => "Written by Fleetlayer from what it stored:".to_string(),
            _ => format!("Written by {} (their words, not Fleetlayer's):", r.from),
        };
        out.push_str(&format!("  {by}\n"));
        // Every line is signed, so every line is shown; one too long to read here is decided elsewhere.
        if d.lines().count() > MAX_LINES {
            bail!(
                "the request's detail is longer than {MAX_LINES} lines, too long to read here: decide it on another device"
            );
        }
        for line in d.lines() {
            out.push_str(&format!("    {line}\n"));
        }
    }
    Ok(out)
}

/// Decide request `id`: approve, or refuse.
pub(super) async fn decide(
    dir: &Path,
    client: &reqwest::Client,
    url: &str,
    id: &str,
    approve: bool,
    env_passphrase: Option<&str>,
    all: &mut std::collections::BTreeMap<String, ChainPins>,
    json_out: bool,
) -> anyhow::Result<()> {
    if !id.starts_with("ap_") || id.len() > 64 || !id[3..].bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        bail!("a request's ID starts ap_, as the agent's message or the control plane's list names it");
    }
    let c = context(dir, client, url, if approve { None } else { env_passphrase }).await?;
    let roots = c.roots()?;
    let pins = all.entry(c.plane.clone()).or_default();
    let (mine, me) = own_chain(pins, &c.plane)?;
    let kid = admin_of(&c.keys)?.kid;
    let (token, _) = sign_in(client, &c, &mine, "command line").await?;
    // This device must be on its own chain as the chain checks out from its first link, not on the plane's word.
    let links = fetch_links(client, &c.base, &token, &format!("/{mine}")).await?;
    let s = checked(&links, &roots, &Owner::Person { id: me }, pins, crate::plane_root::now())?;
    write_chain_pins(dir, all)?;
    if s.chain != mine || s.device(&kid).is_none() {
        bail!("this device ({kid}) isn't on its own chain {mine} any more: it decides nothing");
    }
    let got = client.get(format!("{}/v1/approvals/{id}", c.base)).bearer_auth(&token).send().await?;
    let status = got.status();
    let text = got.text().await?;
    if !status.is_success() {
        bail!("reading request {id}: {} {}", status.as_u16(), text.trim());
    }
    let v: Value = serde_json::from_str(&text)?;
    let r = shown(&v)?;
    if r.id != id {
        bail!("the control plane answered with request {}, not {id}: don't decide it", r.id);
    }
    if r.status != "pending" {
        bail!("request {id} is {} already", r.status);
    }
    eprint!("{}", describe(&r)?);
    let verb = if approve { "Approve" } else { "Refuse" };
    let answer = ask(&format!("{verb} request {id}? Type yes to {}: ", verb.to_lowercase()), false)?;
    if answer.trim() != "yes" {
        bail!("not decided: request {id} still waits");
    }
    let d = Decision {
        plane: &c.plane,
        root: &c.root.root,
        chain: &mine,
        kid: &kid,
        tenant: &r.tenant,
        id,
        from: &r.from,
        verb: &r.verb,
        to: &r.to,
        detail: r.detail.as_deref(),
        hold_ms: r.hold_ms,
        created_at: r.created_at,
        approve,
    };
    let bytes = approval::bytes(&d).ok_or_else(|| anyhow!("request {id} can't be signed"))?;
    let sig = c.keys.sign.sign_raw(&bytes);
    let sent = client
        .post(format!("{}/v1/approvals/{id}", c.base))
        .header("content-type", "application/json")
        .header("fleetlayer-chain-key", &kid)
        .header("fleetlayer-chain-signature", super::b64(&sig))
        .body(json!({"approve": approve}).to_string())
        .send()
        .await?;
    let status = sent.status();
    let text = sent.text().await?;
    if !status.is_success() {
        bail!("deciding request {id}: {} {}", status.as_u16(), text.trim());
    }
    if json_out {
        println!("{text}");
    } else if approve {
        println!("Approved {id}, signed with this device ({kid}) on chain {mine}.");
    } else {
        println!("Refused {id}, signed with this device ({kid}) on chain {mine}.");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r() -> Shown {
        Shown {
            id: "ap_1".into(),
            from: "deploy@laptop".into(),
            verb: "call".into(),
            to: "tool:deploy@laptop".into(),
            detail: Some("ship main".into()),
            detail_by: None,
            hold_ms: 3_600_000,
            created_at: 1,
            status: "pending".into(),
            tenant: "default".into(),
        }
    }

    #[test]
    fn what_is_shown_is_what_is_signed_and_the_agents_words_are_marked() {
        let text = describe(&r()).unwrap();
        assert!(text.contains("Who asked: deploy@laptop") && text.contains("What: call tool:deploy@laptop"), "{text}");
        assert!(text.contains("How long: for 1 hour"), "{text}");
        assert!(text.contains("Written by deploy@laptop (their words, not Fleetlayer's):\n    ship main"), "{text}");
        let fl = Shown { detail_by: Some("fleetlayer".into()), ..r() };
        assert!(describe(&fl).unwrap().contains("Written by Fleetlayer"));
    }

    #[test]
    fn text_that_hides_or_reorders_is_refused() {
        let rtl = Shown { to: "tool:deploy\u{202e}pot@laptop".into(), ..r() };
        assert!(describe(&rtl).unwrap_err().to_string().contains("on what"));
        let detail = Shown { detail: Some("fine\u{200b}".into()), ..r() };
        assert!(describe(&detail).unwrap_err().to_string().contains("detail"));
    }

    #[test]
    fn every_signed_line_is_shown() {
        let long: String = (1..=150).map(|i| format!("line {i}\n")).collect();
        let text = describe(&Shown { detail: Some(long), ..r() }).unwrap();
        assert!(text.contains("    line 150\n"), "the last line is shown too");
        let too_long: String = (1..=201).map(|i| format!("line {i}\n")).collect();
        assert!(describe(&Shown { detail: Some(too_long), ..r() }).unwrap_err().to_string().contains("too long"));
    }

    #[test]
    fn holds_read_as_words() {
        assert_eq!(hold_words(0), "once");
        assert_eq!(hold_words(60_000), "for 1 minute");
        assert_eq!(hold_words(7_200_000), "for 2 hours");
        assert_eq!(hold_words(30 * 86_400_000), "for 30 days");
    }
}
