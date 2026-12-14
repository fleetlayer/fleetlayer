//! How many of an endpoint's deliveries are handled at once. A delivery is answered 200 and then handled in the
//! background; with no bound, a burst that came faster than it was handled (one waiting on the commits lock behind a
//! slow lookup) piled up tasks, each holding its parsed payload, and the control plane's memory crept up by a
//! megabyte a minute (14 Dec 2026). Past the bound, a delivery is refused with a 503, logged with its delivery ID and
//! event type so it can be sent again. A signed endpoint's CI run events, pull requests and merge groups are always
//! taken: a commit's subscriptions count its runs from them (sc-10651), and merge waiters (`subscribe ci --pr`) hear
//! of a merge from them. An unsigned endpoint's never are: anyone can set a header.

use std::collections::HashMap;
use std::sync::Arc;

use axum::http::HeaderMap;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::readers::header;

/// The GitHub events a signed endpoint takes past its bound.
const ALWAYS_TAKEN: [&str; 3] = ["workflow_run", "pull_request", "merge_group"];

/// The delivery's event type, as its sender's header names it.
pub fn kind(headers: &HeaderMap) -> &str {
    header(headers, "x-github-event").or_else(|| header(headers, "circleci-event-type")).unwrap_or("unknown")
}

/// Whether the delivery is one a signed endpoint takes past its bound (see the module's notes).
pub fn always_taken(headers: &HeaderMap) -> bool {
    header(headers, "x-github-event").is_some_and(|e| ALWAYS_TAKEN.contains(&e))
        || header(headers, "circleci-event-type") == Some("workflow-completed")
}

/// An endpoint's deliveries being handled or waiting to be, past which the rest are refused.
pub const HANDLING_PER_ENDPOINT: usize = 64;

#[derive(Default)]
pub struct Handling(std::sync::Mutex<HashMap<String, Arc<Semaphore>>>);

impl Handling {
    /// A place for one more of the endpoint's deliveries, held until it's handled: none when every place is taken.
    pub fn take(&self, endpoint: &str) -> Option<OwnedSemaphorePermit> {
        let places = self
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(endpoint.to_string())
            .or_insert_with(|| Arc::new(Semaphore::new(HANDLING_PER_ENDPOINT)))
            .clone();
        places.try_acquire_owned().ok()
    }
}
