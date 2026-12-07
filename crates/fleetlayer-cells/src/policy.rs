//! What installs the cell manager, and what limits it: `fleetlayer-cells install` prints these objects for
//! `kubectl apply`, by whoever administers the cluster (never by the manager itself).
//!
//! **Its rights.** Cluster-wide, the manager may only read and update `Cell` resources and read nodes. Everything
//! else it does inside a cell's namespace, through a RoleBinding that `fleetlayer-cells create` makes there with the
//! administrator's credentials, to the role `fleetlayer-cells-cell`: the objects of one cell, never Secrets, RBAC,
//! namespaces or pod creation of its own. It can't make that binding itself, so it can't reach a namespace that isn't
//! a cell's.
//!
//! **Two ValidatingAdmissionPolicies**, enforced by the API server whatever the manager asks:
//!
//! - **`fleetlayer-cells-templates`**: a pod in a `cell-*` namespace is admitted only if its containers are exactly one
//!   approved release's `restore`, `litestream` and `control`, in that order, each matching its template line
//!   (`render::signature`: name, image by digest, command, arguments, environment, mounts), with no field that would
//!   change what they do or what they can reach (no exec or remote-host probes, lifecycle hooks, envFrom, subPath,
//!   termination message from logs or from another file, shared process namespace, host namespaces, DNS overrides),
//!   running as the `cell` service account with no token, and mounting only the volumes the templates use. So neither
//!   the manager nor a stolen copy of its token can run an image CI didn't build, or get a cell's secrets into a
//!   container, a log or a status it can read. The approved lines are parameters in a ConfigMap in
//!   `fleetlayer-cells-policy`, a namespace the manager can't write.
//! - **`fleetlayer-cells-scope`**: belt and braces for the rights above: the manager's writes stay in `cell-*`
//!   namespaces and on `Cell` resources, and its Services are plain ClusterIP ones (no external IPs, node ports or
//!   load balancers).
//!
//! What a cell's database is streamed to, and with which keys, is in the cell's `cell-replica` Secret, which the
//! restore step turns into Litestream's settings: the manager only says which generation runs.

use serde_json::{Value, json};

use crate::config::{Config, NAMESPACE_PREFIX};
use crate::render;

pub const POLICY_NAMESPACE: &str = "fleetlayer-cells-policy";
pub const PARAMS: &str = "fleetlayer-cells-templates";
pub const SERVICE_ACCOUNT: &str = "manager";
/// The Secret (in the manager's namespace) the heartbeat token comes from, and where the manager's pod mounts it:
/// `heartbeat.token_file: /secrets/heartbeat/token` reads its `token` key.
pub const HEARTBEAT_SECRET: &str = "fleetlayer-cells-heartbeat";
pub const HEARTBEAT_DIR: &str = "/secrets/heartbeat";
pub const CELL_ROLE: &str = "fleetlayer-cells-cell";
/// The provisioner's service account, and its rights inside each cell's namespace (the cell's Secrets).
pub const PROVISIONER: &str = "provisioner";
pub const PROVISIONER_CELL_ROLE: &str = "fleetlayer-cells-provisioner-cell";
/// The Secret holding the key cells' credentials are made from, mounted into the provisioner only.
pub const PROVISIONER_KEY_SECRET: &str = "fleetlayer-cells-provisioner";

pub fn provisioner_user(config: &Config) -> String {
    format!("system:serviceaccount:{}:{PROVISIONER}", config.manager_namespace)
}

pub fn manager_user(config: &Config) -> String {
    format!("system:serviceaccount:{}:{SERVICE_ACCOUNT}", config.manager_namespace)
}

/// The admission policy's parameters: each approved release's three container lines, as `r<n>.<container>`.
pub fn params(config: &Config) -> Value {
    let mut data = serde_json::Map::new();
    for (n, release) in config.releases.iter().enumerate() {
        for (name, sig) in render::release_signatures(release, config) {
            data.insert(format!("r{n:03}.{name}"), json!(sig));
        }
    }
    json!({
        "apiVersion": "v1", "kind": "ConfigMap",
        "metadata": { "name": PARAMS, "namespace": POLICY_NAMESPACE },
        "data": data
    })
}

/// The CEL that builds a container's line: the same as `render::signature`.
// The line render::signature builds, in CEL: every string prefixed with its size, every list with its count.
const SIGNATURE_CEL: &str = "string(c.name.size()) + ':' + c.name \
    + (has(c.image) ? string(c.image.size()) + ':' + c.image : '0:') \
    + (has(c.command) ? string(c.command.size()) + '#' + c.command.map(x, string(x.size()) + ':' + x).join('') \
        : '0#') \
    + (has(c.args) ? string(c.args.size()) + '#' + c.args.map(x, string(x.size()) + ':' + x).join('') : '0#') \
    + (has(c.env) ? string(c.env.size()) + '#' + c.env.map(e, string(e.name.size()) + ':' + e.name \
        + ((has(e.valueFrom) && has(e.valueFrom.secretKeyRef)) \
            ? '<' + string(e.valueFrom.secretKeyRef.name.size()) + ':' + e.valueFrom.secretKeyRef.name \
                + string(e.valueFrom.secretKeyRef.key.size()) + ':' + e.valueFrom.secretKeyRef.key \
            : '=' + (has(e.value) ? string(e.value.size()) + ':' + e.value : '0:'))).join('') : '0#') \
    + (has(c.volumeMounts) ? string(c.volumeMounts.size()) + '#' + c.volumeMounts.map(m, \
        string(m.name.size()) + ':' + m.name + string(m.mountPath.size()) + ':' + m.mountPath \
        + ((has(m.readOnly) && m.readOnly) ? 'r' : 'w')).join('') : '0#') \
    + (has(c.restartPolicy) ? string(c.restartPolicy.size()) + ':' + c.restartPolicy : '0:')";

