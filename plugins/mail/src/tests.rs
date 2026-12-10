use serde_json::{Value, json};

use crate::engine::{Engine, Taken, network};
use crate::outbox::{Mail, Outbox, backoff_ms};
use crate::provider::{Fail, Postmark, Provider};

fn event(kind: &str, body: Value) -> Value {
    json!({"channel": "security", "kind": kind, "at": "2026-12-03T09:12:00Z", "body": body})
}

fn sam(extra: Value) -> Value {
    let mut b = json!({"handle": "sam", "name": "Sam", "email": "sam@example.com"});
    for (k, v) in extra.as_object().unwrap() {
        b[k] = v.clone();
    }
    b
}

fn engine(dir: &std::path::Path) -> Engine {
    Engine::open(dir, None, "https://signin.example.com/".into())
}

fn queued(t: Taken) -> Mail {
    match t {
        Taken::Queue(m) => *m,
        other => panic!("expected an email, got {other:?}"),
    }
}

#[test]
fn a_new_approving_device_is_mailed_with_what_to_do_and_no_action_in_it() {
    let d = tempfile::tempdir().unwrap();
    let mut e = engine(d.path());
    let ev = event(
        "approver.activated",
        sam(json!({"device": "Sam's <b>iPhone</b>", "node": "laptop", "signFingerprint": "SHA256:abc"})),
    );
    let m = queued(e.take(41, &ev, "fleetlayer security", 0).unwrap());
    assert_eq!((m.key.as_str(), m.to.as_str()), ("41-approver.activated", "sam@example.com"));
    assert_eq!(m.subject, "A new approving device was added to your account");
    assert!(m.text.contains("Sam's <b>iPhone</b> (on laptop)") && m.text.contains("SHA256:abc"), "{}", m.text);
    assert!(m.text.contains("https://signin.example.com/"), "the way to act is the sign-in service's own page");
    // The device's name is escaped in the HTML, and the only link is the sign-in service.
    assert!(
        m.html.contains("Sam&#x27;s &lt;b&gt;iPhone&lt;/b&gt;") || m.html.contains("Sam's &lt;b&gt;iPhone&lt;/b&gt;")
    );
    assert_eq!(m.html.matches("<a href=").count(), 1, "{}", m.html);
    assert!(m.html.contains("<a href=\"https://signin.example.com/\">"));
}

#[test]
fn only_the_control_planes_security_events_of_mailed_kinds_make_email() {
    let d = tempfile::tempdir().unwrap();
    let mut e = engine(d.path());
    let ev = event("approver.activated", sam(json!({"device": "x"})));
    assert_eq!(e.take(1, &ev, "a webhook", 0).unwrap(), Taken::Skip("not the control plane's security event"));
    let other = json!({"channel": "people", "kind": "approver.activated", "body": sam(json!({}))});
    assert!(matches!(e.take(2, &other, "fleetlayer security", 0).unwrap(), Taken::Skip(_)));
    let stepup = event("signin.stepup", sam(json!({})));
    assert_eq!(e.take(3, &stepup, "fleetlayer security", 0).unwrap(), Taken::Skip("a kind that sends no email"));
    let one = event("signin.signed_out", sam(json!({"detail": ""})));
    assert_eq!(e.take(4, &one, "fleetlayer security", 0).unwrap(), Taken::Skip("a sign-out of one browser"));
    let all = event("signin.signed_out", sam(json!({"detail": "everywhere"})));
    queued(e.take(5, &all, "fleetlayer security", 0).unwrap());
}

