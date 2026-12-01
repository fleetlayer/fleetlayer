# Approving from a Mac or a phone

An agent that asks for something its policy holds back (a secret revealed, a tool called) waits for a person. This
folder is the Apple side of answering: Touch ID on a Mac, Face ID on a phone. Whichever device answers first wins.

- `ApproverKeys/`: a Swift package both apps share.
  - `ApproverKeys`: the device's two P-256 keys, made in the Secure Enclave and never exportable. The **sign** key is
    behind Touch ID or Face ID and signs approvals. The **read** key has no prompt and signs reads and refusals.
  - `Approver`: the control plane's approvals API, every call signed with one of those keys.
  - `ApproverUI`: what a request looks like, the same on both.
- `mac/`: Fleetlayer Approve, a small Mac app with no Dock icon. A plugin on the Mac's node runs it with a request's
  ID when one is asked, and ends it when the request is answered.
- The phone's Approvals tab is in `../mobile/ios`.

The bytes that are signed are built in `../mobile/core` (`Approvals.swift`), tested against the control plane's own
test vector.

## The rule

The app is given a request's ID and nothing else. It fetches the request from the control plane, shows what came
back, and signs bytes built from that same value. Text from whoever opened the app (an argument, a link, an event) is
never shown or signed: what the person reads is what they sign.

## The Mac app

```sh
fleetlayer-approve keys                                          # make this Mac's keys if missing; print their public halves
fleetlayer-approve configure --server <https address> --key <key id>   # where to call, and as which key
fleetlayer-approve --approval <id>                               # show that request
```

The program is `Fleetlayer Approve.app/Contents/MacOS/fleetlayer-approve`; `fleetlayer approver enroll` runs the first
two. It exits with 0 when the request was decided here, 1 when its window was closed without an answer, 2 for bad
arguments, 3 when the request was answered elsewhere, 4 when it isn't configured, and 5 when there's no such request.

## Building

```sh
cd apps/approve/mac
xcodegen generate
xcodebuild -project FleetlayerApprove.xcodeproj -scheme FleetlayerApprove -derivedDataPath build \
  -allowProvisioningUpdates DEVELOPMENT_TEAM=<your team> CODE_SIGN_STYLE=Automatic build
```

Secure Enclave keys live in the app's own keychain access group, which needs the `keychain-access-groups` entitlement,
and that entitlement needs a provisioning profile in the bundle. Automatic signing with a development team makes one
for your own Mac. A build for other Macs needs a Developer ID profile for the bundle ID.

## Trying it without a control plane

Not tested by CI: the keys need a real Secure Enclave and a finger. To try the app by hand, run a stand-in server on
`http://127.0.0.1` that answers `GET /v1/approvals/<id>` and checks the signatures, `configure` the app to it, and
open a request.
