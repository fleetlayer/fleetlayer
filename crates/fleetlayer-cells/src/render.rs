//! The approved workload templates: everything a cell runs as, rendered from its status and the manager's
//! settings. Nothing else can be put in a cell's pods: the admission policy (`policy.rs`) admits a pod in a `cell-*`
//! namespace only when each of its containers matches one of these templates exactly (name, image by digest,
//! command, arguments, environment and mounts) and its volumes are the ones these templates use.
//!
//! A cell, in its namespace `cell-<name>`:
//! - the Deployment `control`: one replica, `Recreate`, so an old pod has stopped (and Litestream has made its final
//!   sync) before the new one opens the database. Its pod runs `restore` (an init container: `fleetlayer-cells
//!   cell-init`), `litestream` (a sidecar that starts before `control` and stops after it) and `control`;
//! - the volume `data-<n>` (a local volume) and the ConfigMap `cell-g<generation>` (`cell.json`: this generation's
//!   number and the generation it restores from, nothing else), named per generation so a pod can never start with
//!   an older one;
//! - the Service `control` (7600 API and links, 7601 webhooks) and network policies that deny everything else;
//! - the ServiceAccount `cell`, with no rights and no token mounted;
//! - when the release has a node image, the plane's signer: the Deployment `signer` (a node whose only plugin is
//!   `fleetlayer-plane-signer`, which holds the plane's key), its own volume `signer-state` and ServiceAccount
//!   `signer`. It reaches only control's API, joins with a one-time token the provisioner made (the Secret `signer`,
//!   with its node.yaml), and control never sees its key.
//!
//! Its namespace, the RoleBinding that lets the manager into it, and its secrets (`cell-secrets`: the admin token and
//! audit and key log keys; `cell-replica`: where its database streams to, the bucket's keys and the replica's encryption key) are
//! made by `fleetlayer-cells create` with the administrator's credentials, never by the manager, which can't read or
//! change them. So the manager decides when and on which node a cell runs and which approved release, never where its
//! database goes: the restore step writes Litestream's settings from `cell-replica` and a fixed template.

use std::collections::BTreeMap;

use k8s_openapi::api::apps::v1::Deployment;
use k8s_openapi::api::core::v1::{ConfigMap, Container, Namespace, PersistentVolumeClaim, Service, ServiceAccount};
use k8s_openapi::api::networking::v1::NetworkPolicy;
use serde_json::{Value, json};

use crate::config::{Config, Release, namespace};
use crate::crd::CellStatus;

pub const TEMPLATE_LABEL: &str = "fleetlayer.dev/template";
pub const CELL_LABEL: &str = "fleetlayer.dev/cell";
pub const GENERATION_LABEL: &str = "fleetlayer.dev/generation";
pub const SECRETS: &str = "cell-secrets";
pub const REPLICA_SECRET: &str = "cell-replica";
pub const SERVICE_ACCOUNT: &str = "cell";
pub const DB_PATH: &str = "/data/control.db";
pub const CELL_DIR: &str = "/etc/cell";
/// Litestream's settings for this generation, written by the restore step into the pod's own scratch volume.
pub const AWS_CONFIG_FILE: &str = "/tmp/aws-config";
pub const LITESTREAM_CONFIG: &str = "/tmp/litestream.yml";
pub const REPLICA_DIR: &str = "/secrets/replica";
pub const CELL_SECRETS_DIR: &str = "/secrets/cell";
pub const API_PORT: u16 = 7600;
pub const HOOKS_PORT: u16 = 7601;
/// HTTPS, ended in control itself with the cell's own certificate (docs/tls.md): the API's and the webhooks'. The
/// ingress reaches only these when `tls:` is set; 7600 and 7601 then serve only the cell's own pods and the manager.
pub const TLS_PORT: u16 = 7443;
pub const HOOKS_TLS_PORT: u16 = 7444;
/// In `cell-secrets`, written by the provisioner when `tls:` is set: the cell's API name, its webhooks' name and the
/// ACME directory, each read by control at start (`names_file`, `hooks_names_file`, `acme_directory_file`).
pub const TLS_NAMES_KEY: &str = "tls-names";
pub const TLS_HOOKS_NAMES_KEY: &str = "tls-hooks-names";
pub const ACME_DIRECTORY_KEY: &str = "acme-directory";
/// The certificate's private key: on the cell's volume, beside the database but never in it, so the replica and its
/// escrowed key never hold it.
pub const TLS_DIR: &str = "/data/tls";
/// The cell's Traefik route (an IngressRouteTCP), made by the provisioner.
pub const ROUTE: &str = "control";
/// The manager's field owner for server-side apply.
pub const FIELD_MANAGER: &str = "fleetlayer-cells";
/// The plane signer's node name, ServiceAccount, Deployment and Secret (its join token).
pub const SIGNER: &str = "signer";
/// The cell's view-only dashboard: its Deployment, Service, service account and pod template label.
pub const DASHBOARD: &str = "dashboard";
pub const DASHBOARD_PORT: u16 = 7690;
pub const SIGNER_VOLUME: &str = "signer-state";
pub const SIGNER_SECRET_DIR: &str = "/etc/signer";
/// The signer's volume, and its home in it: its node's token and state, and the signer's keys. The home is a directory
/// `signer-init` makes, private to the pod's user: a volume's root may belong to root (k3s's local-path).
pub const SIGNER_STATE: &str = "/state";
pub const SIGNER_HOME: &str = "/state/home";
/// Control's settings in a cell with a signer: written by the restore step from [`control_config`] at every start,
/// so neither the manager nor the provisioner can change them.
pub const CONTROL_CONFIG_PATH: &str = "/data/control.yaml";
/// The signer node's settings: written by `signer-init` from [`signer_node_config`] at every start, into its scratch
/// volume.
pub const SIGNER_NODE_CONFIG_PATH: &str = "/tmp/node.yaml";
/// In `cell-secrets`: the SHA-256 of the signer's join token (control adds the node with it).
pub const SIGNER_JOIN_HASH_KEY: &str = "signer-join-hash";
/// The cell's setup code's SHA-256, alone in a Secret of its own (`cell-setup`, key `setup-code-hash`): the provisioner
/// replaces it when the account service asks for a new code, which it may do with no other Secret of the cell's.
pub const SETUP_SECRET: &str = "cell-setup";
pub const SETUP_DIR: &str = "/secrets/setup";
pub const SETUP_CODE_HASH_KEY: &str = "setup-code-hash";
/// In the Secret `signer`.
pub const SIGNER_JOIN_KEY: &str = "join-token";
/// The dashboard's Secret: its view token and its public address (when the ingress gives it one).
pub const DASHBOARD_SECRET: &str = "dashboard";
pub const DASHBOARD_TOKEN_KEY: &str = "token";
/// The dashboard's public address, in its Secret and in cell-secrets (control's `dashboard_file`).
pub const DASHBOARD_URL_KEY: &str = "dashboard-url";
/// The view token's SHA-256 in cell-secrets (control's `view_token_at_start`).
pub const VIEW_TOKEN_HASH_KEY: &str = "view-token-hash";
/// Where the dashboard's pod mounts its Secret.
pub const DASHBOARD_SECRETS_DIR: &str = "/secrets/dashboard";
/// Settings the provisioner writes for the plane and keeps in step with its own, in a Secret of their own mounted whole
/// and optional: support access windows' (`support.json`, control's `support.file`; `crate::support`).
pub const PLANE_SETTINGS_SECRET: &str = "plane-settings";
pub const SUPPORT_SETTINGS_KEY: &str = "support.json";
/// The key log's witnesses, in `plane-settings` (`crate::witnesses`).
pub const WITNESSES_KEY: &str = "witnesses.json";
pub const PLANE_SETTINGS_DIR: &str = "/secrets/plane";
/// The provisioner's relay token for the cell's support windows, in a Secret no pod mounts: the plane has only its
/// hash, in the settings above.
pub const SUPPORT_RELAY_SECRET: &str = "support-relay";
pub const SUPPORT_RELAY_KEY: &str = "token";