#[test]
fn a_sign_in_is_mailed_only_from_a_new_device_or_network_and_not_the_first_heard() {
    let d = tempfile::tempdir().unwrap();
    let mut e = engine(d.path());
    let at = |device: &str, ip: &str| event("signin.signed_in", sam(json!({"device": device, "ip": ip})));
    let src = "fleetlayer security";
    assert!(matches!(e.take(1, &at("Safari on macOS", "203.0.113.9"), src, 0).unwrap(), Taken::Skip(_)), "first");
    assert!(matches!(e.take(2, &at("Safari on macOS", "203.0.113.77"), src, 0).unwrap(), Taken::Skip(_)), "same /24");
    let m = queued(e.take(3, &at("Chrome on Windows", "198.51.100.4"), src, 60_000).unwrap());
    assert!(m.text.contains("Chrome on Windows") && m.text.contains("198.51.100.4"), "{}", m.text);
    // Remembered across a restart.
    let mut again = engine(d.path());
    assert!(matches!(again.take(4, &at("Chrome on Windows", "198.51.100.9"), src, 0).unwrap(), Taken::Skip(_)));
    assert_eq!(network("2001:db8:1:2::5").as_deref(), Some("2001:db8:1::/48"));
}

#[test]
fn no_address_is_said_once_and_repeats_in_a_minute_are_folded() {
    let d = tempfile::tempdir().unwrap();
    let mut e = engine(d.path());
    let src = "fleetlayer security";
    let none = event("signin.passkey_added", json!({"handle": "kim", "email": null}));
    assert_eq!(e.take(1, &none, src, 0).unwrap(), Taken::NoAddress("kim".into()));
    assert_eq!(e.take(2, &none, src, 0).unwrap(), Taken::Skip("no address"));
    let added = event("signin.passkey_added", sam(json!({})));
    queued(e.take(3, &added, src, 0).unwrap());
    assert!(matches!(e.take(4, &added, src, 30_000).unwrap(), Taken::Skip(_)), "the same minute");
    queued(e.take(5, &added, src, 61_000).unwrap());
}

#[test]
fn the_outbox_is_private_queues_once_and_keeps_no_content_once_sent() {
    use std::os::unix::fs::PermissionsExt;
    let d = tempfile::tempdir().unwrap();
    let o = Outbox::open(d.path()).unwrap();
    let m = Mail {
        key: "41-approver.activated".into(),
        kind: "approver.activated".into(),
        to: "sam@example.com".into(),
        subject: "A new approving device".into(),
        text: "secret words".into(),
        html: "<p>secret words</p>".into(),
        queued_at: 1,
        tries: 0,
        next_at: 0,
        last_error: None,
        people: None,
        inline: vec![],
    };
    assert!(o.put(&m).unwrap());
    assert!(!o.put(&m).unwrap(), "a redelivered event queues nothing more");
    let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&d.path().join("outbox")), 0o700);
    assert_eq!(mode(&d.path().join("outbox/41-approver.activated.json")), 0o600);
    assert_eq!(o.waiting().len(), 1);
    o.finish(&m, "sent", 1000).unwrap();
    assert!(o.waiting().is_empty() && !d.path().join("outbox/41-approver.activated.json").exists());
    let log = std::fs::read_to_string(d.path().join("sent.log")).unwrap();
    assert_eq!(log, "1000 41-approver.activated approver.activated sent\n");
    assert!(!log.contains("sam@") && !log.contains("secret"), "no address or content kept");
    assert_eq!(mode(&d.path().join("sent.log")), 0o600);
    assert!(!o.put(&m).unwrap(), "sent once: never again");
    assert_eq!(o.last_sent(), Some(1000));
    assert_eq!((backoff_ms(1), backoff_ms(20)), (60_000, 3_600_000));
}

#[test]
fn a_deployers_template_replaces_the_built_in_one() {
    let d = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(d.path().join("signin.passkey_added")).unwrap();
    std::fs::write(d.path().join("signin.passkey_added/subject.txt"), "Passkey added for {{ name }}\nsecond line")
        .unwrap();
    let vars = json!({"name": "Sam", "handle": "sam", "when": "now", "manage_url": "https://s.example/"});
    let r = crate::templates::render(Some(d.path()), "signin.passkey_added", &vars).unwrap().unwrap();
    assert_eq!(r.subject, "Passkey added for Sam", "one line");
    assert!(r.text.contains("A new passkey was added"), "the body is still the built-in one");
    assert!(crate::templates::render(None, "nothing.here", &vars).unwrap().is_none());
}

