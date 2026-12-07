# The provisioner's answers, by example

One file per request and outcome: the request, the status and the exact body the cell provisioner answers
(`docs/cells.md`, "Requests"). An account service's fake provisioner should load these instead of writing its own.
The test `the_contract_examples_are_what_the_provisioner_answers` (`src/provision.rs`) builds each body from the Cell
it describes with the provisioner's own code, so the files and the provisioner can't drift apart: a change to an
answer changes a file here, in the same commit.

Bodies of the 200 and 202 answers carry the cell's whole state. `suspend-accepted` shows the moment right after a
suspend: `suspended_reasons` already names the reason, while `state` stays `ready` until the manager has stopped the
cell (within one health interval).

Asking `POST /v1/cells` again with the same name, region and plane is safe: it answers like `create`, and finishes a
cell an earlier request left half made (that one answered 503). It doesn't restart a cell in state `failed`: that
cell's first start never became healthy, and finding out why is the cluster operator's job (`fleetlayer-cells show`).

`POST /v1/cells` makes no setup code. Ask for one (`setup-code`) when the owner is about to set the plane up: it works
for 15 minutes from `expires_at`, and each new one replaces the one before. The code in `setup-code` is made up; a real
one is random, in the same shape.