/// Everything the manager applies for a cell. Its namespace and secrets aren't here: `fleetlayer-cells create` makes
/// those.
pub struct Rendered {
    pub service_account: ServiceAccount,
    pub config_map: ConfigMap,
    pub volume: PersistentVolumeClaim,
    pub deployment: Deployment,
    pub service: Service,
    pub network_policies: Vec<NetworkPolicy>,
    /// The plane signer's objects, when the release has a node image.
    pub signer: Option<SignerObjects>,
    /// The view-only dashboard's objects, when the release has a dashboard image.
    pub dashboard: Option<DashboardObjects>,
}

#[derive(Clone)]
pub struct DashboardObjects {
    pub service_account: ServiceAccount,
    pub deployment: Deployment,
    pub service: Service,
}

#[derive(Clone)]
pub struct SignerObjects {
    pub service_account: ServiceAccount,
    pub volume: PersistentVolumeClaim,
    pub deployment: Deployment,
}

pub fn config_map_name(generation: u64) -> String {
    format!("cell-g{generation}")
}

/// A cell's namespace, as `fleetlayer-cells create` makes it: labelled as a cell, at the restricted pod security
/// level.
pub fn namespace_object(cell: &str) -> anyhow::Result<Namespace> {
    from(json!({
        "apiVersion": "v1", "kind": "Namespace",
        "metadata": { "name": namespace(cell), "labels": {
            CELL_LABEL: cell,
            "pod-security.kubernetes.io/enforce": "restricted",
            "pod-security.kubernetes.io/enforce-version": "latest",
        }}
    }))
}

pub fn volume_name(volume: u64) -> String {
    format!("data-{volume}")
}

/// The cell's objects for its current generation. `replicas` is 0 or 1. Fails only if the status names a release
/// the settings don't approve (a release removed while cells still run it).
pub fn render(
    cell: &str,
    status: &CellStatus,
    storage: Option<&str>,
    replicas: i32,
    config: &Config,
) -> anyhow::Result<Rendered> {
    let release = config.release(&status.release).ok_or_else(|| {
        anyhow::anyhow!("cell {cell} runs {}, which isn't an approved release any more", status.release)
    })?;
    let ns = namespace(cell);
    let generation = status.generation;
    let labels = json!({ CELL_LABEL: cell, "app.kubernetes.io/name": "fleetlayer-control",
        "app.kubernetes.io/managed-by": FIELD_MANAGER });

    let service_account: ServiceAccount = from(json!({
        "apiVersion": "v1", "kind": "ServiceAccount",
        "metadata": { "name": SERVICE_ACCOUNT, "namespace": ns, "labels": labels },
        "automountServiceAccountToken": false
    }))?;

    let restore_from = status.restore_from;
    let mut data = BTreeMap::new();
    data.insert(
        "cell.json".to_string(),
        serde_json::to_string(&crate::init::CellInit { cell: cell.to_string(), generation, restore_from })?,
    );
    let config_map: ConfigMap = from(json!({
        "apiVersion": "v1", "kind": "ConfigMap",
        "metadata": { "name": config_map_name(generation), "namespace": ns, "labels": labels },
        "data": data
    }))?;

    let volume: PersistentVolumeClaim = from(json!({
        "apiVersion": "v1", "kind": "PersistentVolumeClaim",
        "metadata": { "name": volume_name(status.volume), "namespace": ns, "labels": labels },
        "spec": {
            "accessModes": ["ReadWriteOnce"],
            "storageClassName": config.storage.class,
            "resources": { "requests": { "storage": storage.unwrap_or(&config.storage.size) } }
        }
    }))?;

    let mut pod_labels = labels.clone();
    pod_labels[TEMPLATE_LABEL] = json!("control");
    pod_labels[GENERATION_LABEL] = json!(generation.to_string());
    let node_selector = match &status.pinned {
        Some(node) => json!({ "kubernetes.io/hostname": node }),
        None => json!(null),
    };
    let deployment: Deployment = from(json!({
        "apiVersion": "apps/v1", "kind": "Deployment",
        "metadata": { "name": "control", "namespace": ns, "labels": labels },
        "spec": {
            "replicas": replicas,
            "strategy": { "type": "Recreate" },
            "revisionHistoryLimit": 2,
            "selector": { "matchLabels": { CELL_LABEL: cell, TEMPLATE_LABEL: "control" } },
            "template": {
                "metadata": { "labels": pod_labels },
                "spec": pod_spec(release, generation, status.volume, node_selector, config),
            }
        }
    }))?;

    let service: Service = from(json!({
        "apiVersion": "v1", "kind": "Service",
        "metadata": { "name": "control", "namespace": ns, "labels": labels },
        "spec": {
            "selector": { CELL_LABEL: cell, TEMPLATE_LABEL: "control" },
            "ports": [
                { "name": "api", "port": API_PORT, "targetPort": "api" },
                { "name": "hooks", "port": HOOKS_PORT, "targetPort": "hooks" },
                { "name": "https", "port": TLS_PORT, "targetPort": "https" },
                { "name": "hooks-https", "port": HOOKS_TLS_PORT, "targetPort": "hooks-https" },
            ]
        }
    }))?;

    let signer = match &release.node {
        Some(node_image) => Some(signer_objects(cell, &ns, release, node_image, replicas, config)?),
        None => None,
    };
    let dashboard = match &release.dashboard {
        Some(image) => Some(dashboard_objects(cell, &ns, image, replicas)?),
        None => None,
    };
    Ok(Rendered {
        service_account,
        config_map,
        volume,
        deployment,
        service,
        network_policies: network_policies(&ns, &labels, config, signer.is_some(), dashboard.is_some())?,
        signer,
        dashboard,
    })
}

