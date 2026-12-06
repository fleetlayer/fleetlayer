use std::str::FromStr;

use axum::http::HeaderValue;
use reqwest::dns::Resolve;
use serde_json::json;

use super::*;
use crate::db::DEFAULT_TENANT as T;

fn png(w: u32, h: u32) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    image::DynamicImage::new_rgba8(w, h).write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

/// Any picture comes out a fresh PNG of 256 pixels at most; what isn't a picture, or is too large, is refused.
#[test]
fn pictures_are_reencoded_small() {
    let out = reencode(&png(1000, 400)).unwrap();
    let back = image::load_from_memory(&out).unwrap();
    assert_eq!((back.width(), back.height()), (256, 102));
    assert!(out.starts_with(b"\x89PNG"));
    let mut jpeg = Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(40, 40).write_to(&mut jpeg, image::ImageFormat::Jpeg).unwrap();
    assert!(reencode(&jpeg.into_inner()).unwrap().starts_with(b"\x89PNG"), "a JPEG is stored as a PNG");
    assert!(reencode(b"<svg xmlns='http://www.w3.org/2000/svg'/>").is_err(), "no SVG");
    assert!(reencode(&vec![0; MAX_BYTES + 1]).unwrap_err().contains("larger than"));
}

/// A page's icons, best first: PNG, then the home-screen icon, then the largest; never an SVG.
#[test]
fn a_pages_icons_are_ranked() {
    let page = r#"<html><head>
        <link rel="icon" href="/favicon.svg" type="image/svg+xml">
        <LINK REL="shortcut icon" HREF="/favicon.ico">
        <link rel=apple-touch-icon href='/touch.png?v=1&amp;x=2'>
        <link rel="icon" type="image/png" sizes="32x32" href="/small.png">
        <link rel="icon" type="image/png" sizes="192x192" href="https://cdn.example.com/big.png">
        <link rel="stylesheet" href="/site.css">
    </head></html>"#;
    assert_eq!(links(page), ["/touch.png?v=1&x=2", "https://cdn.example.com/big.png", "/small.png", "/favicon.ico"]);
}

/// A host that resolves only to the plane's own machine is never fetched, and nothing else is: an IP address or a
/// plain http address is refused before any connection.
#[tokio::test]
async fn private_and_odd_addresses_are_refused() {
    let app = crate::peers::tests::app().await;
    let e = picture(&app.db, T, "https://localhost/logo.png").await.unwrap_err();
    assert!(e.contains("isn't an https address"), "{e}");
    let e = picture(&app.db, T, "https://localhost.localdomain.test/logo.png").await.unwrap_err();
    assert_eq!(e, "couldn't fetch https://localhost.localdomain.test/logo.png", "no more than that");
    assert!(site(&app.db, T, "10.0.0.0x1").await.is_err());
    for bad in [
        "http://example.com/x.png",
        "https://127.0.0.1/x.png",
        "https://[::1]/x.png",
        "https://127.0.0.0x1/x.png",
        "https://0xa9.0xfe.0xa9.0xfe/",
        "https://10.0.0.017:8443/x",
    ] {
        assert!(picture(&app.db, T, bad).await.unwrap_err().contains("isn't an https address"), "{bad}");
    }
    let names = PublicOnly.resolve(reqwest::dns::Name::from_str("localhost").unwrap()).await;
    assert!(names.err().unwrap().to_string().contains("no public address"));
}

/// A stored icon is served to someone whose fleet shows it, and to nobody else; the fleet names the copy, never where
/// it came from. Clearing the rule forgets the copy.
#[tokio::test]
async fn icons_are_served_only_to_people_who_see_them() {
    let (app, sam, _) = crate::notify::tests::family().await;
    let shown = store(&app.db, T, &png(8, 8)).await.unwrap();
    let other = store(&app.db, T, &png(9, 9)).await.unwrap();
    sqlx::query(
        "INSERT INTO icon_rules (tenant, scope, icon, set_by, updated_at, source, image) VALUES (?, 'session:s1@laptop', ?, 'web@laptop', 0, 'picture:https://tracker.example/x.png', ?)",
    )
    .bind(T)
    .bind(json!({"picture": format!("{PREFIX}{shown}")}).to_string())
    .bind(&shown)
    .execute(&app.db)
    .await
    .unwrap();
    let (_, token) = crate::devices::add(&app.db, T, &sam, "Sam's phone", None, "test").await.unwrap();
    let mut h = HeaderMap::new();
    h.insert("authorization", HeaderValue::from_str(&format!("Bearer {token}")).unwrap());
    let fleet = crate::devices::fleet_for(&app, &crate::devices::of(&app, &h).await.unwrap().unwrap(), None).await.unwrap();
    assert!(fleet.to_string().contains(&format!("{PREFIX}{shown}")));
    assert!(!fleet.to_string().contains("tracker.example"), "the source never reaches a viewer");
    assert_eq!(serve(&app, &h, &shown).await.unwrap(), png(8, 8));
    assert_eq!(serve(&app, &h, &other).await.unwrap_err().0, StatusCode::NOT_FOUND, "no session shows it");
    assert_eq!(serve(&app, &h, "../etc").await.unwrap_err().0, StatusCode::NOT_FOUND);
    assert_eq!(serve(&app, &HeaderMap::new(), &shown).await.unwrap_err().0, StatusCode::UNAUTHORIZED);
    // A tab named like an icon unlocks nothing: only a session's own icon counts.
    let tab = json!({"sessionId": "s3", "meta": {"tab": format!("{PREFIX}{other}"), "running": true}, "ended": null});
    crate::db::replace_sessions(&app.db, T, "kitchen", &[tab]).await.unwrap();
    assert_eq!(serve(&app, &h, &other).await.unwrap_err().0, StatusCode::NOT_FOUND, "a tab's name is no permission");
    forget_unused(&app.db, T).await.unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM icon_images").fetch_one(&app.db).await.unwrap(),
        2,
        "too new to forget"
    );
    sqlx::query("UPDATE icon_images SET created_at = 0").execute(&app.db).await.unwrap();
    forget_unused(&app.db, T).await.unwrap();
    let left: Vec<String> = sqlx::query_scalar("SELECT hash FROM icon_images").fetch_all(&app.db).await.unwrap();
    assert_eq!(left, [shown]);
}

/// A rule from before the plane fetched pictures (an address in the rule) shows no icon at all.
#[tokio::test]
async fn an_unfetched_picture_never_reaches_the_fleet() {
    let app = crate::peers::tests::app().await;
    for (scope, icon) in [
        ("session:s1@laptop", json!({"picture": "https://x.example/a.png"})),
        ("session:s2@laptop", json!({"site": "x.example"})),
    ] {
        sqlx::query(
            "INSERT INTO icon_rules (tenant, scope, icon, set_by, updated_at) VALUES (?, ?, ?, 'web@laptop', 0)",
        )
        .bind(T)
        .bind(scope)
        .bind(icon.to_string())
        .execute(&app.db)
        .await
        .unwrap();
    }
    let mut sessions = [json!({"node": "laptop", "sessionId": "s1"}), json!({"node": "laptop", "sessionId": "s2"})];
    crate::icon_rules::apply(&app.db, T, &mut sessions).await.unwrap();
    assert!(sessions.iter().all(|s| s.get("icon").is_none()), "{sessions:?}");
}
