//! The signed-in page's next step for someone who'll use the phone app: install it, open it on this fleet, sign in with
//! the passkey just made (sc-10137). Through the relay, the link carries the control plane's pin for the app to check
//! (sc-11359), and without one the page points elsewhere (sc-12233).

use crate::web::{Settings, esc};

/// Where to get Fleetlayer's phone app: the App Store and Google Play (sc-12492).
const STORES: &str = "<a href=\"https://apps.apple.com/app/fleetlayer/id6841242922\">App Store</a> or \
    <a href=\"https://play.google.com/store/apps/details?id=ai.fleetlayer.app\">Google Play</a>";

/// The signed-in page's next step when an app on a phone signs in here: install it, type the fleet's address, sign in
/// with the passkey just made. Someone who has just accepted an invite lands on this page, and it's what they do next.
/// `reach` is the control plane's word on how phones reach it. Through the relay, only the pin lets the app tell the
/// control plane from anyone else with a certificate for the name, so the link carries it, and without a pin the page
/// points to Tailscale instead. When it can't tell, the page names no address (sc-12233).
pub(crate) fn phone_app_next(s: &Settings, reach: Option<&crate::control::Reach>) -> String {
    if !s.clients.iter().any(|c| c.device) {
        return String::new();
    }
    let (Some(f), Some(reach)) = (&s.fleet, reach) else {
        return format!(
            "<div class=\"next\"><p><b>Next: the Fleetlayer app.</b> Install it on your phone \
             ({STORES}), type your fleet's address when it asks (whoever invited you \
             has it), and sign in with the passkey you just made.</p></div>"
        );
    };
    // An address under the hosted relay is the relay's whatever /healthz says: a sign-in service that reaches its
    // control plane at that address would be asking whoever holds the name.
    let relayed = matches!(reach, crate::control::Reach::Relay { .. }) || on_hosted_relay(f);
    let pin = match reach {
        _ if !relayed => None,
        crate::control::Reach::Relay { pin: Some(pin) } if is_pin(pin) => Some(pin.as_str()),
        _ => return relay_next(s.dashboard.as_deref()),
    };
    // The app (0.2.1 on) opens on this fleet from the link, filled in, and waits for Continue (sc-10137). Without the
    // app, or with an older one, the link does nothing, so the address to type stays beside it.
    let mut link = format!(
        "ai.fleetlayer.mobile:/connect?fleet={}",
        form_urlencoded::byte_serialize(f.as_bytes()).collect::<String>()
    );
    if let Some(pin) = pin {
        link.push_str(&format!("&pin={}", form_urlencoded::byte_serialize(pin.as_bytes()).collect::<String>()));
    }
    format!(
        "<div class=\"next\"><p><b>Next: the Fleetlayer app.</b> Install it on your phone \
         ({STORES}), type <b class=\"address\">{}</b> when it asks for your fleet, and \
         sign in with the passkey you just made.</p>\
         <a class=\"btn btn-block\" href=\"{}\">Open in the Fleetlayer app</a>\
         <p class=\"hint\">On a computer? Scan this with your phone's camera:</p>{}</div>",
        esc(f.trim_start_matches("https://")),
        esc(&link),
        qr_svg(&link)
    )
}

/// Fleetlayer's hosted relay's domain (fleetlayer-control's `DEFAULT_RELAY`): its control planes are `<label>.<this>`.
const HOSTED_RELAY: &str = "fleetlayer.link";

/// Whether `address` (`https://host[:port]`) is a name under the hosted relay.
fn on_hosted_relay(address: &str) -> bool {
    let host = address.trim_start_matches("https://").split(['/', ':']).next().unwrap_or("").to_ascii_lowercase();
    host.trim_end_matches('.').ends_with(&format!(".{HOSTED_RELAY}"))
}

/// A pin as the app reads it: the SHA-256 of a certificate's public key, 43 characters of unpadded base64url.
fn is_pin(pin: &str) -> bool {
    pin.len() == 43 && pin.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// The next step for a fleet reached through the relay whose pin the page doesn't have: the browser, and what the
/// person who invited them can do.
fn relay_next(dashboard: Option<&str>) -> String {
    let browser = dashboard.map_or(String::new(), |d| {
        format!(
            " Use your browser for now: <a href=\"{0}\">{1}</a>.",
            esc(d),
            esc(d.trim_start_matches("https://"))
        )
    });
    format!(
        "<div class=\"next\"><p><b>Next: the Fleetlayer app.</b> Install it on your phone \
         ({STORES}). The app can't sign in to this fleet from here yet.{browser} Whoever invited you can \
         make the app work by \
         <a href=\"https://fleetlayer.ai/docs/guides/your-phone/\">connecting the fleet with Tailscale</a>.</p></div>"
    )
}

/// `text` as a QR code, an inline SVG (the pages' policy loads no images).
fn qr_svg(text: &str) -> String {
    let Ok(qr) = qrcode::QrCode::new(text.as_bytes()) else { return String::new() };
    let svg = qr
        .render::<qrcode::render::svg::Color<'_>>()
        .min_dimensions(160, 160)
        .dark_color(qrcode::render::svg::Color("#000000"))
        .light_color(qrcode::render::svg::Color("#ffffff"))
        .build();
    let svg = svg.find("<svg").map_or(svg.as_str(), |at| &svg[at..]);
    svg.replacen("<svg", r#"<svg class="qr" role="img" aria-label="The link to open the app, as a QR code""#, 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hosted_relay_address_and_a_pin_are_recognised() {
        assert!(on_hosted_relay("https://k7m2qx4fpa.fleetlayer.link"));
        assert!(on_hosted_relay("https://K7M2QX4FPA.FLEETLAYER.LINK.:443/x"));
        assert!(!on_hosted_relay("https://fleetlayer.link.example.com"));
        assert!(!on_hosted_relay("https://notfleetlayer.link"));
        assert!(!on_hosted_relay("https://control.example.com"));
        assert!(is_pin(&"a".repeat(43)) && is_pin(&format!("{}-_", "A".repeat(41))));
        assert!(
            !is_pin(&"a".repeat(42))
                && !is_pin(&format!("{}+", "a".repeat(42)))
                && !is_pin(&format!("{}=", "a".repeat(42)))
        );
    }
}
