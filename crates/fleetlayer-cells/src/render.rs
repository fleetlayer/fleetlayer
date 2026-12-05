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
//! - the ServiceAccount `cell`, with no rights and no token mounted.
//!
//! Its namespace, the RoleBinding that lets the manager into it, and its secrets (`cell-secrets`: the admin token and
//! audit key; `cell-replica`: where its database streams to, the bucket's keys and the replica's encryption key) are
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
/// The manager's field owner for server-side apply.
pub const FIELD_MANAGER: &str = "fleetlayer-cells";

/// Everything the manager applies for a cell. Its namespace and secrets aren't here: `fleetlayer-cells create` makes
/// those.
pub struct Rendered {
    pub service_account: ServiceAccount,
    pub config_map: ConfigMap,
    pub volume: PersistentVolumeClaim,
    pub deployment: Deployment,
    pub service: Service,
    pub network_policies: Vec<NetworkPolicy>,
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
            ]
        }
    }))?;

    Ok(Rendered {
        service_account,
        config_map,
        volume,
        deployment,
        service,
        network_policies: network_policies(&ns, &labels, config)?,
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
    if !node_selector.is_null() {
        spec["nodeSelector"] = node_selector;
    }
    spec
}

fn network_policies(ns: &str, labels: &Value, config: &Config) -> anyhow::Result<Vec<NetworkPolicy>> {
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
    if !config.network.ingress_namespaces.is_empty() {
        ingress.push(json!({
            "from": config.network.ingress_namespaces.iter().map(|n| from_ns(n)).collect::<Vec<_>>(),
            "ports": [{ "protocol": "TCP", "port": API_PORT }, { "protocol": "TCP", "port": HOOKS_PORT }]
        }));
    }
    let mut egress = vec![json!({
        "to": [{ "namespaceSelector": { "matchLabels": { "kubernetes.io/metadata.name": "kube-system" } },
                 "podSelector": { "matchLabels": { "k8s-app": "kube-dns" } } }],
        "ports": [{ "protocol": "UDP", "port": 53 }, { "protocol": "TCP", "port": 53 }]
    })];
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
    Ok(vec![deny, allow])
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
    let spec = r.deployment.spec.and_then(|s| s.template.spec).expect("the template has a pod");
    spec.init_containers
        .unwrap_or_default()
        .iter()
        .chain(spec.containers.iter())
        .map(|c| (c.name.clone(), signature(c)))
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
}
