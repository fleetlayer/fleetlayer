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
/// The purger's ServiceAccount and Deployment, in the manager's namespace.
pub const PURGER: &str = "purger";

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
        || (v.name == 'plane-settings' && has(v.secret) && v.secret.secretName == 'plane-settings' \
            && !has(v.secret.items)) \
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
                      cell-secrets, cell-setup, plane-settings and an emptyDir, whole; a signer pod only signer-state, the Secret signer and an \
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
    let where_ = format!(
        "request.resource.resource == 'namespaces' || request.namespace.startsWith('{NAMESPACE_PREFIX}') \
         || request.resource.group == 'fleetlayer.dev'"
    );
    // A namespace only to set or take off the deletion label on a cell's: every other label, its annotations, owners,
    // finalizers and spec stay as they were.
    let namespaces = format!(
        "request.resource.resource != 'namespaces' \
         || (request.operation == 'UPDATE' && object.metadata.name.startsWith('{NAMESPACE_PREFIX}') \
             && {same_labels} && {annotations} && {owners} && {finalizers} && {spec})",
        same_labels = same_map_but("metadata.labels", &[crate::crd::DELETING_LABEL]),
        annotations = same("metadata.annotations"),
        owners = same("metadata.ownerReferences"),
        finalizers = same("metadata.finalizers"),
        spec = same("spec"),
    );
    // A Cell's spec and marks the manager writes for failover and placement only: never a deletion, a suspension or
    // the purge's marks, which would have the purger wipe a live cell and its replica.
    let cells = format!(
        "request.resource.resource != 'cells' || (has(request.subResource) && request.subResource != '') \
         || (request.operation == 'UPDATE' && {deletion} && {suspensions} && {marks})",
        deletion = same("spec.deletion"),
        suspensions = same("spec.suspensions"),
        marks = crate::crd::PURGE_ANNOTATIONS
            .iter()
            .map(|k| same_key("metadata.annotations", k))
            .collect::<Vec<_>>()
            .join(" && "),
    );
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
                { "expression": namespaces,
                  "message": "the cell manager changes a namespace only to label a cell's for its deletion" },
                { "expression": cells,
                  "message": "the cell manager never changes a Cell's deletion, suspensions or purge marks" },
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

