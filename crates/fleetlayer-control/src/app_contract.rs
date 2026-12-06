//! The app API's contract on HTTP (docs/compatibility.md): every request under `/v1/` may say which versions of
//! `app-api` it speaks in the `Fleetlayer-Contract` header, and every answer says which one the control plane used. A
//! client with no version in common is refused with 426 Upgrade Required, saying which side to upgrade. The paths a
//! client reads before it knows (`/v1/contracts`) are answered whatever it speaks.

use axum::extract::Request;
use axum::http::{HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use fleetlayer_protocol::contract::{self, HEADER};

pub async fn layer(req: Request, next: Next) -> Response {
    let path = req.uri().path();
    if !path.starts_with("/v1/") || path == "/v1/contracts" {
        return next.run(req).await;
    }
    let header = req.headers().get(HEADER).map(|v| v.to_str().unwrap_or("?"));
    match contract::get("app-api").check_header(header, "control plane", "app") {
        Ok(used) => {
            let mut res = next.run(req).await;
            if let Ok(v) = HeaderValue::from_str(&used) {
                res.headers_mut().insert(HEADER, v);
            }
            res
        }
        Err((status, body)) => {
            (StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_REQUEST), axum::Json(body)).into_response()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A plane's routes behind the layer, served on a free port: its address.
    async fn serve() -> String {
        let router = axum::Router::new()
            .route("/v1/fleet", axum::routing::get(|| async { "ok" }))
            .route("/v1/contracts", axum::routing::get(|| async { "list" }))
            .route("/", axum::routing::get(|| async { "home" }))
            .layer(axum::middleware::from_fn(layer));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, router).await });
        address
    }

    #[tokio::test]
    async fn the_app_api_answers_with_its_version_and_refuses_an_app_it_shares_none_with() {
        let base = serve().await;
        let get = async |path: &str, header: Option<&str>| {
            let mut req = reqwest::Client::new().get(format!("{base}{path}"));
            if let Some(h) = header {
                req = req.header(HEADER, h);
            }
            req.send().await.unwrap()
        };
        let version = contract::get("app-api").version;
        let r = get("/v1/fleet", Some(&format!("app-api=1-{version}"))).await;
        assert_eq!(r.status(), StatusCode::OK);
        assert_eq!(r.headers()[HEADER], format!("app-api={version}").as_str());
        assert_eq!(get("/v1/fleet", None).await.status(), StatusCode::OK, "an app from before contracts speaks 1");
        let r = get("/v1/fleet", Some(&format!("app-api={}", version + 50))).await;
        assert_eq!(r.status(), StatusCode::UPGRADE_REQUIRED);
        let body: serde_json::Value = serde_json::from_slice(&r.bytes().await.unwrap()).unwrap();
        assert_eq!(body["error"], "version_mismatch");
        assert_eq!(body["data"]["upgrade"], "control plane");
        assert_eq!(get("/v1/fleet", Some("nonsense")).await.status(), StatusCode::BAD_REQUEST);
        // What a client reads to find out, and pages outside the API, are answered whatever it speaks.
        assert_eq!(get("/v1/contracts", Some("app-api=99")).await.status(), StatusCode::OK);
        assert_eq!(get("/", Some("app-api=99")).await.status(), StatusCode::OK);
    }
}
