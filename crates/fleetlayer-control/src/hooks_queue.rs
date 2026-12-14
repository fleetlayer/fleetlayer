//! How many of an endpoint's deliveries are handled at once. A delivery is answered 200 and then handled in the
//! background; with no bound, a burst that came faster than it was handled (one waiting on the commits lock behind a
//! slow lookup) piled up tasks, each holding its parsed payload, and the control plane's memory crept up by a
//! megabyte a minute (14 Dec 2026). Past the bound, a delivery is refused with a 503 (sent again by senders that retry),
//! except a CI run's own event, which is always taken: a commit's subscriptions count its runs from them (sc-10651).

use std::collections::HashMap;
use std::sync::Arc;

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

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
