## Uploading iPhone builds without a person signed in to Xcode

**What it is:** a script archives an iPhone app and uploads it to App Store Connect with `xcodebuild -exportArchive`,
signing with Xcode's signed-in Apple account. Every few days the export fails with "Failed to Use Accounts" (the log
says the keychain is "missing Xcode-Token"), and a person has to open Xcode's settings and sign in again. Switching to
an App Store Connect API key with the Developer role brings two more failures: "Cloud signing permission error" (only
an Admin key may use Apple's cloud-managed distribution certificate), and 403 FORBIDDEN_ERROR when the key tries to
create a certificate or a provisioning profile through the API. A third trap: with Homebrew's rsync first on `PATH`,
the export fails with "Copy failed", because Xcode runs `/usr/bin/rsync`, which starts the rsync it finds on `PATH` as
its other end, and Homebrew's rsync rejects Apple's `--extended-attributes`.

**How it was solved:** a person makes the team's own Apple Distribution certificate once, on developer.apple.com, from
a signing request made with `openssl` on the build machine, and an App Store profile for each target (app and each
extension). The certificate with its private key goes into 1Password as a `.p12` with a generated password, and the
profiles beside it. The publish script reads them for the run, imports the certificate into a keychain of its own
(`security create-keychain`, `set-key-partition-list` so codesign can use it unprompted, added to the search list and
removed after), installs the profiles by UUID, archives with `CODE_SIGN_STYLE=Manual` and a profile name per target,
and exports with manual signing and the API key (`-authenticationKeyPath`). The key keeps the Developer role, since
an Admin key could do nearly anything on the account. The export runs with `PATH=/usr/bin:/bin:/usr/sbin:/sbin`.
Certificate and profiles last a year: put the renewal in a calendar.

**Where it lives now:** `apps/mobile/iosApp/scripts/publish` and docs/guides/phone-app.md ("Publishing from the
command line"). It belongs in a guide to publishing an iPhone app from an agent's machine.