/// The plane signer: one pod, stopped and started with the cell (`replicas`), on a volume of its own that nothing else
/// may mount. Its node.yaml and join token come from the Secret `signer`, which only the provisioner (or `create`)
/// writes, so the manager can't choose what the node runs.
fn signer_objects(
    cell: &str,
    ns: &str,
    release: &Release,
    node_image: &str,
    replicas: i32,
    config: &Config,
) -> anyhow::Result<SignerObjects> {
    let labels = json!({ CELL_LABEL: cell, "app.kubernetes.io/name": "fleetlayer-plane-signer",
        "app.kubernetes.io/managed-by": FIELD_MANAGER });
    let service_account: ServiceAccount = from(json!({
        "apiVersion": "v1", "kind": "ServiceAccount",
        "metadata": { "name": SIGNER, "namespace": ns, "labels": labels },
        "automountServiceAccountToken": false
    }))?;
    let volume: PersistentVolumeClaim = from(json!({
        "apiVersion": "v1", "kind": "PersistentVolumeClaim",
        "metadata": { "name": SIGNER_VOLUME, "namespace": ns, "labels": labels },
        "spec": {
            "accessModes": ["ReadWriteOnce"],
            "storageClassName": config.storage.class,
            "resources": { "requests": { "storage": "64Mi" } }
        }
    }))?;
    let mut pod_labels = labels.clone();
    pod_labels[TEMPLATE_LABEL] = json!(SIGNER);
    let deployment: Deployment = from(json!({
        "apiVersion": "apps/v1", "kind": "Deployment",
        "metadata": { "name": SIGNER, "namespace": ns, "labels": labels },
        "spec": {
            "replicas": replicas,
            "strategy": { "type": "Recreate" },
            "revisionHistoryLimit": 2,
            "selector": { "matchLabels": { CELL_LABEL: cell, TEMPLATE_LABEL: SIGNER } },
            "template": {
                "metadata": { "labels": pod_labels },
                "spec": signer_pod_spec(release, node_image),
            }
        }
    }))?;
    Ok(SignerObjects { service_account, volume, deployment })
}

/// The cell's view-only dashboard: one pod of its own (never in control's), stopped and started with the cell, no
/// volume, no Secret, its settings in the pod spec ([`dashboard_config`]). It reaches control's API and nothing else;
/// the ingress namespaces reach it on [`DASHBOARD_PORT`].
fn dashboard_objects(cell: &str, ns: &str, image: &str, replicas: i32) -> anyhow::Result<DashboardObjects> {
    let labels = json!({ CELL_LABEL: cell, "app.kubernetes.io/name": "fleetlayer-dashboard",
        "app.kubernetes.io/managed-by": FIELD_MANAGER });
    let service_account: ServiceAccount = from(json!({
        "apiVersion": "v1", "kind": "ServiceAccount",
        "metadata": { "name": DASHBOARD, "namespace": ns, "labels": labels },
        "automountServiceAccountToken": false
    }))?;
    let mut pod_labels = labels.clone();
    pod_labels[TEMPLATE_LABEL] = json!(DASHBOARD);
    let deployment: Deployment = from(json!({
        "apiVersion": "apps/v1", "kind": "Deployment",
        "metadata": { "name": DASHBOARD, "namespace": ns, "labels": labels },
        "spec": {
            "replicas": replicas,
            "strategy": { "type": "Recreate" },
            "revisionHistoryLimit": 2,
            "selector": { "matchLabels": { CELL_LABEL: cell, TEMPLATE_LABEL: DASHBOARD } },
            "template": {
                "metadata": { "labels": pod_labels },
                "spec": dashboard_pod_spec(image),
            }
        }
    }))?;
    let service: Service = from(json!({
        "apiVersion": "v1", "kind": "Service",
        "metadata": { "name": DASHBOARD, "namespace": ns, "labels": labels },
        "spec": {
            "selector": { CELL_LABEL: cell, TEMPLATE_LABEL: DASHBOARD },
            "ports": [{ "name": "web", "port": DASHBOARD_PORT, "targetPort": "web" }]
        }
    }))?;
    Ok(DashboardObjects { service_account, deployment, service })
}

fn dashboard_pod_spec(image: &str) -> Value {
    json!({
        "serviceAccountName": DASHBOARD,
        "automountServiceAccountToken": false,
        "enableServiceLinks": false,
        "terminationGracePeriodSeconds": 10,
        "securityContext": {
            "runAsNonRoot": true, "runAsUser": 65532, "runAsGroup": 65532, "fsGroup": 65532,
            // Kubelet's default ("Always") makes every file on the volume group-readable at each mount, and the keys
            // there must stay 600: a loosened TLS key gets reported, a loosened relay key stops the start (sc-12349).
            "fsGroupChangePolicy": "OnRootMismatch",
            "seccompProfile": { "type": "RuntimeDefault" }
        },
        "containers": [{
            "name": DASHBOARD,
            "image": image,
            "command": ["fleetlayer-dashboard", "serve"],
            "env": [{ "name": "FLEETLAYER_DASHBOARD_CONFIG", "value": dashboard_config() }],
            "volumeMounts": [{ "name": DASHBOARD_SECRET, "mountPath": DASHBOARD_SECRETS_DIR, "readOnly": true }],
            "ports": [{ "name": "web", "containerPort": DASHBOARD_PORT }],
            "readinessProbe": { "httpGet": { "path": "/healthz", "port": "web" }, "periodSeconds": 10 },
            "securityContext": {
                "allowPrivilegeEscalation": false,
                "readOnlyRootFilesystem": true,
                "capabilities": { "drop": ["ALL"] }
            },
            "resources": { "requests": { "cpu": "10m", "memory": "16Mi" }, "limits": { "memory": "128Mi" } }
        }],
        // Optional: a cell made before dashboards had a Secret still starts, and says sign-in isn't set up yet.
        "volumes": [{ "name": DASHBOARD_SECRET,
            "secret": { "secretName": DASHBOARD_SECRET, "defaultMode": 0o440, "optional": true } }]
    })
}

/// The dashboard's settings, the same for every cell on a release: view-only, reading the cell's control plane by its
/// Service with the view token in its Secret, and signing in browsers the plane's owner paired (docs/browser-keys.md)
/// on the address in that Secret. Until the Secret has an address, it says sign-in isn't set up yet.
pub fn dashboard_config() -> String {
    json!({
        "listen": format!("0.0.0.0:{DASHBOARD_PORT}"),
        "control": {
            "url": format!("http://control:{API_PORT}"),
            "token_file": format!("{DASHBOARD_SECRETS_DIR}/{DASHBOARD_TOKEN_KEY}"),
        },
        "base_url_file": format!("{DASHBOARD_SECRETS_DIR}/{DASHBOARD_URL_KEY}"),
        "view_only": true,
        "browser_keys": true,
    })
    .to_string()
}

/// The signer's pod: `signer-init` (the tools image) puts the join token where the node can replace it with its own
/// token, once; then the node, whose only plugin is the plane signer. Every value is the same for every cell on a
/// release, so the admission policy pins it exactly.
fn signer_pod_spec(release: &Release, node_image: &str) -> Value {
    let restricted = json!({
        "allowPrivilegeEscalation": false,
        "readOnlyRootFilesystem": true,
        "capabilities": { "drop": ["ALL"] }
    });
    let mounts = json!([
        { "name": "state", "mountPath": SIGNER_STATE },
        { "name": "signer", "mountPath": SIGNER_SECRET_DIR, "readOnly": true },
        { "name": "tmp", "mountPath": "/tmp" },
    ]);
    json!({
        "serviceAccountName": SIGNER,
        "automountServiceAccountToken": false,
        "enableServiceLinks": false,
        "terminationGracePeriodSeconds": 30,
        "securityContext": {
            "runAsNonRoot": true, "runAsUser": 65532, "runAsGroup": 65532, "fsGroup": 65532,
            // Kubelet's default ("Always") makes every file on the volume group-readable at each mount, and the keys
            // there must stay 600: a loosened TLS key gets reported, a loosened relay key stops the start (sc-12349).
            "fsGroupChangePolicy": "OnRootMismatch",
            "seccompProfile": { "type": "RuntimeDefault" }
        },
        "initContainers": [{
            "name": "signer-init",
            "image": release.tools,
            "command": ["fleetlayer-cells", "signer-init", "--node-config", SIGNER_NODE_CONFIG_PATH],
            "volumeMounts": mounts,
            "securityContext": restricted,
            "resources": { "requests": { "cpu": "10m", "memory": "16Mi" }, "limits": { "memory": "64Mi" } }
        }],
        "containers": [{
            "name": "node",
            "image": node_image,
            "command": ["fleetlayer-node", "--config", SIGNER_NODE_CONFIG_PATH, "run"],
            "env": [{ "name": "HOME", "value": SIGNER_HOME }],
            "volumeMounts": mounts,
            "securityContext": restricted,
            "resources": { "requests": { "cpu": "10m", "memory": "32Mi" }, "limits": { "memory": "256Mi" } }
        }],
        "volumes": [
            { "name": "state", "persistentVolumeClaim": { "claimName": SIGNER_VOLUME } },
            { "name": "signer", "secret": { "secretName": SIGNER, "defaultMode": 0o440 } },
            { "name": "tmp", "emptyDir": { "sizeLimit": "16Mi" } },
        ]
    })
}