/// A probe that only asks the container itself over HTTP: no command run in it, no other host.
fn probe_ok(p: &str) -> String {
    format!(
        "(!has(c.{p}) || (has(c.{p}.httpGet) && !has(c.{p}.httpGet.host) && !has(c.{p}.exec) \
         && !has(c.{p}.tcpSocket) && !has(c.{p}.grpc)))"
    )
}

pub fn templates_policy() -> Value {
    let containers = "(has(object.spec.initContainers) ? object.spec.initContainers : []) + object.spec.containers";
    // A control pod: one release's three lines, in order (the prefix of a `<r>.control` key names the release). A
    // signer pod: one release's two (`<r>.signer-init`, `<r>.node`). A dashboard pod: one release's one.
    let release = "variables.kind == 'dashboard' \
        ? params.data.exists(k, k.endsWith('.dashboard') && variables.signatures == [params.data[k]]) \
        : variables.kind == 'signer' \
        ? params.data.exists(k, k.endsWith('.node') \
            && (k.substring(0, k.size() - 5) + '.signer-init') in params.data \
            && variables.signatures == [params.data[k.substring(0, k.size() - 5) + '.signer-init'], params.data[k]]) \
        : params.data.exists(k, k.endsWith('.control') \
            && (k.substring(0, k.size() - 8) + '.restore') in params.data \
            && (k.substring(0, k.size() - 8) + '.litestream') in params.data \
            && variables.signatures == [params.data[k.substring(0, k.size() - 8) + '.restore'], \
                params.data[k.substring(0, k.size() - 8) + '.litestream'], params.data[k]])";
    let fields = format!(
        "variables.containers.all(c, !has(c.envFrom) && !has(c.lifecycle) && !has(c.volumeDevices) \
         && {} && {} && {} \
         && (!has(c.terminationMessagePolicy) || c.terminationMessagePolicy == 'File') \
         && (!has(c.terminationMessagePath) || c.terminationMessagePath == '/dev/termination-log') \
         && (!has(c.volumeMounts) || c.volumeMounts.all(m, !has(m.subPath) && !has(m.subPathExpr))))",
        probe_ok("livenessProbe"),
        probe_ok("readinessProbe"),
        probe_ok("startupProbe")
    );
    let pod = "!(has(object.spec.hostNetwork) && object.spec.hostNetwork) \
        && !(has(object.spec.hostPID) && object.spec.hostPID) \
        && !(has(object.spec.hostIPC) && object.spec.hostIPC) \
        && !(has(object.spec.shareProcessNamespace) && object.spec.shareProcessNamespace) \
        && !has(object.spec.hostAliases) && !has(object.spec.dnsConfig) \
        && (!has(object.spec.dnsPolicy) || object.spec.dnsPolicy == 'ClusterFirst') \
        && !has(object.spec.runtimeClassName) && !has(object.spec.resourceClaims) \
        && !has(object.spec.imagePullSecrets) \
        && (request.operation != 'CREATE' || !has(object.spec.nodeName))";
    // Each kind of pod mounts only its own: a control pod never the signer's volume or Secret, a signer pod never the
    // cell's secrets, replica or database, a dashboard pod only its own Secret (its view token and address).
    let volumes = "!has(object.spec.volumes) || (variables.kind == 'dashboard' ? object.spec.volumes.all(v, \
        v.name == 'dashboard' && has(v.secret) && v.secret.secretName == 'dashboard' && !has(v.secret.items)) \
      : variables.kind == 'signer' ? object.spec.volumes.all(v, \
        (v.name == 'state' && has(v.persistentVolumeClaim) && v.persistentVolumeClaim.claimName == 'signer-state') \
        || (v.name == 'signer' && has(v.secret) && v.secret.secretName == 'signer' && !has(v.secret.items)) \
        || (v.name == 'tmp' && has(v.emptyDir))) \
      : object.spec.volumes.all(v, \
        (v.name == 'data' && has(v.persistentVolumeClaim) && v.persistentVolumeClaim.claimName.matches('^data-[0-9]+$')) \
        || (v.name == 'cell' && has(v.configMap) && v.configMap.name.matches('^cell-g[0-9]+$') \
            && !has(v.configMap.items)) \
        || (v.name == 'replica' && has(v.secret) && v.secret.secretName == 'cell-replica' && !has(v.secret.items)) \
        || (v.name == 'cell-secrets' && has(v.secret) && v.secret.secretName == 'cell-secrets' \
            && !has(v.secret.items)) \
        || (v.name == 'setup' && has(v.secret) && v.secret.secretName == 'cell-setup' && !has(v.secret.items)) \
        || (v.name == 'tmp' && has(v.emptyDir))))";
    json!({
        "apiVersion": "admissionregistration.k8s.io/v1", "kind": "ValidatingAdmissionPolicy",
        "metadata": { "name": PARAMS },
        "spec": {
            "failurePolicy": "Fail",
            "paramKind": { "apiVersion": "v1", "kind": "ConfigMap" },
            "matchConstraints": { "resourceRules": [{
                "apiGroups": [""], "apiVersions": ["v1"], "operations": ["CREATE", "UPDATE"],
                "resources": ["pods", "pods/ephemeralcontainers"]
            }]},
            "matchConditions": [{
                "name": "in-a-cell",
                "expression": format!("request.namespace.startsWith('{NAMESPACE_PREFIX}')")
            }],
            "variables": [
                // A pod labelled signer or dashboard is that kind; any other is held to control's rules.
                { "name": "kind", "expression": format!("(has(object.metadata.labels) \
                    && '{TEMPLATE}' in object.metadata.labels \
                    && object.metadata.labels['{TEMPLATE}'] in ['signer', 'dashboard']) \
                    ? object.metadata.labels['{TEMPLATE}'] : 'control'",
                    TEMPLATE = render::TEMPLATE_LABEL) },
                { "name": "containers", "expression": containers },
                { "name": "signatures", "expression": format!("variables.containers.map(c, {SIGNATURE_CEL})") },
            ],
            "validations": [
                { "expression": "!has(request.subResource) || request.subResource != 'ephemeralcontainers'",
                  "message": "a cell's pods take no ephemeral containers" },
                { "expression": release,
                  "messageExpression": "'a cell\\'s pod runs exactly one approved release\\'s restore, litestream \
                      and control (or, labelled signer, its signer-init and node; labelled dashboard, its dashboard), in that \
                      order; lines not \
                      approved: ' + \
                      variables.signatures.filter(s, !params.data.exists(k, params.data[k] == s)).join('; ')" },
                { "expression": fields,
                  "message": "a cell's containers take no envFrom, lifecycle hooks, volume devices, subPath mounts, \
                      probes other than HTTP to themselves, or termination message other than the default file" },
                { "expression": "has(object.spec.serviceAccountName) \
                      && object.spec.serviceAccountName == (variables.kind == 'control' ? 'cell' : variables.kind) \
                      && has(object.spec.automountServiceAccountToken) && !object.spec.automountServiceAccountToken",
                  "message": "a cell's pod runs as the service account cell (a signer pod: signer, a dashboard pod: \
                      dashboard), with no token \
                      mounted" },
                { "expression": pod,
                  "message": "a cell's pod uses no host namespaces, shared process namespace, host aliases, DNS \
                      settings, runtime class, resource claims, pull secrets or node name of its own" },
                { "expression": volumes,
                  "message": "a cell's pod mounts only its volume data-<n>, its cell-g<n> ConfigMap, cell-replica, \
                      cell-secrets and an emptyDir, whole; a signer pod only signer-state, the Secret signer and an \
                      emptyDir; a dashboard pod only the Secret dashboard" },
            ]
        }
    })
}

