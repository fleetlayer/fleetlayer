- **A plugin's `_fleetlayer.dev/message/send` takes `refuseIfBlocked` and `repeatKey`**, camelCase like every other
  message; they were `refuse_if_blocked` and `repeat_key`. A plugin written against the protocol (not Fleetlayer's
  own, which share its types) renames them.
- **Small corrections:** `fleetlayer-control person add` says it adds role `automation`; the internals page shows the
  questions model's diagrams; the phone app's README says the Kotlin Multiplatform app is the one in the App Store.