/// The signer's node.yaml, built into the tools image so the release pins it: a node named `signer` whose only plugin
/// is the plane signer, linking to the cell's control plane by its Service.
pub fn signer_node_config() -> String {
    format!(
        "name: {SIGNER}\n\
         socket: /tmp/node/node.sock\n\
         control:\n  url: ws://control:{API_PORT}/v1/link\n  token_file: {SIGNER_HOME}/node-token\n\
         mcp_server: false\n\
         typing_fallback: false\n\
         plugins:\n  - name: plane-signer\n    command: fleetlayer-plane-signer\n    grants: [plane.sign]\n    config: {{ await_init: true }}\n"
    )
}

/// The key transparency log's key, in `cell-secrets`.
pub const KEY_LOG_KEY: &str = "key-log-key";

/// The cell's control.yaml, built into the tools image so the release pins it: the plane signer, pinned from its
/// first card, added at start with the join token whose hash is in `cell-secrets`; summaries and session names sealed;
/// the key log keyed from `cell-secrets`, and the plane refusing to start without that key; the key log's witnesses and
/// support windows from the files the provisioner writes (none and off while they aren't there); people's device chains
/// kept, and approvals only from a device on the deciding person's chain, never the cell's admin token or command line
/// (sc-10981; kept in the database once on, so a cell can't run without it again), under an access policy only a root
/// admin signs, so nobody running the cell can drop an `ask:` rule.
pub fn control_config() -> String {
    format!(
        "plane_signer: {{ node: {SIGNER}, plugin: plane-signer, id: first }}\n\
         join_at_start:\n  - {{ node: {SIGNER}, token_hash_file: {CELL_SECRETS_DIR}/{SIGNER_JOIN_HASH_KEY} }}\n\
         setup_code_hash_file: {SETUP_DIR}/{SETUP_CODE_HASH_KEY}\n\
         dashboard_file: {CELL_SECRETS_DIR}/{DASHBOARD_URL_KEY}\n\
         view_token_at_start: {{ name: {DASHBOARD}, token_hash_file: {CELL_SECRETS_DIR}/{VIEW_TOKEN_HASH_KEY} }}\n\
         tls:\n  names_file: {CELL_SECRETS_DIR}/{TLS_NAMES_KEY}\n  hooks_names_file: {CELL_SECRETS_DIR}/{TLS_HOOKS_NAMES_KEY}\n  \
         acme_directory_file: {CELL_SECRETS_DIR}/{ACME_DIRECTORY_KEY}\n  listen: 0.0.0.0:{TLS_PORT}\n  \
         hooks_listen: 0.0.0.0:{HOOKS_TLS_PORT}\n  dir: {TLS_DIR}\n\
         sealed_summaries: true\n\
         sealed_names: true\n\
         key_log_key_file: {CELL_SECRETS_DIR}/{KEY_LOG_KEY}\n\
         key_log_required: true\n\
         key_log_witnesses_file: {PLANE_SETTINGS_DIR}/{WITNESSES_KEY}\n\
         support: {{ file: {PLANE_SETTINGS_DIR}/{SUPPORT_SETTINGS_KEY} }}\n\
         signed_policy: true\n\
         device_chains: true\n\
         chain_approvals: true\n"
    )
}

/// The cell's Traefik route: its API's and its webhooks' names, each passed through untouched (Traefik reads only the
/// name a client asks for) to control's HTTPS ports. The `fleetlayer-cells-routes` admission policy admits a route in
/// a cell's namespace only in exactly this shape, with that cell's own names.
pub fn route_object(cell: &str, tls: &crate::config::Tls) -> Value {
    let names = tls.names(cell);
    json!({
        "apiVersion": "traefik.io/v1alpha1", "kind": "IngressRouteTCP",
        "metadata": { "name": ROUTE, "namespace": crate::config::namespace(cell),
                      "labels": { CELL_LABEL: cell } },
        "spec": {
            "entryPoints": [tls.entry_point],
            "routes": [
                { "match": format!("HostSNI(`{}`)", names.api),
                  "services": [{ "name": "control", "port": TLS_PORT }] },
                { "match": format!("HostSNI(`{}`)", names.hooks),
                  "services": [{ "name": "control", "port": HOOKS_TLS_PORT }] },
            ],
            "tls": { "passthrough": true }
        }
    })
}

fn from<T: serde::de::DeserializeOwned>(v: Value) -> anyhow::Result<T> {
    Ok(serde_json::from_value(v)?)
}

