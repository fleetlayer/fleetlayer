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

`DELETE /v1/cells/<name>` with `{"reason"}` (`unpaid` or `owner`) stops the cell at once (the `deleted` suspension) and
sets `purge_at`: 30 days after the earliest suspension still standing (this one included, so 30 days from the delete
when there was none), and never sooner than a day after the delete. `delete-accepted` and `delete-unpaid-accepted` show
both cases. Until the purge begins, `POST /v1/cells/<name>/undelete` lifts the deletion and its suspension; after that,
state is `purging` and undelete answers 409. Once the purge has finished, the cell is gone: GET answers 404. Suspend and
resume refuse the reason `deleted`, which only delete and undelete set and lift. A 409 `error-changed` means the cell
changed while the request was handled: nothing was done, so ask again. DELETE answers 409
`error-delete-outside` for a cell the cluster's operator is deleting itself.