pub fn templates_binding() -> Value {
    json!({
        "apiVersion": "admissionregistration.k8s.io/v1", "kind": "ValidatingAdmissionPolicyBinding",
        "metadata": { "name": PARAMS },
        "spec": {
            "policyName": PARAMS,
            "validationActions": ["Deny"],
            "paramRef": { "name": PARAMS, "namespace": POLICY_NAMESPACE, "parameterNotFoundAction": "Deny" }
        }
    })
}

pub fn scope_policy(config: &Config) -> Value {
    let where_ =
        format!("request.namespace.startsWith('{NAMESPACE_PREFIX}') || request.resource.group == 'fleetlayer.dev'");
    let services = "request.resource.resource != 'services' || request.operation == 'DELETE' \
        || ((!has(object.spec.type) || object.spec.type == 'ClusterIP') && !has(object.spec.externalIPs))";
    // A claim the manager makes is empty: never a clone of another claim or a snapshot (which could copy the signer's
    // keys into control's pod, or the database into the signer's), never bound to a volume it names. The signer's
    // claim it never deletes: it holds the plane's keys, which nothing else does.
    let claims = format!(
        "request.resource.resource != 'persistentvolumeclaims' \
         || (request.operation == 'DELETE' ? request.name != '{signer}' \
             : (!has(object.spec.dataSource) && !has(object.spec.dataSourceRef) \
                && (!has(object.spec.volumeName) || (request.operation == 'UPDATE' && has(oldObject.spec.volumeName) \
                    && oldObject.spec.volumeName == object.spec.volumeName))))",
        signer = crate::render::SIGNER_VOLUME
    );
    json!({
        "apiVersion": "admissionregistration.k8s.io/v1", "kind": "ValidatingAdmissionPolicy",
        "metadata": { "name": "fleetlayer-cells-scope" },
        "spec": {
            "failurePolicy": "Fail",
            "matchConstraints": { "resourceRules": [{
                "apiGroups": ["*"], "apiVersions": ["*"], "operations": ["CREATE", "UPDATE", "DELETE"],
                "resources": ["*/*"]
            }]},
            "matchConditions": [{
                "name": "is-the-manager",
                "expression": format!("request.userInfo.username == '{}'", manager_user(config))
            }],
            "validations": [
                { "expression": where_,
                  "message": "the cell manager changes only what's in cell-* namespaces, and Cells" },
                { "expression": services,
                  "message": "the cell manager's Services are ClusterIP ones, with no external IPs" },
                { "expression": claims,
                  "message": "the cell manager's volume claims start empty (no data source or volume of their own), \
                      and it never deletes the signer's" },
            ]
        }
    })
}