#[test]
fn a_message_has_both_parts_and_a_stable_id() {
    let m = Mail {
        key: "7-signin.signed_in".into(),
        kind: "signin.signed_in".into(),
        to: "sam@example.com".into(),
        subject: "A new sign-in".into(),
        text: "plain".into(),
        html: "<p>html</p>".into(),
        queued_at: 0,
        tries: 0,
        next_at: 0,
        last_error: None,
        people: None,
        inline: vec![],
    };
    let a = String::from_utf8(crate::provider::message("Fleet <fleet@example.com>", &m).unwrap().formatted()).unwrap();
    let b = String::from_utf8(crate::provider::message("Fleet <fleet@example.com>", &m).unwrap().formatted()).unwrap();
    let id = |s: &str| s.lines().find(|l| l.starts_with("Message-ID:")).map(str::to_string);
    assert!(id(&a).is_some_and(|l| l.ends_with("@example.com>")), "{a}");
    assert_eq!(id(&a), id(&b), "a resend is the same message");
    assert!(a.contains("text/plain") && a.contains("text/html"));
    let bad = Mail { to: "not an address".into(), ..m };
    assert!(matches!(crate::provider::message("fleet@example.com", &bad), Err(Fail::Never(_))));
}

/// Postmark's API, faked: the request carries the token, the stream and no tracking; a 422 is given up on, a 503
/// tried again.
#[tokio::test]
async fn postmark_gets_the_message_and_its_answers_decide_what_happens() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    tokio::spawn(async move {
        for status in ["200 OK", "422 Unprocessable Entity", "503 Service Unavailable"] {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 16384];
            let mut got = String::new();
            loop {
                let n = s.read(&mut buf).await.unwrap();
                got.push_str(&String::from_utf8_lossy(&buf[..n]));
                if let Some(i) = got.find("\r\n\r\n") {
                    let len: usize = got
                        .lines()
                        .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length: ").map(str::to_string))
                        .and_then(|v| v.trim().parse().ok())
                        .unwrap_or(0);
                    if got.len() >= i + 4 + len {
                        break;
                    }
                }
            }
            tx.send(got).unwrap();
            let body = "{}";
            let reply =
                format!("HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
            s.write_all(reply.as_bytes()).await.unwrap();
        }
    });
    let p = Postmark::for_test(format!("http://{addr}"), "tok-123".into());
    let m = Mail {
        key: "9-signin.passkey_added".into(),
        kind: "signin.passkey_added".into(),
        to: "sam@example.com".into(),
        subject: "A passkey was added".into(),
        text: "t".into(),
        html: "<p>t</p>".into(),
        queued_at: 0,
        tries: 0,
        next_at: 0,
        last_error: None,
        people: None,
        inline: vec![],
    };
    p.send("fleet@example.com", &m).await.unwrap();
    let req = rx.recv().await.unwrap();
    assert!(req.contains("x-postmark-server-token: tok-123"), "{req}");
    let body: Value = serde_json::from_str(&req[req.find("\r\n\r\n").unwrap() + 4..]).unwrap();
    assert_eq!(
        (&body["MessageStream"], &body["Tag"], &body["TrackOpens"], &body["TrackLinks"]),
        (&json!("outbound"), &json!("signin.passkey_added"), &json!(false), &json!("None"))
    );
    assert!(matches!(p.send("fleet@example.com", &m).await, Err(Fail::Never(_))), "422");
    assert!(matches!(p.send("fleet@example.com", &m).await, Err(Fail::Again(_))), "503");
}

#[test]
fn a_secret_file_others_can_read_is_refused() {
    use std::os::unix::fs::PermissionsExt;
    let d = tempfile::tempdir().unwrap();
    let f = d.path().join("token");
    std::fs::write(&f, "abc\n").unwrap();
    std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(crate::config::secret(&f).unwrap_err().contains("chmod 600"));
    std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(crate::config::secret(&f).unwrap(), "abc");
}

