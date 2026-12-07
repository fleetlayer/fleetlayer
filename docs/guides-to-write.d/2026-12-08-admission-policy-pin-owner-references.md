## An admission policy that allows "only this field" must also pin owner references

- **What it is:** a ValidatingAdmissionPolicy that lets a narrow service account change one field of a custom resource
  (a Cell's `spec.suspensions`), by comparing every other field with `oldObject`, still let it add an owner reference
  to any object with a made-up uid. Kubernetes's garbage collector then deletes the resource, which is exactly the
  delete the account was never given. Finalizers and labels need pinning for similar reasons.
- **How it was solved:** the update rule compares `metadata.ownerReferences`, `finalizers`, `labels` and
  `annotations` as well as the spec, and a create may carry no owner references or finalizers
  (`crates/fleetlayer-cells/src/policy.rs`, `same_but_suspended`; denied cases in `scripts/cells-policy-test`). Found
  in review (sc-10814).
- **Where it lives now:** `docs/cells.md` ("What the manager can't do", the provisioner). The guide: giving a
  controller narrow rights over a custom resource.