pub fn scope_binding() -> Value {
    json!({
        "apiVersion": "admissionregistration.k8s.io/v1", "kind": "ValidatingAdmissionPolicyBinding",
        "metadata": { "name": "fleetlayer-cells-scope" },
        "spec": { "policyName": "fleetlayer-cells-scope", "validationActions": ["Deny"] }
    })
}

/// The manager's rights across the cluster: Cells, and reading nodes. Nothing else.
pub fn cluster_role() -> Value {
    json!({
        "apiVersion": "rbac.authorization.k8s.io/v1", "kind": "ClusterRole",
        "metadata": { "name": "fleetlayer-cells-manager" },
        "rules": [
            { "apiGroups": ["fleetlayer.dev"], "resources": ["cells", "cells/status"],
              "verbs": ["get", "list", "watch", "patch", "update"] },
            { "apiGroups": [""], "resources": ["nodes"], "verbs": ["get", "list", "watch"] },
        ]
    })
}

/// Its rights inside one cell's namespace, bound there by `fleetlayer-cells create`: the objects a cell's templates
/// make, and deleting its pods (a failover). No Secrets, no pods of its own, no RBAC, no reading anything it didn't
/// make.
pub fn cell_role() -> Value {
    let make = ["create", "patch", "delete"];
    json!({
        "apiVersion": "rbac.authorization.k8s.io/v1", "kind": "ClusterRole",
        "metadata": { "name": CELL_ROLE },
        "rules": [
            { "apiGroups": [""], "resources": ["pods"], "verbs": ["get", "list", "watch", "delete"] },
            { "apiGroups": [""], "resources": ["configmaps", "persistentvolumeclaims"],
              "verbs": ["get", "list", "create", "patch", "delete"] },
            { "apiGroups": [""], "resources": ["serviceaccounts", "services"], "verbs": make },
            { "apiGroups": ["apps"], "resources": ["deployments"], "verbs": make },
            { "apiGroups": ["networking.k8s.io"], "resources": ["networkpolicies"], "verbs": make },
        ]
    })
}

/// The RoleBinding that lets the manager into one cell's namespace.
pub fn cell_role_binding(config: &Config, cell: &str) -> Value {
    json!({
        "apiVersion": "rbac.authorization.k8s.io/v1", "kind": "RoleBinding",
        "metadata": { "name": "fleetlayer-cells-manager", "namespace": crate::config::namespace(cell) },
        "roleRef": { "apiGroup": "rbac.authorization.k8s.io", "kind": "ClusterRole", "name": CELL_ROLE },
        "subjects": [{ "kind": "ServiceAccount", "name": SERVICE_ACCOUNT, "namespace": config.manager_namespace }]
    })
}

/// The RoleBinding that lets the provisioner write one cell's Secrets (renewing its credentials).
pub fn provisioner_role_binding(config: &Config, cell: &str) -> Value {
    json!({
        "apiVersion": "rbac.authorization.k8s.io/v1", "kind": "RoleBinding",
        "metadata": { "name": "fleetlayer-cells-provisioner", "namespace": crate::config::namespace(cell) },
        "roleRef": { "apiGroup": "rbac.authorization.k8s.io", "kind": "ClusterRole", "name": PROVISIONER_CELL_ROLE },
        "subjects": [{ "kind": "ServiceAccount", "name": PROVISIONER, "namespace": config.manager_namespace }]
    })
}

/// The provisioner's rights across the cluster: making namespaces and Cells, and binding the two cell roles in a
/// namespace it made. Its policy (below) keeps each to cells' names and shapes. It can't delete anything.
pub fn provisioner_cluster_role() -> Value {
    json!({
        "apiVersion": "rbac.authorization.k8s.io/v1", "kind": "ClusterRole",
        "metadata": { "name": "fleetlayer-cells-provisioner" },
        "rules": [
            { "apiGroups": [""], "resources": ["namespaces"], "verbs": ["get", "create"] },
            // patch only to suspend or resume a cell (its suspensions): its policy refuses any other change.
            { "apiGroups": ["fleetlayer.dev"], "resources": ["cells"], "verbs": ["get", "list", "create", "patch"] },
            { "apiGroups": ["rbac.authorization.k8s.io"], "resources": ["rolebindings"], "verbs": ["create"] },
            { "apiGroups": ["rbac.authorization.k8s.io"], "resources": ["clusterroles"], "verbs": ["bind"],
              "resourceNames": [CELL_ROLE, PROVISIONER_CELL_ROLE] },
        ]
    })
}