#[test]
fn a_config_needs_a_provider_section_an_address_and_https() {
    let home = std::path::Path::new("/home/sam");
    let parse = |y: &str| -> Result<crate::config::Config, String> {
        let s: crate::config::Section = yaml_serde::from_str(y).map_err(|e| e.to_string())?;
        crate::config::Config::from_section(home, s)
    };
    let ok = parse(
        "from: Fleet <fleet@example.com>\nprovider: smtp\nsmtp: {host: smtp.gmail.com, username: me@gmail.com, password_file: ~/.config/fleetlayer/mail-password}\nmanage_url: https://signin.example.com/\n",
    )
    .unwrap();
    let smtp = ok.section.smtp.unwrap();
    assert_eq!(smtp.port, 587);
    assert_eq!(smtp.password_file.unwrap(), std::path::Path::new("/home/sam/.config/fleetlayer/mail-password"));
    assert_eq!(ok.state_dir, std::path::Path::new("/home/sam/.local/state/fleetlayer/mail"));
    assert!(parse("from: x\nprovider: smtp\nsmtp: {host: h}\nmanage_url: https://s/\n").unwrap_err().contains("from"));
    assert!(parse("from: a@b.c\nprovider: postmark\nmanage_url: https://s/\n").unwrap_err().contains("postmark"));
    assert!(
        parse("from: a@b.c\nprovider: smtp\nsmtp: {host: h}\nmanage_url: http://s/\n").unwrap_err().contains("https")
    );
    assert!(
        parse("from: a@b.c\nprovider: smtp\nsmtp: {host: h, username: u}\nmanage_url: https://s/\n")
            .unwrap_err()
            .contains("together")
    );
}

#[test]
fn the_fleets_own_changes_are_mailed_to_who_they_concern() {
    let d = tempfile::tempdir().unwrap();
    let mut e = engine(d.path());
    let src = "fleetlayer security";
    let rec = queued(e.take(1, &event("member.recovered", sam(json!({}))), src, 0).unwrap());
    assert!(rec.subject.contains("recovered") && rec.text.contains("tell an admin"), "{}", rec.text);
    let joined = queued(e.take(2, &event("member.joined", sam(json!({"member": "kim"}))), src, 0).unwrap());
    assert!(joined.text.contains("person:kim joined"), "{}", joined.text);
    let window = event(
        "access.window_opened",
        sam(json!({"role": "admin-window", "by": "person:kim", "approver": "person:sam", "endsAt": 1})),
    );
    let w = queued(e.take(3, &window, src, 0).unwrap());
    assert!(w.text.contains("admin-window") && w.text.contains("approved by person:sam"), "{}", w.text);
    for kind in crate::templates::kinds() {
        let vars = json!({"handle": "sam", "when": "now", "manage_url": "https://s.example/", "role": "member",
            "by": "x", "member": "kim", "approver": "y", "device": "d", "detail": "everywhere"});
        let r = crate::templates::render(None, kind, &vars).unwrap().unwrap();
        assert!(!r.subject.is_empty() && !r.text.contains("{{"), "{kind}: {}", r.text);
    }
}

#[test]
fn a_hard_bounce_or_complaint_suppresses_the_address_by_its_hash_once() {
    let d = tempfile::tempdir().unwrap();
    let mut s = crate::engine::Suppressed::open(d.path());
    let sha = crate::engine::address_sha("Sam@Example.com ");
    let ev = |kind: &str, hard: bool| {
        json!({"channel": "mail-bounces", "kind": kind,
        "body": {"hard": hard, "addressSha256": sha, "domain": "example.com", "messageKey": "41-approver.activated"}})
    };
    assert!(!s.take(&ev("postmark.bounce", false)), "a soft bounce passes");
    assert!(s.take(&ev("postmark.bounce", true)));
    assert!(!s.take(&ev("postmark.spam_complaint", true)), "once");
    assert!(s.has("sam@example.com"));
    let kept = std::fs::read_to_string(d.path().join("suppressed.json")).unwrap();
    assert!(!kept.contains("sam@"), "no address kept: {kept}");
    assert!(crate::engine::Suppressed::open(d.path()).has("SAM@example.com"), "kept across a restart");
}