/// The pod: the only pod a cell runs. Every value in it is the same for every cell on a release, apart from the
/// volume and ConfigMap names and the node it's pinned to, so the admission policy can pin the rest exactly.
fn pod_spec(release: &Release, generation: u64, volume: u64, node_selector: Value, config: &Config) -> Value {
    let restricted = json!({
        "allowPrivilegeEscalation": false,
        "readOnlyRootFilesystem": true,
        "capabilities": { "drop": ["ALL"] }
    });
    // No keys in the environment: the AWS SDK gets them from `fleetlayer-cells s3-credentials` (the settings the
    // restore step writes), which reads the mounted Secret each time, so renewed credentials need no restart.
    let aws_env = json!([
        { "name": "AWS_CONFIG_FILE", "value": AWS_CONFIG_FILE },
        { "name": "AWS_SHARED_CREDENTIALS_FILE", "value": AWS_CONFIG_FILE },
        { "name": "AWS_EC2_METADATA_DISABLED", "value": "true" },
    ]);
    let tools_mounts = json!([
        { "name": "data", "mountPath": "/data" },
        { "name": "cell", "mountPath": CELL_DIR, "readOnly": true },
        { "name": "replica", "mountPath": REPLICA_DIR, "readOnly": true },
        { "name": "tmp", "mountPath": "/tmp" },
    ]);
    let res = &config.resources;
    let mut spec = json!({
        "serviceAccountName": SERVICE_ACCOUNT,
        "automountServiceAccountToken": false,
        "enableServiceLinks": false,
        "terminationGracePeriodSeconds": 60,
        "securityContext": {
            "runAsNonRoot": true, "runAsUser": 65532, "runAsGroup": 65532, "fsGroup": 65532,
            // Kubelet's default ("Always") makes every file on the volume group-readable at each mount, and the keys
            // there must stay 600: a loosened TLS key gets reported, a loosened relay key stops the start (sc-12349).
            "fsGroupChangePolicy": "OnRootMismatch",
            "seccompProfile": { "type": "RuntimeDefault" }
        },
        "initContainers": [
            {
                "name": "restore",
                "image": release.tools,
                "command": ["fleetlayer-cells", "cell-init"],
                "env": aws_env,
                "volumeMounts": tools_mounts,
                "securityContext": restricted,
                "resources": { "requests": { "cpu": "10m", "memory": "32Mi" }, "limits": { "memory": "256Mi" } }
            },
            {
                // A native sidecar: it starts before `control` and stops after it, so its final sync has every write.
                "name": "litestream",
                "image": release.tools,
                "restartPolicy": "Always",
                // Settings the restore step wrote, with no ${VAR} expansion: nothing in them comes from the manager.
                "command": ["litestream", "replicate", "-config", LITESTREAM_CONFIG, "-no-expand-env"],
                "env": aws_env,
                "volumeMounts": tools_mounts,
                "securityContext": restricted,
                "resources": { "requests": { "cpu": "10m", "memory": "32Mi" }, "limits": { "memory": "128Mi" } }
            }
        ],
        "containers": [{
            "name": "control",
            "image": release.control,
            "ports": [
                { "name": "api", "containerPort": API_PORT },
                { "name": "hooks", "containerPort": HOOKS_PORT },
                { "name": "https", "containerPort": TLS_PORT },
                { "name": "hooks-https", "containerPort": HOOKS_TLS_PORT },
            ],
            "env": [
                { "name": "FLEETLAYER_CONTROL_DB", "value": DB_PATH },
                { "name": "FLEETLAYER_CONTROL_ADMIN_TOKEN_FILE", "value": format!("{CELL_SECRETS_DIR}/admin-token") },
                { "name": "FLEETLAYER_CONTROL_AUDIT_KEY_FILE", "value": format!("{CELL_SECRETS_DIR}/audit-key") },
            ],
            "volumeMounts": [
                { "name": "data", "mountPath": "/data" },
                { "name": "cell-secrets", "mountPath": CELL_SECRETS_DIR, "readOnly": true },
            ],
            "readinessProbe": { "httpGet": { "path": "/healthz", "port": "api" }, "periodSeconds": 5 },
            "livenessProbe": { "httpGet": { "path": "/livez", "port": "api" }, "periodSeconds": 20 },
            "securityContext": restricted,
            "resources": {
                "requests": { "cpu": res.cpu, "memory": res.memory },
                "limits": { "memory": res.memory_limit }
            }
        }],
        "volumes": [
            { "name": "data", "persistentVolumeClaim": { "claimName": volume_name(volume) } },
            { "name": "cell", "configMap": { "name": config_map_name(generation) } },
            { "name": "replica", "secret": { "secretName": REPLICA_SECRET } },
            { "name": "cell-secrets", "secret": { "secretName": SECRETS } },
            { "name": "tmp", "emptyDir": { "sizeLimit": "64Mi" } },
        ]
    });
    if release.node.is_some() {
        // With a signer, control gets settings of its own: written by the restore step from the tools image.
        spec["initContainers"][0]["command"] =
            json!(["fleetlayer-cells", "cell-init", "--control-config", CONTROL_CONFIG_PATH]);
        spec["containers"][0]["env"]
            .as_array_mut()
            .expect("env is a list")
            .push(json!({ "name": "FLEETLAYER_CONTROL_CONFIG", "value": CONTROL_CONFIG_PATH }));
        // The setup code's hash, which the provisioner may replace: optional, so a cell made before it starts too.
        spec["containers"][0]["volumeMounts"]
            .as_array_mut()
            .expect("mounts are a list")
            .push(json!({ "name": "setup", "mountPath": SETUP_DIR, "readOnly": true }));
        spec["volumes"]
            .as_array_mut()
            .expect("volumes are a list")
            .push(json!({ "name": "setup", "secret": { "secretName": SETUP_SECRET, "optional": true } }));
        // The settings the provisioner writes for the plane (the key log's witnesses, support windows'), only once there
        // are some: optional too.
        spec["containers"][0]["volumeMounts"]
            .as_array_mut()
            .expect("mounts are a list")
            .push(json!({ "name": PLANE_SETTINGS_SECRET, "mountPath": PLANE_SETTINGS_DIR, "readOnly": true }));
        spec["volumes"]
            .as_array_mut()
            .expect("volumes are a list")
            .push(json!({ "name": PLANE_SETTINGS_SECRET, "secret": { "secretName": PLANE_SETTINGS_SECRET, "optional": true } }));
    }
    if !node_selector.is_null() {
        spec["nodeSelector"] = node_selector;
    }
    spec
}