/// Its rights inside one cell's namespace: that cell's five Secrets. Not listing, not deleting.
pub fn provisioner_cell_role() -> Value {
    json!({
        "apiVersion": "rbac.authorization.k8s.io/v1", "kind": "ClusterRole",
        "metadata": { "name": PROVISIONER_CELL_ROLE },
        "rules": [
            { "apiGroups": [""], "resources": ["secrets"], "verbs": ["get"],
              "resourceNames": [crate::render::SECRETS, crate::render::REPLICA_SECRET, crate::render::SIGNER,
                                crate::render::SETUP_SECRET, crate::render::DASHBOARD_SECRET] },
            // Only the replica's credentials (renewed) and the setup code (a new one for the account service) change
            // after a cell is made: the signer's join token and the control plane's Secret stay as they were written.
            { "apiGroups": [""], "resources": ["secrets"], "verbs": ["patch"],
              "resourceNames": [crate::render::REPLICA_SECRET, crate::render::SETUP_SECRET] },
            // RBAC can't limit a create by name: the provisioner's policy allows only those five.
            { "apiGroups": [""], "resources": ["secrets"], "verbs": ["create"] },
        ]
    })
}

/// What the provisioner may write: cells' namespaces with their labels, the two bindings each holds (to exactly the
/// manager and the provisioner), the cell's five Secrets, and new Cells.
pub fn provisioner_policy(config: &Config) -> Value {
    let manager = format!(
        "object.roleRef.name == '{CELL_ROLE}' && object.subjects.size() == 1 \
         && object.subjects[0].kind == 'ServiceAccount' && object.subjects[0].name == '{SERVICE_ACCOUNT}' \
         && object.subjects[0].namespace == '{ns}'",
        ns = config.manager_namespace
    );
    let provisioner = format!(
        "object.roleRef.name == '{PROVISIONER_CELL_ROLE}' && object.subjects.size() == 1 \
         && object.subjects[0].kind == 'ServiceAccount' && object.subjects[0].name == '{PROVISIONER}' \
         && object.subjects[0].namespace == '{ns}'",
        ns = config.manager_namespace
    );
    let rules = format!(
        "request.resource.resource == 'namespaces' \
           ? (request.operation == 'CREATE' && object.metadata.name.startsWith('{NAMESPACE_PREFIX}') \
              && has(object.metadata.labels) \
              && object.metadata.labels['{label}'] == object.metadata.name.substring({len}) \
              && object.metadata.labels['pod-security.kubernetes.io/enforce'] == 'restricted') \
         : request.resource.resource == 'rolebindings' \
           ? (request.namespace.startsWith('{NAMESPACE_PREFIX}') && object.roleRef.kind == 'ClusterRole' \
              && (({manager}) || ({provisioner}))) \
         : request.resource.resource == 'secrets' \
           ? (request.namespace.startsWith('{NAMESPACE_PREFIX}') \
              && object.metadata.name in ['{s1}', '{s2}', '{s3}', '{s4}', '{s5}'] \
              && (!has(object.type) || object.type == 'Opaque') \
              && (!has(object.immutable) || !object.immutable)) \
         : request.resource.resource == 'cells' \
           ? ((request.operation == 'CREATE' && !has(object.spec.node) && !has(object.spec.storage) \
               && !has(object.metadata.ownerReferences) && !has(object.metadata.finalizers) \
               && (!has(object.spec.suspended) || !object.spec.suspended) \
               && (!has(object.spec.suspensions) || size(object.spec.suspensions) == 0) \
               && (!has(object.spec.failover) || object.spec.failover == 0) \
               && (!has(object.spec.rollback) || object.spec.rollback == 0)) \
              || (request.operation == 'UPDATE' && {same_but_suspended})) \
         : false",
        label = crate::render::CELL_LABEL,
        len = NAMESPACE_PREFIX.len(),
        s1 = crate::render::SECRETS,
        s2 = crate::render::REPLICA_SECRET,
        s3 = crate::render::SIGNER,
        s4 = crate::render::SETUP_SECRET,
        s5 = crate::render::DASHBOARD_SECRET,
        same_but_suspended = same_but_suspended(),
    );
    json!({
        "apiVersion": "admissionregistration.k8s.io/v1", "kind": "ValidatingAdmissionPolicy",
        "metadata": { "name": "fleetlayer-cells-provisioner" },
        "spec": {
            "failurePolicy": "Fail",
            "matchConstraints": { "resourceRules": [{
                "apiGroups": ["*"], "apiVersions": ["*"], "operations": ["CREATE", "UPDATE", "DELETE"],
                "resources": ["*/*"]
            }]},
            "matchConditions": [{
                "name": "is-the-provisioner",
                "expression": format!("request.userInfo.username == '{}'", provisioner_user(config))
            }],
            "validations": [{ "expression": rules,
                "message": "the provisioner writes only cells' namespaces, their two bindings and two plain Secrets, \
                    new Cells with nothing but a release, and a Cell's suspensions" }]
        }
    })
}

