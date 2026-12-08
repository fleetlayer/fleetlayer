- **The phone app joins your device chain with a code.** On the first screen ("Join with a code") or in Settings ("Add
  this phone with a code"), type the fleet's address and the code `fleetlayer plane chain add-device` shows on a device
  that's already yours. Then type the phone's three numbers there and its confirmation on the phone. The phone's chain
  key stays in the Secure Enclave or the Android Keystore, behind Face ID or the fingerprint, and its login key signs it
  in without a prompt. It trusts the root the fleet serves only once your other device has named that root in the link
  it signed. Until then nothing is kept, and a join that fails leaves no keys behind.
- **The phone approves on hosted control planes.** On a phone that's on your chain, Approve and Refuse are signed with its chain
  key, which hosted control planes require; elsewhere the phone still uses its approver key. The Mac app follows later; until
  then use the phone or `fleetlayer plane chain approve`.
