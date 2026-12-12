## An iPhone share extension that closes by itself on every second share

**What it is:** the share sheet's pane starts to rise, then slides straight back down, on every second share. The
other shares work. iOS keeps a share extension's process after it answers its request (`completeRequest` or
`cancelRequest`), suspends it at once, and resumes the same process for the next share. Whatever the last share left in
memory is still there: with a Compose Multiplatform screen, about 60-70 MB of the extension's 120 MB. The next share
goes over the limit while it loads, and iOS kills it with a jetsam event and no crash report. The share after that gets
a fresh process and works, so they alternate.

**How it was solved:** end the process after each share. A timer after answering doesn't work, and nor does exiting
in `viewDidDisappear`, because the process is suspended before either runs. When a later share resumes the process, an
overdue timer fires and kills the new sheet instead. What works is answering, then calling
`ProcessInfo.performExpiringActivity`, sleeping half a second inside it so the answer reaches the app that shared, and
then calling `exit(0)`. Number each sheet, so an exit meant for one never ends the next. Write everything the app needs
before answering. To see what's happening, append the process ID and `task_vm_info`'s `phys_footprint` to a file in the
App Group's `Library/Caches`, which `devicectl device copy from --domain-type appGroupDataContainer` can read. It can't
read the group's root folder.

**Where it lives now:** apps/mobile/iosApp/iosShare/ShareViewController.swift and docs/guides/phone-app.md ("Each share
starts in a fresh process"). It belongs in a guide to building a share extension for a fleet's sessions.