/// CEL for an update to a Cell that changes nothing but `spec.suspensions`: its release, placement, storage, the
/// operator's own `suspended`, failover and rollback counters, labels, annotations (the plane it was made for) and
/// finalizers stay as they were.
fn same_but_suspended() -> String {
    const MAX_SUSPENSIONS: usize = 8;
    let same = |path: &str| {
        format!(
            "(has(object.{path}) == has(oldObject.{path}) && (!has(object.{path}) || object.{path} == oldObject.{path}))"
        )
    };
    [
        "object.spec.release == oldObject.spec.release".to_string(),
        same("spec.node"),
        same("spec.storage"),
        same("spec.suspended"),
        same("spec.failover"),
        same("spec.rollback"),
        same("metadata.labels"),
        same("metadata.annotations"),
        same("metadata.finalizers"),
        // An owner reference (to anything, with a made-up uid) would have the garbage collector delete the Cell.
        same("metadata.ownerReferences"),
        // Only the reasons the account service has, and a few of them.
        format!(
            "(!has(object.spec.suspensions) || (size(object.spec.suspensions) <= {MAX_SUSPENSIONS} \
             && object.spec.suspensions.all(r, r in [{reasons}])))",
            reasons = crate::crd::SUSPEND_REASONS.iter().map(|r| format!("'{r}'")).collect::<Vec<_>>().join(", ")
        ),
    ]
    .join(" && ")
}

/// The provisioner's objects, when the settings have a `provisioner:` section.
fn provisioner_objects(config: &Config, image: &str) -> Vec<Value> {
    let Some(p) = &config.provisioner else { return vec![] };
    let ns = &config.manager_namespace;
    let labels = json!({ "app.kubernetes.io/name": "fleetlayer-cells", "app.kubernetes.io/component": "provisioner" });
    let port: u16 = p.listen.rsplit(':').next().and_then(|x| x.parse().ok()).unwrap_or(7701);
    let log_dir = std::path::Path::new(&p.log).parent().map(|d| d.display().to_string()).unwrap_or("/data".into());
    let mut docs = vec![
        json!({ "apiVersion": "v1", "kind": "ServiceAccount", "metadata": { "name": PROVISIONER, "namespace": ns } }),
        provisioner_cluster_role(),
        provisioner_cell_role(),
        json!({
            "apiVersion": "rbac.authorization.k8s.io/v1", "kind": "ClusterRoleBinding",
            "metadata": { "name": "fleetlayer-cells-provisioner" },
            "roleRef": { "apiGroup": "rbac.authorization.k8s.io", "kind": "ClusterRole",
                "name": "fleetlayer-cells-provisioner" },
            "subjects": [{ "kind": "ServiceAccount", "name": PROVISIONER, "namespace": ns }]
        }),
        provisioner_policy(config),
        json!({
            "apiVersion": "admissionregistration.k8s.io/v1", "kind": "ValidatingAdmissionPolicyBinding",
            "metadata": { "name": "fleetlayer-cells-provisioner" },
            "spec": { "policyName": "fleetlayer-cells-provisioner", "validationActions": ["Deny"] }
        }),
        json!({
            "apiVersion": "v1", "kind": "PersistentVolumeClaim",
            "metadata": { "name": "provisioner-log", "namespace": ns },
            "spec": { "accessModes": ["ReadWriteOnce"], "storageClassName": config.storage.class,
                "resources": { "requests": { "storage": "1Gi" } } }
        }),
        json!({
            "apiVersion": "apps/v1", "kind": "Deployment",
            "metadata": { "name": PROVISIONER, "namespace": ns, "labels": labels },
            "spec": {
                "replicas": 1,
                "strategy": { "type": "Recreate" },
                "selector": { "matchLabels": labels },
                "template": {
                    "metadata": { "labels": labels },
                    "spec": {
                        "serviceAccountName": PROVISIONER,
                        "securityContext": { "runAsNonRoot": true, "runAsUser": 65532, "runAsGroup": 65532,
                            "fsGroup": 65532, "seccompProfile": { "type": "RuntimeDefault" } },
                        "containers": [{
                            "name": PROVISIONER,
                            "image": image,
                            "command": ["fleetlayer-cells", "provision", "--config",
                                "/etc/fleetlayer-cells/config.yaml"],
                            "ports": [{ "name": "api", "containerPort": port }],
                            "readinessProbe": { "httpGet": { "path": "/healthz", "port": "api" } },
                            "livenessProbe": { "httpGet": { "path": "/livez", "port": "api" }, "periodSeconds": 20 },
                            "securityContext": { "allowPrivilegeEscalation": false, "readOnlyRootFilesystem": true,
                                "capabilities": { "drop": ["ALL"] } },
                            "resources": { "requests": { "cpu": "10m", "memory": "32Mi" },
                                "limits": { "memory": "128Mi" } },
                            "volumeMounts": [
                                { "name": "config", "mountPath": "/etc/fleetlayer-cells", "readOnly": true },
                                { "name": "key", "mountPath": p.key_dir, "readOnly": true },
                                { "name": "log", "mountPath": log_dir },
                                { "name": "heartbeat", "mountPath": HEARTBEAT_DIR, "readOnly": true },
                            ]
                        }],
                        "volumes": [
                            { "name": "config", "configMap": { "name": "fleetlayer-cells-config" } },
                            { "name": "key", "secret": { "secretName": PROVISIONER_KEY_SECRET } },
                            { "name": "log", "persistentVolumeClaim": { "claimName": "provisioner-log" } },
                            // The same heartbeat token as the manager's, for heartbeat.provisioner_url.
                            { "name": "heartbeat", "secret": { "secretName": HEARTBEAT_SECRET, "optional": true } },
                        ]
                    }
                }
            }
        }),
        json!({
            "apiVersion": "v1", "kind": "Service",
            "metadata": { "name": PROVISIONER, "namespace": ns, "labels": labels },
            "spec": { "selector": labels, "ports": [{ "name": "api", "port": port, "targetPort": "api" }] }
        }),
    ];
    if !p.ingress_namespaces.is_empty() {
        let from: Vec<Value> = p
            .ingress_namespaces
            .iter()
            .map(|n| json!({ "namespaceSelector": { "matchLabels": { "kubernetes.io/metadata.name": n } } }))
            .collect();
        docs.push(json!({
            "apiVersion": "networking.k8s.io/v1", "kind": "NetworkPolicy",
            "metadata": { "name": PROVISIONER, "namespace": ns },
            "spec": {
                "podSelector": { "matchLabels": labels },
                "policyTypes": ["Ingress"],
                "ingress": [{ "from": from, "ports": [{ "port": port }] }]
            }
        }));
    }
    docs
}