/// A fake HTTP server answering each request in turn with one of `statuses`; what it got comes back on the channel.
async fn fake_api(statuses: &'static [&'static str]) -> (String, tokio::sync::mpsc::UnboundedReceiver<String>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    tokio::spawn(async move {
        for status in statuses {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 16384];
            let mut got = String::new();
            loop {
                let n = s.read(&mut buf).await.unwrap();
                got.push_str(&String::from_utf8_lossy(&buf[..n]));
                if let Some(i) = got.find("\r\n\r\n") {
                    let len: usize = got
                        .lines()
                        .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length: ").map(str::to_string))
                        .and_then(|v| v.trim().parse().ok())
                        .unwrap_or(0);
                    if got.len() >= i + 4 + len {
                        break;
                    }
                }
            }
            tx.send(got).unwrap();
            let reply = format!("HTTP/1.1 {status}\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{{}}");
            s.write_all(reply.as_bytes()).await.unwrap();
        }
    });
    (format!("http://{addr}"), rx)
}

fn test_mail() -> Mail {
    Mail {
        key: "9-signin.passkey_added".into(),
        kind: "signin.passkey_added".into(),
        to: "sam@example.com".into(),
        subject: "A passkey was added".into(),
        text: "t".into(),
        html: "<p>t</p>".into(),
        queued_at: 0,
        tries: 0,
        next_at: 0,
        last_error: None,
        people: None,
        inline: vec![],
    }
}

#[tokio::test]
async fn resend_gets_the_message_with_an_idempotency_key() {
    let (base, mut rx) = fake_api(&["200 OK", "422 Unprocessable Entity", "429 Too Many Requests"]).await;
    let p = crate::provider::Resend::for_test(base, "re_123".into());
    p.send("fleet@example.com", &test_mail()).await.unwrap();
    let req = rx.recv().await.unwrap().to_lowercase();
    assert!(
        req.contains("authorization: bearer re_123") && req.contains("idempotency-key: 9-signin.passkey_added"),
        "{req}"
    );
    assert!(req.contains("\"value\":\"signin_passkey_added\""), "tags take letters, digits and _: {req}");
    assert!(matches!(p.send("fleet@example.com", &test_mail()).await, Err(Fail::Never(_))));
    assert!(matches!(p.send("fleet@example.com", &test_mail()).await, Err(Fail::Again(_))));
}

/// SigV4's signing key against AWS's own documented example, then SES's request: signed, to the v2 path.
#[tokio::test]
async fn ses_requests_are_signed_with_sigv4() {
    let k = crate::provider::signing_key("wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY", "20150830", "us-east-1", "iam");
    assert_eq!(hex::encode(k), "c4afb1cc5771d871763a393e44b703571b55cc28424d1a5e86da6ed3c154a4b9");
    let a = crate::provider::authorization(
        "AKID",
        "secret",
        "eu-west-1",
        "email.eu-west-1.amazonaws.com",
        "/v2/email/outbound-emails",
        "20261203T091200Z",
        b"{}",
    );
    assert!(a.starts_with("AWS4-HMAC-SHA256 Credential=AKID/20261203/eu-west-1/ses/aws4_request, SignedHeaders=content-type;host;x-amz-date, Signature="), "{a}");
    assert_eq!(
        a,
        crate::provider::authorization(
            "AKID",
            "secret",
            "eu-west-1",
            "email.eu-west-1.amazonaws.com",
            "/v2/email/outbound-emails",
            "20261203T091200Z",
            b"{}"
        ),
        "the same request signs the same"
    );
    let (base, mut rx) = fake_api(&["200 OK", "400 Bad Request"]).await;
    let p = crate::provider::Ses::for_test(base, "AKID", "secret");
    p.send("fleet@example.com", &test_mail()).await.unwrap();
    let req = rx.recv().await.unwrap();
    assert!(req.starts_with("POST /v2/email/outbound-emails "), "{req}");
    let lower = req.to_lowercase();
    assert!(
        lower.contains("authorization: aws4-hmac-sha256 credential=akid/") && lower.contains("x-amz-date: "),
        "{req}"
    );
    let body: Value = serde_json::from_str(&req[req.find("\r\n\r\n").unwrap() + 4..]).unwrap();
    assert_eq!(body["Destination"]["ToAddresses"], json!(["sam@example.com"]));
    assert!(matches!(p.send("fleet@example.com", &test_mail()).await, Err(Fail::Never(_))));
}