/// The manager's rights across the cluster: Cells, reading nodes, and one label on cells' namespaces. Nothing else.
pub fn cluster_role() -> Value {
    json!({
        "apiVersion": "rbac.authorization.k8s.io/v1", "kind": "ClusterRole",
        "metadata": { "name": "fleetlayer-cells-manager" },
        "rules": [
            { "apiGroups": ["fleetlayer.dev"], "resources": ["cells", "cells/status"],
              "verbs": ["get", "list", "watch", "patch", "update"] },
            { "apiGroups": [""], "resources": ["nodes"], "verbs": ["get", "list", "watch"] },
            // Only to mirror a Cell's deletion onto its namespace's label (the scope policy refuses anything else).
            { "apiGroups": [""], "resources": ["namespaces"], "verbs": ["get", "patch"] },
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

/// Its rights inside one cell's namespace: that cell's seven Secrets. Not listing, not deleting.
pub fn provisioner_cell_role() -> Value {
    json!({
        "apiVersion": "rbac.authorization.k8s.io/v1", "kind": "ClusterRole",
        "metadata": { "name": PROVISIONER_CELL_ROLE },
        "rules": [
            { "apiGroups": [""], "resources": ["secrets"], "verbs": ["get"],
              "resourceNames": [crate::render::SECRETS, crate::render::REPLICA_SECRET, crate::render::SIGNER,
                                crate::render::SETUP_SECRET, crate::render::DASHBOARD_SECRET,
                                crate::render::PLANE_SETTINGS_SECRET, crate::render::SUPPORT_RELAY_SECRET] },
            // Only the replica's credentials (renewed), the setup code (a new one for the account service) and the
            // the plane's settings (kept in step with the provisioner's) change after a cell is made: the
            // signer's join token, the control plane's Secret and the support relay token stay as they were written.
            { "apiGroups": [""], "resources": ["secrets"], "verbs": ["patch"],
              "resourceNames": [crate::render::REPLICA_SECRET, crate::render::SETUP_SECRET,
                                crate::render::PLANE_SETTINGS_SECRET] },
            // RBAC can't limit a create by name: the provisioner's policy allows only those seven.
            { "apiGroups": [""], "resources": ["secrets"], "verbs": ["create"] },
            // The cell's route (with `tls:`), only ever created: `fleetlayer-cells-routes` admits it only with the
            // cell's own names.
            { "apiGroups": ["traefik.io"], "resources": ["ingressroutetcps"], "verbs": ["create"] },
        ]
    })
}

/// What the provisioner may write: cells' namespaces with their labels, the two bindings each holds (to exactly the
/// manager and the provisioner), the cell's seven Secrets, and new Cells.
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
    let no_purge_marks = format!(
        "(!has(object.metadata.annotations) || ![{}].exists(k, k in object.metadata.annotations))",
        quoted(&crate::crd::PURGE_ANNOTATIONS)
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
              && object.metadata.name in ['{s1}', '{s2}', '{s3}', '{s4}', '{s5}', '{s6}', '{s7}'] \
              && (!has(object.type) || object.type == 'Opaque') \
              && (!has(object.immutable) || !object.immutable)) \
         : request.resource.resource == 'ingressroutetcps' \
           ? (request.operation == 'CREATE' && request.namespace.startsWith('{NAMESPACE_PREFIX}')) \
         : request.resource.resource == 'cells' \
           ? ((request.operation == 'CREATE' && !has(object.spec.node) && !has(object.spec.storage) \
               && !has(object.metadata.ownerReferences) && !has(object.metadata.finalizers) \
               && (!has(object.spec.suspended) || !object.spec.suspended) \
               && (!has(object.spec.suspensions) || size(object.spec.suspensions) == 0) \
               && !has(object.spec.deletion) && {no_purge_marks} \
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
        s6 = crate::render::PLANE_SETTINGS_SECRET,
        s7 = crate::render::SUPPORT_RELAY_SECRET,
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
                    new Cells with nothing but a release, and a Cell's suspensions and deletion" }]
        }
    })
}

/// CEL for an update to a Cell that changes nothing but `spec.suspensions` and `spec.deletion`: its release,
/// placement, storage, the operator's own `suspended`, failover and rollback counters, labels, annotations (the plane
/// it was made for, the purger's marks) and finalizers stay as they were.
fn same_but_suspended() -> String {
    const MAX_SUSPENSIONS: usize = 8;
    [
        "object.spec.release == oldObject.spec.release".to_string(),
        same("spec.node"),
        same("spec.storage"),
        same("spec.suspended"),
        same("spec.failover"),
        same("spec.rollback"),
        same("metadata.labels"),
        // Annotations stay, but an undelete takes its deletion's marks off with it (and only an undelete does), and
        // lifting the last suspension must take the purger's suspended-since off (never set or change it), so an old
        // mark can't outlive the suspension it timed.
        same_map_but(
            "metadata.annotations",
            &[
                crate::crd::PURGE_SEEN_AT,
                crate::crd::PURGE_HELD,
                crate::crd::PURGE_CONFIRMED,
                crate::crd::SUSPENDED_SINCE,
            ],
        ),
        format!(
            "({suspended} ? {same} : !{now})",
            suspended = SUSPENDED,
            same = same_key("metadata.annotations", crate::crd::SUSPENDED_SINCE),
            now = has_key("object.metadata.annotations", crate::crd::SUSPENDED_SINCE)
        ),
        crate::crd::DELETION_MARKS
            .iter()
            .map(|k| {
                format!(
                    "(has(oldObject.spec.deletion) && !has(object.spec.deletion) ? !{now} : {same})",
                    now = has_key("object.metadata.annotations", k),
                    same = same_key("metadata.annotations", k)
                )
            })
            .collect::<Vec<_>>()
            .join(" && "),
        same("metadata.finalizers"),
        // An owner reference (to anything, with a made-up uid) would have the garbage collector delete the Cell.
        same("metadata.ownerReferences"),
        // Only the reasons the account service has, and a few of them.
        format!(
            "(!has(object.spec.suspensions) || (size(object.spec.suspensions) <= {MAX_SUSPENSIONS} \
             && object.spec.suspensions.all(r, r in [{reasons}])))",
            reasons = quoted(&crate::crd::SUSPEND_REASONS)
        ),
        // A deletion comes and goes with its suspension, for one of the deletion reasons, and is set or lifted, never
        // rewritten (an earlier purge_at), and never touched once the purger has marked the Cell.
        format!(
            "(has(object.spec.deletion) == (has(object.spec.suspensions) && '{deleted}' in object.spec.suspensions))",
            deleted = crate::crd::DELETED
        ),
        format!(
            "(!has(object.spec.deletion) || object.spec.deletion.reason in [{reasons}])",
            reasons = quoted(&crate::crd::DELETE_REASONS)
        ),
        "(!has(object.spec.deletion) || !has(oldObject.spec.deletion) \
          || object.spec.deletion == oldObject.spec.deletion)"
            .to_string(),
        // Its times are RFC 3339 in UTC, as the provisioner writes them: the manager's label and the purger read them.
        format!(
            "(!has(object.spec.deletion) || (object.spec.deletion.requestedAt.matches('{RFC3339}') \
              && object.spec.deletion.purgeAt.matches('{RFC3339}')))"
        ),
        format!(
            "(!has(oldObject.metadata.annotations) || !('{purging}' in oldObject.metadata.annotations) \
              || ({same_deletion} && {same_suspensions}))",
            purging = crate::crd::PURGING,
            same_deletion = same("spec.deletion"),
            same_suspensions = same("spec.suspensions")
        ),
    ]
    .join(" && ")
}

/// CEL: the Cell after the change is suspended for at least one of the account service's reasons.
const SUSPENDED: &str = "(has(object.spec.suspensions) && size(object.spec.suspensions) > 0)";

/// A time as the provisioner writes one: RFC 3339 in UTC, with or without a fraction of a second.
const RFC3339: &str = "^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}([.][0-9]+)?Z$";

/// CEL: `object`'s string map at `map` (a full path) has `key`.
fn has_key(map: &str, key: &str) -> String {
    format!("(has({map}) && '{key}' in {map})")
}

/// CEL: the key `key` of the string map at `path` is as it was (missing in both, or the same value).
fn same_key(path: &str, key: &str) -> String {
    let (now, then) = (has_key(&format!("object.{path}"), key), has_key(&format!("oldObject.{path}"), key));
    format!("({now} == {then} && (!{now} || object.{path}['{key}'] == oldObject.{path}['{key}']))")
}

/// CEL: the field at `path` is as it was (both missing, or equal).
fn same(path: &str) -> String {
    format!(
        "(has(object.{path}) == has(oldObject.{path}) && (!has(object.{path}) || object.{path} == oldObject.{path}))"
    )
}

/// CEL: the string map at `path` is as it was but for the keys `but`, which may come, go or change.
fn same_map_but(path: &str, but: &[&str]) -> String {
    let but = quoted(but);
    format!(
        "((!has(object.{path}) || object.{path}.all(k, k in [{but}] || (has(oldObject.{path}) \
            && k in oldObject.{path} && oldObject.{path}[k] == object.{path}[k]))) \
          && (!has(oldObject.{path}) || oldObject.{path}.all(k, k in [{but}] || (has(object.{path}) \
            && k in object.{path}))))"
    )
}

/// CEL: the string list at `path` is as it was but for `item`, which may come or go.
fn same_list_but(path: &str, item: &str) -> String {
    format!(
        "((!has(object.{path}) || object.{path}.all(f, f == '{item}' || (has(oldObject.{path}) \
            && f in oldObject.{path}))) \
          && (!has(oldObject.{path}) || oldObject.{path}.all(f, f == '{item}' || (has(object.{path}) \
            && f in object.{path}))))"
    )
}

fn quoted(items: &[&str]) -> String {
    items.iter().map(|r| format!("'{r}'")).collect::<Vec<_>>().join(", ")
}

/// Who may route a cell's names (with `tls:`), whoever asks: whoever routes a name can get a certificate for it
/// (TLS-ALPN-01), so the routes are what keeps one cell's names away from another. In a cell's namespace a Traefik TCP
/// route is admitted only in exactly the shape the provisioner makes (`render::route_object`): that cell's own names,
/// compared whole, passed through to its own control. Anywhere else, no TCP route may name a host under the zone (in
/// any case: Traefik compares names case-insensitively), none may route by regular expression or catch every name
/// (`HostSNI(\`*\`)`), either of which could take a cell's names, and none may use a double-quoted string, whose
/// escapes could spell a name past any check.
pub fn routes_policy(config: &Config) -> Value {
    let (zone, entry) = match &config.tls {
        Some(t) => (t.zone.clone(), t.entry_point.clone()),
        // No zone: no route in a cell's namespace at all.
        None => (String::new(), String::new()),
    };
    let tls_on = config.tls.is_some();
    let cell = format!("request.namespace.substring({})", NAMESPACE_PREFIX.len());
    // Field by field (CEL compares a CRD's typed object with a map literal badly): the entry point, exactly two
    // routes with the cell's own names, each to control's HTTPS port in this namespace with no middleware, and
    // passthrough with no certificate of Traefik's own.
    let route = |i: usize, name: &str, port: u16| {
        format!(
            "object.spec.routes[{i}].match == 'HostSNI(`' + {cell} + '{name}.{zone}`)' \
             && object.spec.routes[{i}].services.size() == 1 \
             && object.spec.routes[{i}].services[0].name == 'control' \
             && object.spec.routes[{i}].services[0].port == {port} \
             && !has(object.spec.routes[{i}].services[0].namespace) \
             && !has(object.spec.routes[{i}].middlewares)"
        )
    };
    let in_cell = format!(
        "object.metadata.name == '{name}' && object.spec.entryPoints == ['{entry}'] \
         && object.spec.routes.size() == 2 && ({api}) && ({hooks}) \
         && has(object.spec.tls) && object.spec.tls.passthrough == true \
         && !has(object.spec.tls.secretName) && !has(object.spec.tls.certResolver) \
         && !has(object.spec.tls.options) && !has(object.spec.tls.domains) && !has(object.spec.tls.store)",
        name = crate::render::ROUTE,
        api = route(0, "", crate::render::TLS_PORT),
        hooks = route(1, ".hooks", crate::render::HOOKS_TLS_PORT),
    );
    // Traefik's rules take Go string literals: a double-quoted one can spell any name with escapes, so only raw
    // (backtick) literals are admitted outside the cells' namespaces, and those are checked for the zone anywhere.
    let elsewhere = format!(
        "!has(object.spec.routes) || object.spec.routes.all(r, !has(r.match) \
            || (!r.match.contains('\"') && !r.match.contains('\\\\') \
                && !r.match.lowerAscii().contains('hostsniregexp') && !r.match.contains('`*`') \
                && !r.match.lowerAscii().contains('.{zone}') && !r.match.lowerAscii().contains('`{zone}')))"
    );
    let rule = if tls_on {
        format!("request.namespace.startsWith('{NAMESPACE_PREFIX}') ? ({in_cell}) : ({elsewhere})")
    } else {
        format!("!request.namespace.startsWith('{NAMESPACE_PREFIX}')")
    };
    json!({
        "apiVersion": "admissionregistration.k8s.io/v1", "kind": "ValidatingAdmissionPolicy",
        "metadata": { "name": "fleetlayer-cells-routes" },
        "spec": {
            "failurePolicy": "Fail",
            "matchConstraints": { "resourceRules": [{
                "apiGroups": ["traefik.io"], "apiVersions": ["*"], "operations": ["CREATE", "UPDATE"],
                "resources": ["ingressroutetcps"]
            }]},
            "validations": [{ "expression": rule,
                "message": "a cell's TCP route passes only that cell's own names through to its own control, and no \
                    other route names a host under the cells' zone" }]
        }
    })
}

pub fn routes_binding() -> Value {
    json!({
        "apiVersion": "admissionregistration.k8s.io/v1", "kind": "ValidatingAdmissionPolicyBinding",
        "metadata": { "name": "fleetlayer-cells-routes" },
        "spec": { "policyName": "fleetlayer-cells-routes", "validationActions": ["Deny"] }
    })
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
                            "fsGroup": 65532, "fsGroupChangePolicy": "OnRootMismatch",
                            "seccompProfile": { "type": "RuntimeDefault" } },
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
        routes_policy(config),
        routes_binding(),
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
    docs.extend(purger_objects(config, image));
    Ok(docs)
}

/// The purger's rights: reading Cells, marking and deleting a deleted one, deleting a cell's namespace, and seeing
/// whether a volume was left behind. Its policy (below) keeps each to deleted cells.
pub fn purger_cluster_role() -> Value {
    json!({
        "apiVersion": "rbac.authorization.k8s.io/v1", "kind": "ClusterRole",
        "metadata": { "name": "fleetlayer-cells-purger" },
        "rules": [
            { "apiGroups": ["fleetlayer.dev"], "resources": ["cells"], "verbs": ["get", "list", "watch", "patch", "delete"] },
            { "apiGroups": [""], "resources": ["namespaces"], "verbs": ["get", "delete"] },
            { "apiGroups": [""], "resources": ["persistentvolumes"], "verbs": ["list"] },
        ]
    })
}

pub fn purger_user(config: &Config) -> String {
    format!("system:serviceaccount:{}:{PURGER}", config.manager_namespace)
}

/// What the purger may do, whatever its rights: delete a cell's namespace only once the manager has labelled it for a
/// deletion; delete a Cell only once it's marked deleted and purging; and change a Cell only by adding its own two
/// marks (when it first saw the deletion, when the purge began), each written once and never taken off, and its own
/// finalizer, only once purging.
pub fn purger_policy(config: &Config) -> Value {
    use crate::crd::{DELETING_LABEL, PURGE_FINALIZER, PURGE_HELD, PURGE_SEEN_AT, PURGING, SUSPENDED_SINCE};
    let kept_once = |key: &str| {
        format!(
            "(!has(oldObject.metadata.annotations) || !('{key}' in oldObject.metadata.annotations) \
              || (has(object.metadata.annotations) && '{key}' in object.metadata.annotations \
                  && object.metadata.annotations['{key}'] == oldObject.metadata.annotations['{key}']))"
        )
    };
    let update = [
        "object.spec == oldObject.spec".to_string(),
        same("metadata.labels"),
        same("metadata.ownerReferences"),
        same_map_but("metadata.annotations", &[PURGE_SEEN_AT, PURGE_HELD, PURGING, SUSPENDED_SINCE]),
        // Its clock on any Cell: set while suspended (once, kept as it is), and taken off only when nothing is.
        format!(
            "({SUSPENDED} ? (!{then} || {same}) : !{now})",
            then = has_key("oldObject.metadata.annotations", SUSPENDED_SINCE),
            now = has_key("object.metadata.annotations", SUSPENDED_SINCE),
            same = same_key("metadata.annotations", SUSPENDED_SINCE)
        ),
        kept_once(PURGE_SEEN_AT),
        kept_once(PURGE_HELD),
        kept_once(PURGING),
        // Its marks only on a deleted Cell: a live one it can't mark purging (which would block its deletion).
        format!(
            "(has(oldObject.spec.deletion) || ({} && {} && {}))",
            same_key("metadata.annotations", PURGE_SEEN_AT),
            same_key("metadata.annotations", PURGE_HELD),
            same_key("metadata.annotations", PURGING)
        ),
        same_list_but("metadata.finalizers", PURGE_FINALIZER),
        format!(
            "(!has(object.metadata.finalizers) || !('{PURGE_FINALIZER}' in object.metadata.finalizers) \
              || (has(object.metadata.annotations) && '{PURGING}' in object.metadata.annotations))"
        ),
    ]
    .join(" && ");
    let rules = format!(
        "request.resource.resource == 'namespaces' \
           ? (request.operation == 'DELETE' && oldObject.metadata.name.startsWith('{NAMESPACE_PREFIX}') \
              && has(oldObject.metadata.labels) && '{DELETING_LABEL}' in oldObject.metadata.labels) \
         : request.resource.resource == 'cells' && (!has(request.subResource) || request.subResource == '') \
           ? (request.operation == 'DELETE' \
               ? (has(oldObject.spec.deletion) && has(oldObject.metadata.annotations) \
                  && '{PURGING}' in oldObject.metadata.annotations) \
               : (request.operation == 'UPDATE' && {update})) \
         : false"
    );
    json!({
        "apiVersion": "admissionregistration.k8s.io/v1", "kind": "ValidatingAdmissionPolicy",
        "metadata": { "name": "fleetlayer-cells-purger" },
        "spec": {
            "failurePolicy": "Fail",
            "matchConstraints": { "resourceRules": [{
                "apiGroups": ["*"], "apiVersions": ["*"], "operations": ["CREATE", "UPDATE", "DELETE"],
                "resources": ["*/*"]
            }]},
            "matchConditions": [{
                "name": "is-the-purger",
                "expression": format!("request.userInfo.username == '{}'", purger_user(config))
            }],
            "validations": [{ "expression": rules,
                "message": "the purger deletes only a deleted cell's labelled namespace and its Cell once purging, \
                    and changes a Cell only by adding its own marks and finalizer" }]
        }
    })
}

/// The purger's objects, when the settings have a `purger:` section: no Service and no port, so nothing reaches it.
fn purger_objects(config: &Config, image: &str) -> Vec<Value> {
    let Some(p) = &config.purger else { return vec![] };
    let ns = &config.manager_namespace;
    let labels = json!({ "app.kubernetes.io/name": "fleetlayer-cells", "app.kubernetes.io/component": "purger" });
    vec![
        json!({ "apiVersion": "v1", "kind": "ServiceAccount", "metadata": { "name": PURGER, "namespace": ns } }),
        purger_cluster_role(),
        json!({
            "apiVersion": "rbac.authorization.k8s.io/v1", "kind": "ClusterRoleBinding",
            "metadata": { "name": "fleetlayer-cells-purger" },
            "roleRef": { "apiGroup": "rbac.authorization.k8s.io", "kind": "ClusterRole", "name": "fleetlayer-cells-purger" },
            "subjects": [{ "kind": "ServiceAccount", "name": PURGER, "namespace": ns }]
        }),
        purger_policy(config),
        json!({
            "apiVersion": "admissionregistration.k8s.io/v1", "kind": "ValidatingAdmissionPolicyBinding",
            "metadata": { "name": "fleetlayer-cells-purger" },
            "spec": { "policyName": "fleetlayer-cells-purger", "validationActions": ["Deny"] }
        }),
        json!({
            "apiVersion": "apps/v1", "kind": "Deployment",
            "metadata": { "name": PURGER, "namespace": ns, "labels": labels },
            "spec": {
                "replicas": 1,
                "strategy": { "type": "Recreate" },
                "selector": { "matchLabels": labels },
                "template": {
                    "metadata": { "labels": labels },
                    "spec": {
                        "serviceAccountName": PURGER,
                        "securityContext": { "runAsNonRoot": true, "runAsUser": 65532, "runAsGroup": 65532,
                            "seccompProfile": { "type": "RuntimeDefault" } },
                        "containers": [{
                            "name": PURGER,
                            "image": image,
                            "command": ["fleetlayer-cells", "purge", "--config", "/etc/fleetlayer-cells/config.yaml"],
                            "securityContext": { "allowPrivilegeEscalation": false, "readOnlyRootFilesystem": true,
                                "capabilities": { "drop": ["ALL"] } },
                            "resources": { "requests": { "cpu": "10m", "memory": "32Mi" },
                                "limits": { "memory": "128Mi" } },
                            "volumeMounts": [
                                { "name": "config", "mountPath": "/etc/fleetlayer-cells", "readOnly": true },
                                { "name": "key", "mountPath": p.key_dir, "readOnly": true },
                                { "name": "heartbeat", "mountPath": HEARTBEAT_DIR, "readOnly": true },
                            ]
                        }],
                        "volumes": [
                            { "name": "config", "configMap": { "name": "fleetlayer-cells-config" } },
                            // The provisioner's bucket key: the purger mints a key limited to each cell's prefix.
                            { "name": "key", "secret": { "secretName": PROVISIONER_KEY_SECRET } },
                            { "name": "heartbeat", "secret": { "secretName": HEARTBEAT_SECRET, "optional": true } },
                        ]
                    }
                }
            }
        }),
        // Nothing may reach it: it only calls out (the cluster, the bucket, notify_url).
        json!({
            "apiVersion": "networking.k8s.io/v1", "kind": "NetworkPolicy",
            "metadata": { "name": PURGER, "namespace": ns },
            "spec": { "podSelector": { "matchLabels": labels }, "policyTypes": ["Ingress"], "ingress": [] }
        }),
    ]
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
            for forbidden in ["secrets", "rbac", "admissionregistration", "pods/exec", "\"*\"", "escalate", "bind"] {
                assert!(!rules.contains(forbidden), "{forbidden} in {rules}");
            }
        }
        // Namespaces: only reading and patching (its policy narrows a patch to the deletion label), never creating
        // or deleting one, and never in a cell's role.
        assert!(!cell_role()["rules"].to_string().contains("namespaces"));
        let rules = cluster_role()["rules"].as_array().unwrap().clone();
        let ns: Vec<_> = rules.iter().filter(|r| r["resources"].to_string().contains("namespaces")).collect();
        assert_eq!(ns.len(), 1);
        assert_eq!(ns[0]["resources"], json!(["namespaces"]));
        assert_eq!(ns[0]["verbs"], json!(["get", "patch"]));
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
            "metadata.finalizers",
            "metadata.ownerReferences",
        ] {
            assert!(rule.contains(&format!("object.{kept} == oldObject.{kept}")), "{kept} isn't kept in {rule}");
        }
        // Annotations stay but for the deletion's marks, which only an undelete takes off, and takes off with it.
        assert!(
            rule.contains(
                "k in ['fleetlayer.dev/purge-seen-at', 'fleetlayer.dev/purge-held', 'fleetlayer.dev/purge-confirmed', \
             'fleetlayer.dev/purge-suspended-since']"
            ),
            "{rule}"
        );
        assert!(
            rule.contains(
                "(has(oldObject.spec.deletion) && !has(object.spec.deletion) ? !(has(object.metadata.annotations) \
                 && 'fleetlayer.dev/purge-seen-at' in object.metadata.annotations)"
            ),
            "{rule}"
        );
        assert!(rule.contains("object.spec.suspensions == oldObject.spec.suspensions"), "suspensions freeze: {rule}");
        assert!(
            rule.contains("object.spec.suspensions.all(r, r in ['unpaid', 'owner', 'support', 'deleted'])"),
            "{rule}"
        );
        // A deletion goes with its suspension, for a deletion's reason, is never rewritten, and stays once purging.
        assert!(rule.contains("has(object.spec.deletion) == (has(object.spec.suspensions) && 'deleted' in"), "{rule}");
        assert!(rule.contains("object.spec.deletion.reason in ['unpaid', 'owner']"), "{rule}");
        assert!(rule.contains("|| object.spec.deletion == oldObject.spec.deletion)"), "{rule}");
        assert!(rule.contains("!('fleetlayer.dev/purging' in oldObject.metadata.annotations)"), "{rule}");
        let policy = provisioner_policy(&sample()).to_string();
        assert!(policy.contains("request.operation == 'UPDATE' && object.spec.release == oldObject.spec.release"));
        assert!(policy.contains("&& !has(object.spec.deletion)"), "a new Cell can't come deleted");
        let rights = provisioner_cluster_role()["rules"].to_string();
        assert!(!rights.contains("delete") && !rights.contains("cells/status"), "{rights}");
    }

    #[test]
    fn the_purger_deletes_only_deleted_cells_and_their_labelled_namespaces() {
        let policy = purger_policy(&sample()).to_string();
        for want in [
            "request.operation == 'DELETE' && oldObject.metadata.name.startsWith('cell-')",
            "'fleetlayer.dev/deleting' in oldObject.metadata.labels",
            "has(oldObject.spec.deletion) && has(oldObject.metadata.annotations)",
            "'fleetlayer.dev/purging' in oldObject.metadata.annotations",
            "object.spec == oldObject.spec",
            "(!has(request.subResource) || request.subResource == '')",
        ] {
            assert!(policy.contains(want), "{want} isn't in {policy}");
        }
        let rights = purger_cluster_role()["rules"].to_string();
        assert!(
            !rights.contains("secrets") && !rights.contains("create") && !rights.contains("cells/status"),
            "{rights}"
        );
        // No Service, no port: nothing reaches the purger.
        let mut config = sample();
        config.purger = Some(serde_json::from_value(json!({})).unwrap());
        let objs = purger_objects(&config, "registry.example/fleetlayer/cells@sha256:x");
        let kinds: Vec<&str> = objs.iter().map(|o| o["kind"].as_str().unwrap()).collect();
        assert!(!kinds.contains(&"Service") && kinds.contains(&"Deployment") && kinds.contains(&"NetworkPolicy"));
        assert!(!objs.iter().any(|o| o.to_string().contains("containerPort")));
        assert!(purger_objects(&sample(), "x").is_empty(), "installed only with a purger: section");
    }

    #[test]
    fn the_manager_changes_a_namespace_only_for_its_deletion_label() {
        let policy = scope_policy(&sample()).to_string();
        assert!(policy.contains("request.resource.resource != 'namespaces'"), "{policy}");
        assert!(policy.contains("k in ['fleetlayer.dev/deleting']"), "{policy}");
        assert!(policy.contains("object.metadata.name.startsWith('cell-')"), "{policy}");
        let rights = cluster_role()["rules"].to_string();
        assert!(rights.contains(r#""resources":["namespaces"],"verbs":["get","patch"]"#), "{rights}");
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