/// Everything to apply, in order.
pub fn install(config: &Config, config_yaml: &str, image: &str) -> anyhow::Result<Vec<Value>> {
    anyhow::ensure!(
        crate::config::is_digest_ref(image),
        "--image must be named by digest (<image>@sha256:…), as the releases are"
    );
    let ns = &config.manager_namespace;
    let crd = serde_json::to_value(<crate::crd::Cell as kube::CustomResourceExt>::crd())?;
    let labels = json!({ "app.kubernetes.io/name": "fleetlayer-cells", "app.kubernetes.io/component": "manager" });
    let mut docs = vec![
        crd,
        json!({ "apiVersion": "v1", "kind": "Namespace", "metadata": { "name": ns,
            "labels": { "pod-security.kubernetes.io/enforce": "restricted" } } }),
        json!({ "apiVersion": "v1", "kind": "Namespace", "metadata": { "name": POLICY_NAMESPACE } }),
        json!({ "apiVersion": "v1", "kind": "ServiceAccount",
            "metadata": { "name": SERVICE_ACCOUNT, "namespace": ns } }),
        cluster_role(),
        cell_role(),
        json!({
            "apiVersion": "rbac.authorization.k8s.io/v1", "kind": "ClusterRoleBinding",
            "metadata": { "name": "fleetlayer-cells-manager" },
            "roleRef": { "apiGroup": "rbac.authorization.k8s.io", "kind": "ClusterRole",
                "name": "fleetlayer-cells-manager" },
            "subjects": [{ "kind": "ServiceAccount", "name": SERVICE_ACCOUNT, "namespace": ns }]
        }),
        params(config),
        templates_policy(),
        templates_binding(),
        scope_policy(config),
        scope_binding(),
        json!({ "apiVersion": "v1", "kind": "ConfigMap",
            "metadata": { "name": "fleetlayer-cells-config", "namespace": ns },
            "data": { "config.yaml": config_yaml } }),
        json!({
            "apiVersion": "apps/v1", "kind": "Deployment",
            "metadata": { "name": "manager", "namespace": ns, "labels": labels },
            "spec": {
                "replicas": 1,
                "strategy": { "type": "Recreate" },
                "selector": { "matchLabels": labels },
                "template": {
                    "metadata": { "labels": labels },
                    "spec": {
                        "serviceAccountName": SERVICE_ACCOUNT,
                        // The manager is what fails a cell over from a lost node: if it was on that node too, it
                        // moves within a minute, not the default five.
                        "tolerations": [
                            { "key": "node.kubernetes.io/not-ready", "operator": "Exists", "effect": "NoExecute",
                                "tolerationSeconds": 30 },
                            { "key": "node.kubernetes.io/unreachable", "operator": "Exists", "effect": "NoExecute",
                                "tolerationSeconds": 30 }
                        ],
                        "securityContext": { "runAsNonRoot": true, "runAsUser": 65532, "runAsGroup": 65532,
                            "seccompProfile": { "type": "RuntimeDefault" } },
                        "containers": [{
                            "name": "manager",
                            "image": image,
                            "command": ["fleetlayer-cells", "serve", "--config", "/etc/fleetlayer-cells/config.yaml"],
                            "ports": [{ "name": "health", "containerPort": 7700 }],
                            "readinessProbe": { "httpGet": { "path": "/healthz", "port": "health" } },
                            "livenessProbe": { "httpGet": { "path": "/livez", "port": "health" },
                                "periodSeconds": 20 },
                            "securityContext": { "allowPrivilegeEscalation": false, "readOnlyRootFilesystem": true,
                                "capabilities": { "drop": ["ALL"] } },
                            "resources": { "requests": { "cpu": "20m", "memory": "64Mi" },
                                "limits": { "memory": "256Mi" } },
                            "volumeMounts": [
                                { "name": "config", "mountPath": "/etc/fleetlayer-cells", "readOnly": true },
                                { "name": "heartbeat", "mountPath": HEARTBEAT_DIR, "readOnly": true }
                            ]
                        }],
                        "volumes": [
                            { "name": "config", "configMap": { "name": "fleetlayer-cells-config" } },
                            // The heartbeat endpoint's token, if the administrator makes this Secret: the manager
                            // can't read Secrets through the API, only this one, mounted.
                            { "name": "heartbeat", "secret": { "secretName": HEARTBEAT_SECRET, "optional": true } }
                        ]
                    }
                }
            }
        }),
        json!({
            "apiVersion": "v1", "kind": "Service",
            "metadata": { "name": "manager", "namespace": ns, "labels": labels },
            "spec": { "selector": labels, "ports": [{ "name": "health", "port": 7700, "targetPort": "health" }] }
        }),
    ];
    docs.extend(provisioner_objects(config, image));
    Ok(docs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::tests::sample;

    #[test]
    fn params_list_every_container_of_every_release_by_name() {
        let p = params(&sample());
        let data = p["data"].as_object().unwrap();
        let keys: Vec<&String> = data.keys().collect();
        assert_eq!(
            keys,
            ["r000.restore", "r000.litestream", "r000.control", "r001.restore", "r001.litestream", "r001.control"]
        );
        assert!(
            data["r001.control"]
                .as_str()
                .unwrap()
                .starts_with("7:control107:registry.example/fleetlayer/control@sha256:3333")
        );
    }

    #[test]
    fn the_manager_gets_no_rights_on_secrets_rbac_namespaces_or_admission() {
        for role in [cluster_role(), cell_role()] {
            let rules = role["rules"].to_string();
            for forbidden in
                ["secrets", "rbac", "admissionregistration", "namespaces", "pods/exec", "\"*\"", "escalate", "bind"]
            {
                assert!(!rules.contains(forbidden), "{forbidden} in {rules}");
            }
        }
        // Across the cluster: only Cells and nodes.
        let rules = cluster_role()["rules"].to_string();
        for forbidden in ["pods", "configmaps", "deployments"] {
            assert!(!rules.contains(forbidden), "{forbidden} cluster-wide in {rules}");
        }
        // It can't make pods of its own, only delete a cell's.
        let pods = &cell_role()["rules"][0];
        assert_eq!(pods["resources"][0], "pods");
        assert!(!pods["verbs"].to_string().contains("create"));
    }

    #[test]
    fn the_role_binding_names_the_manager_in_the_cell_namespace() {
        let b = cell_role_binding(&sample(), "acme");
        assert_eq!(b["metadata"]["namespace"], "cell-acme");
        assert_eq!(b["roleRef"]["name"], CELL_ROLE);
        assert_eq!(b["subjects"][0]["namespace"], "fleetlayer-cells");
    }

    #[test]
    fn the_provisioner_may_change_only_a_cells_suspended_switch() {
        let rule = same_but_suspended();
        for kept in [
            "spec.release",
            "spec.node",
            "spec.storage",
            "spec.suspended",
            "spec.failover",
            "spec.rollback",
            "metadata.labels",
            "metadata.annotations",
            "metadata.finalizers",
            "metadata.ownerReferences",
        ] {
            assert!(rule.contains(&format!("object.{kept} == oldObject.{kept}")), "{kept} isn't kept in {rule}");
        }
        assert!(
            rule.contains("object.spec.suspensions.all(r, r in ['unpaid', 'owner', 'support', 'deleted'])"),
            "{rule}"
        );
        let policy = provisioner_policy(&sample()).to_string();
        assert!(policy.contains("request.operation == 'UPDATE' && object.spec.release == oldObject.spec.release"));
        let rights = provisioner_cluster_role()["rules"].to_string();
        assert!(!rights.contains("delete") && !rights.contains("cells/status"), "{rights}");
    }

    #[test]
    fn install_refuses_a_tagged_manager_image() {
        let c = sample();
        assert!(install(&c, "", "registry.example/fleetlayer/cells:latest").is_err());
        let objs = install(&c, "", &c.releases[1].tools).unwrap();
        let kinds: Vec<&str> = objs.iter().map(|o| o["kind"].as_str().unwrap()).collect();
        assert_eq!(kinds[0], "CustomResourceDefinition");
        assert!(kinds.contains(&"ValidatingAdmissionPolicyBinding"));
    }
}