fn network_policies(
    ns: &str,
    labels: &Value,
    config: &Config,
    signer: bool,
    dashboard: bool,
) -> anyhow::Result<Vec<NetworkPolicy>> {
    let deny: NetworkPolicy = from(json!({
        "apiVersion": "networking.k8s.io/v1", "kind": "NetworkPolicy",
        "metadata": { "name": "default-deny", "namespace": ns, "labels": labels },
        "spec": { "podSelector": {}, "policyTypes": ["Ingress", "Egress"] }
    }))?;
    let from_ns =
        |name: &str| json!({ "namespaceSelector": { "matchLabels": { "kubernetes.io/metadata.name": name } } });
    let mut ingress = vec![json!({
        "from": [from_ns(&config.manager_namespace)],
        "ports": [{ "protocol": "TCP", "port": API_PORT }]
    })];
    if signer {
        ingress.push(json!({
            "from": [{ "podSelector": { "matchLabels": { TEMPLATE_LABEL: SIGNER } } }],
            "ports": [{ "protocol": "TCP", "port": API_PORT }]
        }));
    }
    if dashboard {
        ingress.push(json!({
            "from": [{ "podSelector": { "matchLabels": { TEMPLATE_LABEL: DASHBOARD } } }],
            "ports": [{ "protocol": "TCP", "port": API_PORT }]
        }));
    }
    if !config.network.ingress_namespaces.is_empty() {
        // With `tls:` the ingress passes connections through to the cell's own HTTPS and never reaches plain HTTP,
        // which would show it node tokens and links.
        let (api, hooks) = if config.tls.is_some() { (TLS_PORT, HOOKS_TLS_PORT) } else { (API_PORT, HOOKS_PORT) };
        ingress.push(json!({
            "from": config.network.ingress_namespaces.iter().map(|n| from_ns(n)).collect::<Vec<_>>(),
            "ports": [{ "protocol": "TCP", "port": api }, { "protocol": "TCP", "port": hooks }]
        }));
    }
    let dns = json!({
        "to": [{ "namespaceSelector": { "matchLabels": { "kubernetes.io/metadata.name": "kube-system" } },
                 "podSelector": { "matchLabels": { "k8s-app": "kube-dns" } } }],
        "ports": [{ "protocol": "UDP", "port": 53 }, { "protocol": "TCP", "port": 53 }]
    });
    let mut egress = vec![dns.clone()];
    for e in &config.network.egress {
        let mut block = json!({ "cidr": e.cidr });
        if !e.except.is_empty() {
            block["except"] = json!(e.except);
        }
        egress.push(json!({
            "to": [{ "ipBlock": block }],
            "ports": e.ports.iter().map(|p| json!({ "protocol": "TCP", "port": p })).collect::<Vec<_>>()
        }));
    }
    let allow: NetworkPolicy = from(json!({
        "apiVersion": "networking.k8s.io/v1", "kind": "NetworkPolicy",
        "metadata": { "name": "control", "namespace": ns, "labels": labels },
        "spec": {
            "podSelector": { "matchLabels": { TEMPLATE_LABEL: "control" } },
            "policyTypes": ["Ingress", "Egress"],
            "ingress": ingress,
            "egress": egress
        }
    }))?;
    let mut policies = vec![deny, allow];
    if dashboard {
        // The dashboard reads control's API; only the ingress namespaces reach it.
        let sources: Vec<Value> = config.network.ingress_namespaces.iter().map(|n| from_ns(n)).collect();
        policies.push(from(json!({
            "apiVersion": "networking.k8s.io/v1", "kind": "NetworkPolicy",
            "metadata": { "name": DASHBOARD, "namespace": ns, "labels": labels },
            "spec": {
                "podSelector": { "matchLabels": { TEMPLATE_LABEL: DASHBOARD } },
                "policyTypes": ["Ingress", "Egress"],
                "ingress": if sources.is_empty() { json!([]) } else {
                    json!([{ "from": sources, "ports": [{ "protocol": "TCP", "port": DASHBOARD_PORT }] }])
                },
                "egress": [dns.clone(), {
                    "to": [{ "podSelector": { "matchLabels": { TEMPLATE_LABEL: "control" } } }],
                    "ports": [{ "protocol": "TCP", "port": API_PORT }]
                }]
            }
        }))?);
    }
    if signer {
        // The signer talks to control's API and nothing else, and nothing talks to it.
        policies.push(from(json!({
            "apiVersion": "networking.k8s.io/v1", "kind": "NetworkPolicy",
            "metadata": { "name": SIGNER, "namespace": ns, "labels": labels },
            "spec": {
                "podSelector": { "matchLabels": { TEMPLATE_LABEL: SIGNER } },
                "policyTypes": ["Ingress", "Egress"],
                "ingress": [],
                "egress": [dns, {
                    "to": [{ "podSelector": { "matchLabels": { TEMPLATE_LABEL: "control" } } }],
                    "ports": [{ "protocol": "TCP", "port": API_PORT }]
                }]
            }
        }))?);
    }
    Ok(policies)
}

/// A container as the admission policy sees it: one line with everything that decides what it does. The policy's
/// CEL builds the same line from each container of a pod and admits the pod only if every line is one the
/// parameters list (`policy::params`). Keep the two in step: the policy tests in CI run the real CEL against pods
/// rendered here.
pub fn signature(c: &Container) -> String {
    // Every string is prefixed with its length in characters (CEL's size() counts characters too) and every list
    // with its count, so the line is unambiguous: no value can carry a separator that splits it into two fields or
    // folds one environment variable into another's value. SIGNATURE_CEL in policy.rs builds the same line.
    fn s(v: &str) -> String {
        format!("{}:{}", v.chars().count(), v)
    }
    fn list(v: &[String]) -> String {
        format!("{}#{}", v.len(), v.iter().map(|x| s(x)).collect::<String>())
    }
    let env = c.env.as_deref().unwrap_or_default();
    let env = format!(
        "{}#{}",
        env.len(),
        env.iter()
            .map(|e| match e.value_from.as_ref().and_then(|f| f.secret_key_ref.as_ref()) {
                Some(r) => format!("{}<{}{}", s(&e.name), s(&r.name), s(&r.key)),
                None => format!("{}={}", s(&e.name), s(e.value.as_deref().unwrap_or_default())),
            })
            .collect::<String>()
    );
    let mounts = c.volume_mounts.as_deref().unwrap_or_default();
    let mounts = format!(
        "{}#{}",
        mounts.len(),
        mounts
            .iter()
            .map(|m| format!("{}{}{}", s(&m.name), s(&m.mount_path), if m.read_only == Some(true) { "r" } else { "w" }))
            .collect::<String>()
    );
    format!(
        "{}{}{}{}{}{}{}",
        s(&c.name),
        s(c.image.as_deref().unwrap_or_default()),
        list(c.command.as_deref().unwrap_or_default()),
        list(c.args.as_deref().unwrap_or_default()),
        env,
        mounts,
        s(c.restart_policy.as_deref().unwrap_or_default())
    )
}

