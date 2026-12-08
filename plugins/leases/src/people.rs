//! Calls from signed-in people (sc-10266), passed on by the control plane and the node (`_fleetlayer.dev/person/call`,
//! the dashboard's Leases page): `release {id}` ends a lease, held or waiting, for a person the access policy lets
//! close its holder's session (its owner, or an admin); `show {id}` and `list {kind?, all?}` answer as for an agent,
//! with what another person's leases claim hidden unless the policy lets this person read the holder's session; and
//! `turns {machine, on}` starts or stops a machine's turns (`turns.rs`). The
//! person is the plane's word, never the caller's.

use std::sync::Arc;

use serde_json::{Value, json};
use tokio::sync::watch;

use super::Authority;

/// The methods a person may call.
pub const METHODS: &[&str] = &["release", "show", "list", "turns"];

impl Authority {
    pub async fn person_call(self: Arc<Self>, person: &str, method: &str, args: &Value) -> Result<Value, String> {
        if !person.starts_with("person:") {
            return Err("only a person calls the leases plugin this way".into());
        }
        match method {
            "release" => self.end_for_person(person, args).await,
            // A machine's builds taking turns (sc-11020), decided by the access policy as for an agent.
            "turns" => {
                let machine = args["machine"].as_str().ok_or("give the machine")?;
                let on = args["on"].as_bool().ok_or("say on: true or false")?;
                self.set_turns(person, machine, on).await
            }
            "show" | "list" => {
                let line = json!({"op": method, "caller": person, "args": args}).to_string();
                let (progress, _) = tokio::sync::mpsc::unbounded_channel();
                let (_open, closed) = watch::channel(false);
                self.handle(&line, progress, closed).await
            }
            _ => Err(format!("a person can't call {method} here")),
        }
    }

    async fn end_for_person(self: &Arc<Self>, person: &str, args: &Value) -> Result<Value, String> {
        let id = args["id"].as_u64().ok_or("give the lease's id")?;
        let holder = {
            let engine = self.engine.lock().await;
            match engine.get(id) {
                Some(l) => l.holder.clone(),
                None if engine.ended(id).is_some() => return Err(format!("lease #{id} has already ended")),
                None => return Err(format!("no lease #{id}")),
            }
        };
        // Decided before anything changes: whoever may close the holder's session (its owner, an admin) may end
        // what it holds or waits for.
        let may =
            self.node.may_close(person, &holder).await.map_err(|e| {
                format!("couldn't ask the access policy whether you may end lease #{id}: {}", e.message)
            })?;
        if !may {
            let who = person.strip_prefix("person:").unwrap_or(person);
            return Err(format!(
                "{who} may not end lease #{id}: it's {holder}'s, and only someone who may close that session (its \
                 owner, or an admin) may end it"
            ));
        }
        let settings = self.settings.lock().await.clone();
        let mut engine = self.engine.lock().await;
        let changes = engine.end_for_person(&settings, id, person, jiff::Timestamp::now())?;
        self.changed(&mut engine, changes).await;
        tracing::info!(lease = id, %holder, %person, "a person ended a lease");
        Ok(json!({"ended": id}))
    }
}