fn with_image() -> Mail {
    use base64::Engine;
    Mail {
        kind: "page".into(),
        html: "<p><img src=\"cid:shot-1.jpg\" alt=\"Shot\"></p>".into(),
        inline: vec![fleetlayer_protocol::ext::MailInline {
            cid: "shot-1.jpg".into(),
            content_type: "image/jpeg".into(),
            name: "shot.jpg".into(),
            data: base64::engine::general_purpose::STANDARD.encode(b"\xff\xd8\xffjpeg"),
        }],
        ..test_mail()
    }
}

/// A page's images go inside the email, shown by content ID, whichever way it goes out.
#[tokio::test]
async fn images_go_inside_the_email_for_every_provider() {
    let m = with_image();
    let smtp = String::from_utf8(crate::provider::message("fleet@example.com", &m).unwrap().formatted()).unwrap();
    assert!(smtp.contains("multipart/related") && smtp.contains("multipart/alternative"), "{smtp}");
    assert!(smtp.contains("Content-ID: <shot-1.jpg>") && smtp.contains("Content-Disposition: inline"), "{smtp}");
    assert!(smtp.contains("image/jpeg"), "{smtp}");
    let plain = String::from_utf8(crate::provider::message("fleet@example.com", &test_mail()).unwrap().formatted());
    assert!(!plain.unwrap().contains("multipart/related"), "no images, no related part");

    let (base, mut rx) = fake_api(&["200 OK"]).await;
    Postmark::for_test(base, "tok".into()).send("fleet@example.com", &m).await.unwrap();
    let req = rx.recv().await.unwrap();
    let body: Value = serde_json::from_str(&req[req.find("\r\n\r\n").unwrap() + 4..]).unwrap();
    assert_eq!(body["Attachments"][0]["ContentID"], "cid:shot-1.jpg");
    assert_eq!(
        (&body["Attachments"][0]["Name"], &body["Attachments"][0]["ContentType"]),
        (&json!("shot.jpg"), &json!("image/jpeg"))
    );

    let (base, mut rx) = fake_api(&["200 OK"]).await;
    crate::provider::Resend::for_test(base, "re".into()).send("fleet@example.com", &m).await.unwrap();
    let req = rx.recv().await.unwrap();
    let body: Value = serde_json::from_str(&req[req.find("\r\n\r\n").unwrap() + 4..]).unwrap();
    assert_eq!(
        (&body["attachments"][0]["content_id"], &body["attachments"][0]["filename"]),
        (&json!("shot-1.jpg"), &json!("shot.jpg"))
    );

    let (base, mut rx) = fake_api(&["200 OK"]).await;
    crate::provider::Ses::for_test(base, "AKID", "secret").send("fleet@example.com", &m).await.unwrap();
    let req = rx.recv().await.unwrap();
    let body: Value = serde_json::from_str(&req[req.find("\r\n\r\n").unwrap() + 4..]).unwrap();
    use base64::Engine;
    let raw =
        base64::engine::general_purpose::STANDARD.decode(body["Content"]["Raw"]["Data"].as_str().unwrap()).unwrap();
    let raw = String::from_utf8(raw).unwrap();
    assert!(
        raw.contains("multipart/related") && raw.contains("Content-ID: <shot-1.jpg>"),
        "the MIME message, as for SMTP"
    );
    assert!(body["Content"]["Simple"].is_null());
}