/// Every container signature a release's pods may have.
/// Each container of a release's pod, by name, with its signature line, in the pod's order.
pub fn release_signatures(release: &Release, config: &Config) -> Vec<(String, String)> {
    let status = CellStatus { release: release.name.clone(), generation: 1, volume: 1, ..Default::default() };
    let r = render("x", &status, None, 1, &Config { releases: vec![release.clone()], ..config.clone() })
        .expect("a listed release renders");
    let mut pods = vec![r.deployment];
    pods.extend(r.signer.map(|s| s.deployment));
    pods.extend(r.dashboard.map(|d| d.deployment));
    pods.into_iter()
        .flat_map(|d| {
            let spec = d.spec.and_then(|s| s.template.spec).expect("the template has a pod");
            spec.init_containers.unwrap_or_default().into_iter().chain(spec.containers)
        })
        .map(|c| (c.name.clone(), signature(&c)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::tests::sample;

    fn status(generation: u64, restore_from: Option<u64>) -> CellStatus {
        CellStatus { release: "0.5.0".into(), generation, volume: 2, restore_from, ..Default::default() }
    }

    #[test]
    fn a_cell_renders_with_its_generation_volume_and_replica_path() {
        let c = sample();
        let r = render("acme", &status(3, Some(2)), None, 1, &c).unwrap();
        assert_eq!(r.config_map.metadata.namespace.as_deref(), Some("cell-acme"));
        assert_eq!(r.config_map.metadata.name.as_deref(), Some("cell-g3"));
        let data = r.config_map.data.unwrap();
        // Only the generation numbers: where the database goes isn't the manager's to say.
        assert_eq!(data.keys().collect::<Vec<_>>(), vec!["cell.json"]);
        let init: crate::init::CellInit = serde_json::from_str(&data["cell.json"]).unwrap();
        assert_eq!((init.generation, init.restore_from), (3, Some(2)));
        assert_eq!(r.volume.metadata.name.as_deref(), Some("data-2"));
        let d = r.deployment.spec.unwrap();
        assert_eq!(d.replicas, Some(1));
        assert_eq!(d.strategy.unwrap().type_.as_deref(), Some("Recreate"));
        let pod = d.template.spec.unwrap();
        assert_eq!(pod.automount_service_account_token, Some(false));
        assert_eq!(d.template.metadata.unwrap().labels.unwrap()[GENERATION_LABEL], "3");
        let vols = pod.volumes.unwrap();
        assert_eq!(vols[0].persistent_volume_claim.as_ref().unwrap().claim_name, "data-2");
        assert_eq!(vols[1].config_map.as_ref().unwrap().name, "cell-g3");
    }

    /// Every pod with a volume of its own keeps its files' modes across mounts: kubelet's default re-chown makes them
    /// group-readable, and the TLS and relay keys must stay 600 (sc-12349).
    #[test]
    fn every_pod_keeps_its_files_private_across_mounts() {
        let mut c = sample();
        c.releases[0].dashboard = Some(format!("registry.example/fleetlayer/node@sha256:{}", "6".repeat(64)));
        c.releases[0].node = Some(format!("registry.example/fleetlayer/node@sha256:{}", "5".repeat(64)));
        let r = render("acme", &status(1, None), None, 1, &c).unwrap();
        let pods = [
            r.deployment.spec.unwrap().template.spec.unwrap(),
            r.signer.expect("a signer").deployment.spec.unwrap().template.spec.unwrap(),
            r.dashboard.expect("a dashboard").deployment.spec.unwrap().template.spec.unwrap(),
        ];
        for pod in pods {
            let sc = pod.security_context.expect("a pod security context");
            assert_eq!(sc.fs_group, Some(65532));
            assert_eq!(sc.fs_group_change_policy.as_deref(), Some("OnRootMismatch"));
        }
    }

    #[test]
    fn a_namespace_is_labelled_as_a_cell_at_the_restricted_level() {
        let ns = namespace_object("acme").unwrap();
        assert_eq!(ns.metadata.name.as_deref(), Some("cell-acme"));
        let labels = ns.metadata.labels.unwrap();
        assert_eq!(labels["pod-security.kubernetes.io/enforce"], "restricted");
        assert_eq!(labels[CELL_LABEL], "acme");
    }

    #[test]
    fn the_replica_secret_never_reaches_control_and_the_cell_secrets_never_reach_litestream() {
        let r = render("acme", &status(1, None), None, 1, &sample()).unwrap();
        let pod = r.deployment.spec.unwrap().template.spec.unwrap();
        let mounts = |c: &Container| -> Vec<String> {
            c.volume_mounts.clone().unwrap_or_default().into_iter().map(|m| m.name).collect()
        };
        for c in pod.init_containers.unwrap() {
            assert!(!mounts(&c).contains(&"cell-secrets".to_string()), "{}", c.name);
        }
        assert!(!mounts(&pod.containers[0]).contains(&"replica".to_string()));
    }

    #[test]
    fn signatures_are_the_same_for_every_cell_on_a_release() {
        let c = sample();
        let sigs: Vec<String> = release_signatures(&c.releases[0], &c).into_iter().map(|(_, s)| s).collect();
        assert_eq!(sigs.len(), 3);
        for (cell, st) in [("a", status(1, None)), ("b", status(7, Some(5)))] {
            let st = CellStatus { pinned: Some("n2".into()), ..st };
            let r = render(cell, &st, Some("5Gi"), 1, &c).unwrap();
            let pod = r.deployment.spec.unwrap().template.spec.unwrap();
            let got: Vec<String> =
                pod.init_containers.unwrap().iter().chain(pod.containers.iter()).map(signature).collect();
            assert_eq!(got, sigs);
        }
        assert!(sigs[0].starts_with("7:restore105:registry.example/fleetlayer/cells@sha256:2222"), "{}", sigs[0]);
        assert!(sigs[1].ends_with("6:Always"), "{}", sigs[1]);
    }

    #[test]
    fn network_policy_lets_in_only_the_manager_and_the_ingress() {
        let r = render("acme", &status(1, None), None, 1, &sample()).unwrap();
        let allow = serde_json::to_value(&r.network_policies[1]).unwrap();
        let text = allow.to_string();
        assert!(text.contains("fleetlayer-cells") && text.contains("\"ingress\""));
        assert_eq!(allow["spec"]["egress"].as_array().unwrap().len(), 2);
        assert_eq!(allow["spec"]["egress"][1]["to"][0]["ipBlock"]["except"][0], "10.0.0.0/8");
    }

    #[test]
    fn a_retired_release_is_an_error_not_a_guess() {
        let st = CellStatus { release: "0.1.0".into(), generation: 1, volume: 1, ..Default::default() };
        let e = render("acme", &st, None, 1, &sample()).err().unwrap().to_string();
        assert!(e.contains("isn't an approved release"), "{e}");
    }

    #[test]
    fn a_release_with_a_dashboard_image_runs_a_view_only_dashboard_in_a_pod_of_its_own() {
        let mut c = sample();
        assert!(render("acme", &status(1, None), None, 1, &c).unwrap().dashboard.is_none());
        c.releases[0].dashboard = Some(format!("registry.example/fleetlayer/node@sha256:{}", "6".repeat(64)));
        let r = render("acme", &status(1, None), None, 1, &c).unwrap();
        let d = r.dashboard.clone().expect("a dashboard");
        assert_eq!(d.deployment.metadata.name.as_deref(), Some(DASHBOARD));
        let pod = d.deployment.spec.unwrap().template.spec.unwrap();
        assert_eq!(pod.service_account_name.as_deref(), Some(DASHBOARD));
        let volumes = serde_json::to_value(pod.volumes.as_ref().unwrap()).unwrap();
        assert_eq!(volumes.as_array().unwrap().len(), 1, "only its own Secret");
        assert_eq!(volumes[0]["secret"]["secretName"], DASHBOARD_SECRET);
        assert_eq!(volumes[0]["secret"]["optional"], true, "a cell without one still starts");
        assert!(pod.init_containers.is_none());
        let web = &pod.containers[0];
        assert_eq!(web.command.as_deref(), Some(&["fleetlayer-dashboard".to_string(), "serve".to_string()][..]));
        let settings: Value = serde_json::from_str(&dashboard_config()).unwrap();
        assert_eq!(settings["view_only"], true);
        assert!(settings.get("signin").is_none() && settings.get("login_file").is_none(), "no shared login");
        assert_eq!(settings["browser_keys"], true, "browsers the owner paired sign in");
        assert_eq!(settings["control"]["token_file"], "/secrets/dashboard/token");
        assert_eq!(settings["base_url_file"], "/secrets/dashboard/dashboard-url");
        assert_eq!(web.volume_mounts.as_ref().unwrap()[0].mount_path, DASHBOARD_SECRETS_DIR);
        assert_eq!(web.env.as_ref().unwrap()[0].value.as_deref(), Some(dashboard_config().as_str()));
        let service = serde_json::to_value(&d.service).unwrap();
        assert_eq!(service["spec"]["ports"][0]["port"], DASHBOARD_PORT);
        let policies: Vec<Value> = r.network_policies.iter().map(|p| serde_json::to_value(p).unwrap()).collect();
        assert!(policies[1]["spec"]["ingress"].to_string().contains(DASHBOARD), "control lets the dashboard in");
        let own = policies.iter().find(|p| p["metadata"]["name"] == DASHBOARD).expect("the dashboard's policy");
        assert_eq!(own["spec"]["egress"][1]["ports"][0]["port"], API_PORT, "it reaches control's API only");
        assert_eq!(own["spec"]["ingress"][0]["ports"][0]["port"], DASHBOARD_PORT);
        let lines: Vec<String> = release_signatures(&c.releases[0], &c).into_iter().map(|(n, _)| n).collect();
        assert_eq!(lines, ["restore", "litestream", "control", "dashboard"]);
        // Every pod's lines together: each container's name once, so no line takes another's key in the policy.
        c.releases[0].node = Some(format!("registry.example/fleetlayer/node@sha256:{}", "5".repeat(64)));
        let lines: Vec<String> = release_signatures(&c.releases[0], &c).into_iter().map(|(n, _)| n).collect();
        let unique: std::collections::BTreeSet<_> = lines.iter().collect();
        assert_eq!(unique.len(), lines.len(), "{lines:?}");
    }

    /// A release with a node image runs the plane signer beside control: its own account and volume, its node.yaml from
    /// the Secret signer, and a network policy that lets it reach only control's API. Its two lines join the release's.
    #[test]
    fn a_release_with_a_node_image_runs_the_signer() {
        let mut c = sample();
        let plain = render("acme", &status(1, None), None, 1, &c).unwrap();
        assert!(plain.signer.is_none());
        let control = |r: &Rendered| {
            serde_json::to_value(r.deployment.spec.as_ref().unwrap().template.spec.as_ref().unwrap()).unwrap()
        };
        assert!(!control(&plain).to_string().contains("FLEETLAYER_CONTROL_CONFIG"), "no settings without a signer");
        c.releases[0].node = Some(format!("registry.example/fleetlayer/node@sha256:{}", "5".repeat(64)));
        let r = render("acme", &status(1, None), None, 1, &c).unwrap();
        let s = r.signer.clone().expect("a signer");
        assert_eq!(s.volume.metadata.name.as_deref(), Some(SIGNER_VOLUME));
        let pod = s.deployment.spec.unwrap().template.spec.unwrap();
        assert_eq!(pod.service_account_name.as_deref(), Some(SIGNER));
        let node = &pod.containers[0];
        assert_eq!(node.command.as_ref().unwrap()[..3], ["fleetlayer-node", "--config", SIGNER_NODE_CONFIG_PATH]);
        // Control's settings come from the restore step (the tools image), never from a Secret.
        let spec = control(&r);
        assert_eq!(
            spec["initContainers"][0]["command"],
            json!(["fleetlayer-cells", "cell-init", "--control-config", CONTROL_CONFIG_PATH])
        );
        assert!(spec["containers"][0]["env"].to_string().contains(CONTROL_CONFIG_PATH));
        let names: Vec<_> = pod.volumes.unwrap().iter().map(|v| v.name.clone()).collect();
        assert_eq!(names, ["state", "signer", "tmp"]);
        let policies: Vec<Value> = r.network_policies.iter().map(|p| serde_json::to_value(p).unwrap()).collect();
        assert_eq!(policies.len(), 3);
        assert_eq!(policies[2]["spec"]["egress"][1]["ports"][0]["port"], API_PORT);
        assert!(policies[1]["spec"]["ingress"].to_string().contains(SIGNER), "control lets the signer in");
        let lines: Vec<String> = release_signatures(&c.releases[0], &c).into_iter().map(|(n, _)| n).collect();
        assert_eq!(lines, ["restore", "litestream", "control", "signer-init", "node"]);
        // The settings it's given: a node with one plugin, the signer, linking to its own cell's control plane.
        let node_yaml = signer_node_config();
        assert!(node_yaml.contains("ws://control:7600/v1/link") && node_yaml.contains("grants: [plane.sign]"));
        assert!(node_yaml.contains("await_init: true"), "it waits for its owner's recovery key");
        assert!(control_config().contains("id: first") && control_config().contains("join_at_start"));
        assert!(control_config().contains("setup_code_hash_file: /secrets/setup/setup-code-hash"));
        assert!(control_config().contains("dashboard_file: /secrets/cell/dashboard-url"));
        assert!(control_config().contains("sealed_summaries: true\nsealed_names: true"));
        assert!(control_config().contains(
            "key_log_key_file: /secrets/cell/key-log-key\nkey_log_required: true\n\
             key_log_witnesses_file: /secrets/plane/witnesses.json\n"
        ));
        assert!(control_config().contains("token_hash_file: /secrets/cell/view-token-hash"));
        assert!(control_config().contains("support: { file: /secrets/plane/support.json }"));
        assert!(
            control_config().contains("signed_policy: true\ndevice_chains: true\nchain_approvals: true"),
            "a cell approves only from people's chains, under a policy only a root admin signs (sc-10981)"
        );
    }

    #[test]
    fn a_signature_cant_be_matched_by_moving_separators() {
        use k8s_openapi::api::core::v1::EnvVar;
        let var = |n: &str, v: &str| EnvVar { name: n.into(), value: Some(v.into()), ..Default::default() };
        let two = Container { name: "c".into(), env: Some(vec![var("A", "1"), var("B", "2")]), ..Default::default() };
        let folded = Container { name: "c".into(), env: Some(vec![var("A", "1,B=2")]), ..Default::default() };
        assert_ne!(signature(&two), signature(&folded));
        let args = |v: &[&str]| Some(v.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        let apart = Container { name: "c".into(), command: args(&["a", "b"]), ..Default::default() };
        let joined = Container { name: "c".into(), command: args(&["a b"]), ..Default::default() };
        assert_ne!(signature(&apart), signature(&joined));
        let moved = Container { name: "c".into(), command: args(&["a"]), args: args(&["b"]), ..Default::default() };
        assert_ne!(signature(&apart), signature(&moved));
    }

    #[test]
    fn with_tls_the_ingress_reaches_only_https_and_each_cell_routes_its_own_names() {
        let mut c = sample();
        c.network.ingress_namespaces = vec!["kube-system".into()];
        let ingress_ports = |c: &crate::config::Config| -> Vec<i64> {
            let policies = network_policies("cell-acme", &json!({}), c, false, false).unwrap();
            let allow = serde_json::to_value(&policies[1]).unwrap();
            allow["spec"]["ingress"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|r| {
                    r["from"][0]["namespaceSelector"]["matchLabels"]["kubernetes.io/metadata.name"] == "kube-system"
                })
                .flat_map(|r| r["ports"].as_array().unwrap().iter().map(|p| p["port"].as_i64().unwrap()))
                .collect()
        };
        assert_eq!(ingress_ports(&c), [7600, 7601]);
        c.tls = Some(crate::config::Tls {
            zone: "cells.example.com".into(),
            acme_directory: "https://acme.example/dir".into(),
            entry_point: "websecure".into(),
        });
        assert_eq!(ingress_ports(&c), [7443, 7444], "never plain HTTP from the ingress");
        let route = route_object("acme", c.tls.as_ref().unwrap());
        assert_eq!(route["metadata"]["namespace"], "cell-acme");
        assert_eq!(route["spec"]["tls"]["passthrough"], true);
        assert_eq!(route["spec"]["routes"][0]["match"], "HostSNI(`acme.cells.example.com`)");
        assert_eq!(route["spec"]["routes"][0]["services"][0]["port"], 7443);
        assert_eq!(route["spec"]["routes"][1]["match"], "HostSNI(`acme.hooks.cells.example.com`)");
        assert_eq!(route["spec"]["routes"][1]["services"][0]["port"], 7444);
        let control = control_config();
        assert!(control.contains("names_file: /secrets/cell/tls-names"), "{control}");
        assert!(control.contains("listen: 0.0.0.0:7443") && control.contains("dir: /data/tls"), "{control}");
    }
}
