//! A node's hello on its link: its token, its keys against their pins and its proof of its sign key (sc-10329,
//! sc-10343).

use super::*;

impl FromNode {
    /// A node's hello: its keys checked against their pins, then welcomed.
    pub(super) async fn hello(&self, p: Value) -> Result<Value, RpcError> {
        let (app, tenant) = (&self.app, self.tenant.as_str());
        // Only a link whose token is still the node's may pin keys: after a join (which drops the sign key's pin) a
        // link of the old token is closed, and until then it mustn't pin a key of its own (sc-10329). Checked here,
        // and again in the statement that pins the sign key, so a join in between can't slip past.
        let tokens = app.links.link_tokens_of(self.conn);
        let mut current = false;
        for h in &tokens {
            if token_still_valid(&app.db, tenant, &self.node, h).await.map_err(RpcError::internal)? {
                current = true;
                break;
            }
        }
        if !current {
            return Err(RpcError::refused("this link's token is no longer the node's: link again with its new token"));
        }
        let h: Hello = params(p)?;
        let (contract, _agreed) = settle_link(&h).map_err(|m| m.rpc_error("control plane", "node"))?;
        let x = &h.public_key;
        if !crate::node_tokens::valid_public_key(x) || x.starts_with("age1pq1") {
            return Err(RpcError::invalid_params("publicKey isn't an age X25519 recipient"));
        }
        db::check_key(&app.db, tenant, &self.node, x)
            .await
            .map_err(RpcError::internal)?
            .map_err(RpcError::key_refused)?;
        let key = &h.pq_public_key;
        if !key.starts_with("age1pq1") || key.len() > 4096 {
            return Err(RpcError::invalid_params("pqPublicKey isn't an age post-quantum recipient"));
        }
        db::check_pq_key(&app.db, tenant, &self.node, key)
            .await
            .map_err(RpcError::internal)?
            .map_err(RpcError::key_refused)?;
        // The age keys are public: only a signature over this link's challenge proves the node's keys are behind the
        // hello (sc-10343). Once a node has proved its sign key, a hello without a proof is refused; before that it
        // may be a build that can't make one, and must still link to update.
        let challenge = self.challenge.lock().unwrap_or_else(|e| e.into_inner()).take();
        let proven = match (&h.sign_key, &h.sign_key_proof) {
            (Some(key), Some(proof)) => {
                let challenge = challenge.ok_or_else(|| {
                    RpcError::refused("signKeyProof signs this link's challenge: ask for it first (link/challenge)")
                })?;
                fleetlayer_secrets::workload::verify_hello(proof, &challenge, &h.public_key, &h.pq_public_key, key)
                    .map_err(RpcError::key_refused)?;
                true
            }
            _ if db::sign_key_proven(&app.db, tenant, &self.node).await.map_err(RpcError::internal)? => {
                return Err(RpcError::key_refused(
                    "this node proves its sign key in its hello, and this hello doesn't: it can't be the node's. A node \
                     rolled back to a build from before proofs, or that lost its sign key, links again once it joins \
                     with a join token or is enrolled again (node add)",
                ));
            }
            _ => false,
        };
        if let Some(key) = &h.sign_key {
            fleetlayer_secrets::workload::public_key(key)
                .map_err(|_| RpcError::invalid_params("signKey isn't an Ed25519 key in base64url"))?;
            db::check_sign_key_for(&app.db, tenant, &self.node, key, Some(&tokens))
                .await
                .map_err(RpcError::internal)?
                .map_err(RpcError::key_refused)?;
        }
        if proven {
            db::set_sign_key_proven(&app.db, tenant, &self.node).await.map_err(RpcError::internal)?;
        }
        // A node that seals its own names: recorded for good, and refused while the policy names some of its
        // sessions and not others, which the plane couldn't hold for it (sc-10086).
        crate::route::seals_transcripts(&app.db, tenant, &self.node, h.sealed_transcripts)
            .await
            .map_err(RpcError::internal)?;
        crate::authz::record_node_sealing(&app.db, tenant, &self.node, h.sealed_names)
            .await
            .map_err(RpcError::internal)?;
        crate::session_rules::note_checking(tenant, &self.node, h.checks_session_rules);
        if h.sealed_names {
            let policy = app.authz.policy(&app.db, tenant).await.map_err(RpcError::internal)?;
            if let Some(why) = policy.blocks_sealing_on(&self.node) {
                return Err(RpcError::refused(why));
            }
        }
        db::node_seen(&app.db, tenant, &self.node, &h.machine, &h.user, &h.version, h.commit.as_deref())
            .await
            .map_err(RpcError::internal)?;
        app.links.contracts.lock().await.insert((tenant.to_string(), self.node.clone()), contract.clone());
        {
            let mut caps = app.links.capacity.lock().await;
            let key = (tenant.to_string(), self.node.clone());
            match h.capacity.clone().filter(|c| !c.is_empty() && c.check().is_ok()) {
                Some(c) => caps.insert(key, c),
                None => caps.remove(&key),
            };
        }
        // Bundles owed to or by this node while one side was offline: ask each source that's online to seal
        // a fresh copy for each target that's online.
        let (app2, tenant2, me) = (app.clone(), tenant.to_string(), self.node.clone());
        let watched = h.windows.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(2)).await;
            send_owed(&app2, &tenant2, &me).await;
            // Windows it's in or watches: open ones, and closed ones it hasn't confirmed.
            if let Err(e) = crate::windows::on_link(&app2, &tenant2, &me, &watched).await {
                tracing::warn!(node = me, "telling a node about role windows: {e}");
            }
            // The fleet's instructions, again: it may have been opted out, or its files edited, meanwhile.
            crate::instructions::push_to(&app2, &tenant2, &me).await;
            // The outside agents' addresses, which a node with names sealed sends to the plane unsealed (sc-12802).
            crate::outside_waiting::push_addresses(&app2, &tenant2, &me, true).await;
        });
        // The node's link from here, before its welcome goes out, so nothing sent to the node then finds no link.
        if let Some(peer) = self.peer.get() {
            let key = (tenant.to_string(), self.node.clone());
            let old = app.links.nodes.lock().await.insert(key, NodeConn { peer: peer.clone(), conn: self.conn });
            if old.is_some_and(|o| o.conn != self.conn) {
                tracing::info!(node = %self.node, "a new link replaces the old one");
            }
        }
        app.links.welcomed(self.conn);
        app.links.fleet_touched();
        answer(&Welcome {
            node: self.node.clone(),
            sealed_names: crate::route::names_sealed(),
            plane_version: Some(fleetlayer_protocol::build::VERSION.to_string()),
            plane_commit: fleetlayer_protocol::build::commit().map(str::to_string),
            contract: Some(contract),
        })
    }
}
