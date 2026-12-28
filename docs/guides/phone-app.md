# Building the phone app

Fleetlayer's phone app is one Kotlin Multiplatform project with shared Compose Multiplatform screens, for the iPhone
and Android alike; it's the iPhone app on the App Store and the Android app on Google Play (version 0.3.2 in both). Before it, the apps were SwiftUI on the iPhone and Jetpack Compose on Android, with one Swift core
underneath, and several of the traps below come from them. Building them turned up the same kind of trap again and
again: something an agent can't see without a phone in its hand, a SwiftUI default that looks right in a preview and
breaks in use, or a step of Apple's publishing that nothing warns you about. This page collects them, each as the trap, why it
happens and the fix, with where the code lives. It's for anyone changing the apps, and for anyone building a native
client of their own.

The code: `apps/mobile/shared` (the shared Kotlin core and screens), `apps/mobile/iosApp` and `apps/mobile/androidApp`
(each platform's host), `apps/approve` (approving with Touch ID or Face ID, on the Mac and the phone). The earlier apps
are beside them: `apps/mobile/core` (the shared Swift package), `apps/mobile/ios` (the SwiftUI iPhone app),
`apps/mobile/android` and `apps/mobile/android-core` (the first Android app and the core's bridge).

## One Swift core for the iPhone and Android

A second app written from scratch in Kotlin would mean a second copy of every rule (the outbox, the timeline, how
sessions are arranged, what a message says), and the two would drift apart. Instead the core is a Swift package that
uses Foundation and nothing from Apple's UI, and it's built for Android with the official Swift SDK for Android. Only
the screens are written twice.

Kotlin reaches the core through four JNI functions that take and give JSON as UTF-8 bytes. Use bytes, never Java
strings: JNI's "modified UTF-8" mangles emoji. Kotlin does the HTTP with its own library, certificates and token; the
core decides which requests to make and suspends until Kotlin answers, so the device token never enters the core.

What to know before you start:

- **The Swift toolchain, its Android SDK and the NDK must match exactly.** Keep their versions in one file that the
  container build, the build script and CI all read (`apps/mobile/android-core/versions.env`).
- **Keep `FoundationNetworking` out of the Android build.** Linked statically it brings libcurl, which wants a TLS
  library Android doesn't have: `dlopen failed: cannot locate symbol "X509_free"`.
- **A Swift trap is a native crash of the whole app,** not a Kotlin exception. A force-unwrap or a failed
  precondition behind the bridge takes the app down. So the bridge answers bad input with an error, and a test feeds
  every function nonsense. The crash's message is in logcat and the tombstone, but its Swift frames are named only
  from the unstripped library: keep those for every release.
- **It costs about 22 MB of download per ABI,** nearly all of it ICU, which Foundation needs for string comparison
  and formatting.
- **The bridge can be tested on an emulator with no app at all:** dex the Kotlin test and start it with
  `app_process`.
- **Homebrew's `avdmanager` didn't see installed system images** ("Valid system image paths are: null"). The one
  from the SDK's own `cmdline-tools;latest` did.

Builds and tests run on the build server like everything else: `scripts/on-dev swift-test` for the core,
`scripts/on-dev android-core`, `android-test` and `android-app` for the bridge and the Android app, and
`apps/mobile/android-core/scripts/android-device.sh` to run the Kotlin test on an emulator or a phone. The details are
in `apps/mobile/android-core/README.md`.

Not tested yet: a device with 16 KB memory pages, and a physical Android phone.

## Testing without a phone in hand

An agent can compile and install an app but can't see or touch the device. Every behaviour bug (text left in the
input after sending, a scroll that stops short, a tab bar that comes back late) waited for a person to hit it.

The fix is a made-up fleet served inside debug builds by a `URLProtocol`. Launched with `-demo`, the app needs no
control plane and no sign-in, and starts from cleared state. XCUITest tests then drive the conversation in the
simulator. The demo lives in `apps/mobile/ios/Fleetlayer/Demo.swift`, the tests in `apps/mobile/ios/UITests/`; run
them with `xcodebuild … -destination "id=<simulator>" test`.

Boot one simulator, reuse it, and shut it down when the run ends (`xcrun simctl shutdown <id>`). Simulators left
running on a laptop add up: four of them, each with its SpringBoard busy, once froze the Mac they ran on.

**The demo isn't a test fixture.** App Review and anyone without a fleet look around in it. The tests found their
place by numbers in the made-up messages ("Answer 150."), which reviewers would have read too. So the numbers appear
only under the tests' own launch argument, and the demo stays something a stranger can read.

**Screenshots that keep themselves up to date.** One UI test opens every screen of the made-up fleet in turn, light
and dark, each by the launch arguments the Android app's pictures use, so both platforms show the same screens
(`apps/mobile/iosApp/UITests/ShotsTests.swift`; `scripts/shots <simulator> <folder> [screens]` runs it). It takes the
shared app people run, not a copy kept for pictures: the iPhone pictures once came from an older SwiftUI app that
nobody used any more, and showed a tab bar the real one had lost. CI runs it on a simulator of
its own for every change to the app (`.github/workflows/ios-screenshots.yml`) and sends the pictures to
[VisualCI](https://visualci.com) as a suite of their own. A changed screen waits there for review; once approved on
main it's published at a stable address ([the gallery's list](https://app.visualci.com/g/docspring/fleetlayer.json)),
and the website's screenshots page (fleetlayer.ai/screenshots) and the App Store listing take them from there. The workflow runs on every
push, so the check always arrives, but a quick job decides first: when the app didn't change, it sends VisualCI an
empty build (`visualci build create --name ios --subset`, then `finalize --allow-empty`) that carries the last
pictures forward, and the macOS runner isn't asked for. A workflow skipped with `paths:` would leave no check at all.
To get the same pixels on every run:
- the demo has a fixed moment (`-frozen`): every time it hands out and every time the app shows ("4 min ago", "runs
  out in 9 hours", "Runs dry Wed 5:41 AM") is counted from it. SwiftUI's `Text(date, format: .relative(…))` and
  `Date.formatted(.relative(…))` always count from the real clock, so the app writes those through a formatter
  given the moment instead;
- the time zone, language and region are set in the test's launch (`TZ`, `-AppleLanguages`, `-AppleLocale`), and the
  status bar is set to 9:41 with `xcrun simctl status_bar … override`;
- anything that moves stops: a working session's dot breathes, and two runs caught it at different points;
- dark is chosen by the app's own theme setting at launch: `XCUIDevice.shared.appearance` left the app light;
- the iOS version is part of VisualCI's platform (`ios-26.2/iphone-17-pro`), since a new simulator draws a little
  differently and starts its own baselines.

## Screens

**A message box that grows, then scrolls.** A `UITextView` in a `UIViewRepresentable` spilled its text out of its grey
box in three ways:
- `sizeThatFits` answered nil for some proposals, so SwiftUI fell back to the view's one-line size;
- a text view made taller than the box, to take taps under it, drew lines outside it;
- after an autocorrection and two returns, the cursor's line sat half below the edge.

The fix:
- always answer `sizeThatFits`, with the offered width, or a very wide one when asked how wide the view could be;
- wrap the text view in a plain `UIView` whose extra strip takes the taps and makes the text view first responder;
- turn scrolling on only past six lines;
- correct `contentOffset` after each change and each selection change.

**On iOS the message box is a `UITextView`, not Compose's field** (sc-10158). Compose Multiplatform draws the whole
screen itself on iOS and rebuilds text input over it (the keyboard, the edit menu, selection). On iOS 27 pasting into
that field put nothing in it, while every paste test passed on iOS 26. The box is now a native text view in a
`UIKitView` (`MessageField.ios.kt`), so paste, dictation, autocorrect and selection come from iOS. Android keeps
Compose's field, which is Android's own. What the join needs:
- Compose sets the height: the text view measures its words and reports one to six lines, then scrolls.
- Compose's focus follows the text view (a tap into it requests focus; clearing focus resigns it), so "a tap outside
  hides the keyboard" still works.
- `placedAsOverlay = true`: placed under Compose's drawing, the rounded box's corners show the window behind the app.
- `NonCooperative` touches, so the text view's own selection dragging isn't held back to see whether the chat scrolls.
- `accessibilityIdentifier` isn't on `UIView` in Kotlin/Native, and casting to the protocol that has it throws: set it
  with `setValue(_, forKey = "accessibilityIdentifier")`.

**Selecting part of a message: in place, as in every app** (sc-10159, sc-10515). A long press on a message starts a
selection where it is, with handles and the system's edit menu (Copy, Select All): Compose's `SelectionContainer`,
which on iOS shows iOS's own menu. An earlier version offered Copy and Select Text and opened the message in a sheet
with a read-only `UITextView`, to get iOS's own selection (auto-scroll at the edge, a tap that keeps the selection);
people found the extra menu strange, so it went. Addresses in messages and in questions are links: the app finds
bare `https://` addresses in the text (leaving out a sentence's closing punctuation and an unbalanced bracket), and a
tap opens them. In UI tests on iOS 27, check what was copied by pasting it into the message box: the test runner may
not read the app's pasteboard and sees it empty.

SwiftUI gestures placed outside the representable never fired. `apps/mobile/ios/Fleetlayer/MessageField.swift`.

**A chat that never blanks.** The control plane's list of sessions leaves a live one out for a moment while its node
reconnects (a restart, a deploy, a network change). A chat shown only while its session was in the latest list
flashed "ended" and lost the message box each time. The chat keeps the session as last heard, shows "Reconnecting…"
while it's missing, and calls it ended only on the session's own word (it stopped running) or after its node has been
back 45 seconds without it. A session in the same tab with a new ID (resumed elsewhere) is followed, and the draft
moves with it, its pictures and files too (`Chats.draftFiles`, kept with the words since sc-10161). `SessionStanding.kt`; the demo's `-demoBlip missing|plane|ended|moved` makes each happen 8 seconds
after launch, and `UITests/ChatTests.swift` checks the conversation and the draft stay through each.

**A search box on a list under a large title.** The system's `.searchable` on a `List` with a large title left a wide
gap under the box, and leaving the search slid the heading down the screen and snapped it back. The screen's own box
in a `safeAreaInset(edge: .top)`, with the navigation bar hidden, fixes both and lets other things (a row of counts)
hide while the box is focused. `apps/mobile/ios/Fleetlayer/SessionsView.swift`.

**Context menus on several things in one list row.** In a `List` or `Form` row, a long press on any of them opens
the row's first context menu, so "Remove" on the third picture removed the first. Use a long-press gesture on each
item and a confirmation dialog in place of the menus. `apps/mobile/ios/Fleetlayer/Icons.swift` (`RemovesPicture`).

**One set of layout measures.** Each new screen placed its title and sized its rows by its own numbers, so titles sat
at different heights and two lists had different row heights. One file of measures that every tab's title and every
list row reads keeps them the same. `apps/mobile/ios/Fleetlayer/Design.swift`.

**An icon library as a font.** 1,500 icons as images would be thousands of asset files. An icon font (Phosphor's
filled weight, MIT) is one 450 KB file plus a JSON list of names, code points and search words, made from the
library's own metadata. Register the font once with `CTFontManagerRegisterFontsForURL`, draw an icon as a `Text` of its
code point, and keep only the icon's name on the server, so another client can draw it its own way. A lazy grid
inside a form row kept its old height when the results changed, leaving a gap; plain rows of fixed-height cells
don't. `apps/mobile/ios/Fleetlayer/IconSet.swift`, `Icons.swift`, and the font's notice in `NOTICE`.

## Which version of the API it speaks

Every request carries `Fleetlayer-Contract: app-api=1` (`APP_API_OFFER` in `core/API.kt`), the versions of the app API
this build speaks ([Compatibility](../compatibility.md)). A control plane with no version in common answers 426 with a
sentence saying which side to upgrade; the app shows it as is at the top of Sessions (`Link.OUTDATED`), with a tap to
the store when `upgrade` is `app`, and keeps asking on its usual backoff. Once the fleet answers, the app reads the
control plane's capabilities from `GET /v1/contracts` (`AppModel.planeCan`): a feature newer than the version it offers checks
there before it's shown. Only to show or hide a feature: that answer is public and unsigned, so nothing that protects
(sealing, signatures, what the app refuses) may depend on it ([Pins](../compatibility.md#pins-never-agreeing-less)). When the app API's version goes up, raise `APP_API_OFFER` to the range this build speaks.

## Notification settings and icons come from the control plane

What notifies the person, on which devices, and their mutes are kept on the control plane
([Notifications](../notifications.md)), so every app follows one set and an agent can set them up. Each session in the
device's fleet carries `notify` (`{events, devices, muted, byAgent}`): show a local notification only when `events`
holds its kind (`done`, `message`) and `devices` holds this kind of device, and write the person's changes back with
`PUT /v1/me/notify`. A session's `icon` comes from the control plane's icon rules; the person's own icon for it (their view)
still wins.

## Asking for notifications

Ask with the reason first, and only when there's something to notify about. The app reads what the system says
without asking (`PushPlatform.permission`) and asks the system (`token()`, whose first call brings up its question)
only after the person says yes to its own question: "Turn on notifications? So your agents can reach you.", with a made-up
notification showing what one looks like (DESIGN.md: show what a notification will be before the system asks). It asks once a fleet offers a push relay (`push.relays` in `GET /v1/me`), never on a fleet that doesn't
push, and only once the fleet shown has a session: someone who has just set up their first computer is asked after
starting their first session, not between pairing and starting it (sc-12894). "Not now" is kept (`push.later` in its preferences), and from then on Settings offers "Turn on notifications"
instead. A refusal at the system's question leaves only the system's settings, which Settings opens. The system asks
only once, so asking with no reason spends that one chance (sc-11101).

## Starting a session from the phone

The New Session pane (the + on Sessions) is filled from `GET /v1/sessions/start` ([protocol](../protocol.md)), never
from lists in the app: each machine the person may start on, its harnesses, its session managers (the first is the
one it uses when none is named, so the app doesn't name it), the folders its sessions worked in, and its room. The
machine with the most room is chosen first, as the control plane orders them when it refuses a start onto a full one;
a full machine is marked and greyed out in the list, since a start there is refused until it has room. The start
goes through the same checks as `fleetlayer session start`, as the person.
A machine of theirs with no agent installed isn't offered. New Session says so instead, with what to do: install
Claude Code or Codex there, then run `fleetlayer up --add claude-code` (or `--add codex`). `fleetlayer up` on such a
machine ends with the same line.
Name and folder are optional, so someone who has just installed Fleetlayer needn't know a path on their computer:
with no name the session is the harness and the machine's next number (`claude-1`, each machine's `defaultTabs`),
and with no folder it works in a new one named after it, `~/fleetlayer/claude-1` (`defaultFolder`, and `folderRoot`
for a typed name), which the computer makes. The app shows both as placeholders.
Each machine's `owner` says who else reads what's started there: a team's machine (`team:<name>`) is marked shared,
and the form names the team ("everyone" for `tenant`). The person's own machines and ones nobody owns say nothing:
on a fleet of one there's nobody else, and with several people only admins read an unowned machine.
When the control plane suggests no machine (every one with room is shared), the form picks one of the person's own or
an unowned one with room, and otherwise none: the person chooses a shared machine themselves.

Nothing needs typing (sc-12517). A control plane from sc-12518 on sends each machine's `defaultTabs` (the name a start
with none gets, per harness) and `folderRoot`, and the empty Name and Folder fields show them as placeholders: the
harness's next name ("claude-3"), and "New folder: ~/fleetlayer/claude-3", which follows the name typed by the control
plane's own rule (`StartNode.folderFor`, a copy of `scratch::folder`). A start sends them blank and the computer fills
them in. A folder typed is a path on the computer, starting with `/` or `~/`. An older control plane sends no
defaults, and then a name and a folder are both needed, as before.

The new session isn't in the fleet the moment the start answers: the pane waits for the fleet to list it (a few
seconds at most) before opening its conversation, or the conversation would open on "This session is gone".

A start can take as long as the machine does: the control plane gives the node 170 seconds, so the start request waits
180 (`APIRequest.START_WAIT_MILLIS`), longer than the app's usual 75. Start shows a spinner until it answers, and the
keyboard goes so a failure under the last field is seen. An answer that never came may still have started the
session, so the form looks for it in the fleet's list for about ten seconds before saying it couldn't reach the fleet.
A start refused with `data.mayHaveArrived` (Claude Code's first-run setup, its sign-in or the folder trust question,
which only someone at the computer can answer) did open its session: it shows as a warning (an orange warning sign
before it, the words in the footer's usual grey) rather than as a red failure. When the refusal's `data.screen` names
the screen (`first-run`, `login` or `trust`), the app says it in its own words from the copy deck
(`new_session.setup`), with the command that reaches the session (`fleetlayer attach <tab>`) in code's face and a Copy
button under it (sc-12892). The machine's own sentence, written for agents and the CLI, shows only when no screen is
named (an older computer). Start becomes Done, since a second start would only ask for a name that's taken.
`-demoPage new.setup`, `new.trust` (a long folder) and `new.starting` show these states for the pictures.
`shared/.../app/NewSessionForm.kt`, `ui/NewSessionSheet.kt`.

## Questions that don't stop the session

An agent can ask the person something and keep working (a session's `forms`, [protocol](../protocol.md)). The phone
shows each one as a card in the conversation, under the agent's last words, marks the session's row with a "?", and
lists it under Needs you (below), where it's answered on a screen of its own. A question's own-words box grows to eight lines and Return starts a new one, as in a
message (a blocked session's menu keeps one line: Claude Code's own box takes a line break as Enter). A question stays in the list while its answer goes, Send turning into a spinner, and leaves only once its session
has taken it; a refusal shows why, with what was picked and typed still there (sc-11445). Every answer is written to
the phone (`form-answers` in the fleet's files) before it's sent, and sent from the app's model, never from the card:
a build that hid the question on Send took its card off screen, and that cancelled the answer a few milliseconds in
(the control plane logged each as a 499, client closed the request), with nothing kept to retry. One that can't reach
the control plane says so on the question ("Not sent: your fleet couldn't be reached"), can be changed ("Change the answer"), and
is sent again after 2, 5, 10, 30 and then every 60 seconds; since it names the form's version, sending
it twice can't answer anything twice, and the phone's own earlier answer coming back as `answeredBy` counts as taken.
The card reuses the blocked-prompt card's pieces: a form becomes a question prompt (`SessionForm.asPrompt`), each
option numbered by its place in the form, so what the card gathers maps straight back to the answer's `chosen`.

A question outlives its session. When the session ends or its machine restarts, the control plane keeps listing it as ended
while it has questions, so the card stays in its conversation and on Needs you, marked "This session has ended:
answering resumes it." Answering resumes the session with the answer as its first prompt, and the control plane's `note` on the
reply (resumed, or couldn't be and the answer is kept) shows under the conversation's last entry and at the top of
Needs you for ten minutes, since the card itself goes once the question is answered. Under Send, Dismiss ends a question
without an answer (`dismiss: true`, no answers): it leaves every screen and its asker is told. A dismissal goes
through the same queue as an answer when there's no connection.

Lessons from an earlier forms screen shaped it. Answers go back through the control plane in the form's own shape, not as a
comment the agent has to go and find. Nothing is sent on a tap: a question with several parts is filled in, then sent
once. The answer names the version it was given to, so one the agent has since changed is refused rather than applied
to a different question, and a second answer is told who answered first and from which device. A form addressed to
one person (`to`) is shown only to them. `shared/.../core/Forms.kt`, `app/Chats.kt` (`forms`, `answerForm`,
`dismissForm`, `formNote`), `ui/ChatList.kt` (`FormView`).

## Needs you: everything waiting for you, in one tab

Needs you, the second tab beside Sessions, replaces the Approvals tab and the Questions row: approvals, questions, steps an agent left for you
(`fleetlayer ask --done`), pages to look at and sessions stopped on a prompt, in one list read from `GET /v1/todo`
([the questions plugin](../plugins/questions.md#needs-you)). The tab is always there, and its badge (and the app icon's)
is the number waiting.

- **One row per item:** its title, who asked and how long ago ("just now", "5m ago", "2h ago", "yesterday", then the
  day: "3 Dec"), the same words as the dashboard's; the open item says it after who asked ("docs on server · 5m ago").
  A tap opens it: an approval's screen (Refuse, or Approve with Face
  ID), a question's choices and own words, a step's **Done** and **Snooze**, a page's **Open the page**. A question
  with one pick answers on one tap: each choice is a button, and **Send answer** appears only for words you type. A
  question with several parts or several picks takes **Send answer** once each part has its answer. A stopped session
  opens its conversation.
- **Sessions waiting for usage that the overflow account could pay for** come as one item, to the organisation's
  admins, on a fleet that chooses which sessions may use it: when usage is back, whose extra usage pays and what's left
  of its monthly limit, then each session with a switch (past five, one per machine, and Show all). A switch chooses
  that session at once; one the fleet refuses goes back, with why. Nothing is kept to send later: it spends money.
- **Every item has a box to write in,** always open, because words to the agent are how you redirect it. On a step or
  a page, the arrow inside the box (shown once there are words) gives the agent your words and keeps the item, and
  **Done** finishes it, with your words or without.
  On an approval the box writes to the agent that asked without deciding.
- **At your desk or away:** while the fleet reads you as away, the items that need your desk or one machine fold into
  one row ("3 for your desk"). At your desk it's one list in the order they were asked. With no reading, nothing folds.
- **What you type into a question is kept** on the phone as you type (`answer-drafts.json` in the fleet's files), so
  it's there after you leave the question, restart the app, or the agent asks a new version of it
  (`fleetlayer ask --replaces`). It's cleared once the answer goes, when you dismiss the question, and at sign-out.
- **A question withdrawn while you were answering it keeps your words:** it stays open saying "<session> withdrew this
  question. Your answer is still here.", with **Send it to <session> as a message**, **Copy** and **Discard**, as on the
  dashboard. One withdrawn while the app was closed waits at the top of Waiting until you do one of the three, for up
  to a week, as on the dashboard.
- **Snooze is per item:** until you're at your desk, for an hour, until this evening or until tomorrow morning.
- **Nothing leaves until it's taken:** sending words, Done and Snooze keep the item where it is, with a spinner on the
  button pressed, until the control plane takes it; only then does it leave the list or move. Each is written to the
  phone first (`todo-actions.json` in the fleet's files) and sent from the app's own scope, so leaving the screen
  doesn't cancel it. Without a connection the item says it wasn't sent and that it's trying again, with Cancel; a
  refusal shows the control plane's reason on the item. Approve and Refuse spin the same way while a note or the
  decision is on its way.
- **The next item opens after each answer.** Done, a reply, Approve, Deny or words sent: the item below it opens in its place (the one above when it was the last), and the list comes back only when nothing is left. A refresh never moves you: when the item you have open is answered somewhere else, the next one opens.
- **Done keeps what you answered.** Waiting | Done at the top switches to everything you answered, did, decided or dismissed, from the phone, the dashboard or a terminal, newest first. Each opens to what was asked, your answer and when, with a box to follow it up with the session in your own words; a session that has ended picks up where it left off. A control plane from before the history shows no Done.
- **Nothing waiting says "All caught up",** with how many of your sessions are working and the way to them, then the last three you answered, each a tap from its follow-up, and All answered for the rest.
- **Pushes:** a tapped notification opens its item (`open.todo`), and the sealed note's `count` sets the icon's badge.
- **The icon's badge follows Needs you everywhere.** Answer, snooze or dismiss something on the dashboard or in a
  terminal and the badge on the phone changes within seconds. It clears when nothing waits. The control plane
  sends the phone a silent badge update ([the push relay](../push-relay.md#keeping-the-badge-right)), which the app
  opens in the background. With the app open, the badge is set again each time Needs you is read and whenever the app
  comes back.

`shared/.../core/Todo.kt`, `app/Todos.kt`, `ui/TodoScreen.kt`. Run it with `-demo -demoApprover -demoPresence away`.

## Changing a session's model

A session's menu has **Model** (sc-10673) when its node says its model can be changed from outside
(`meta.capabilities.model`, the models on offer): the item names the model it's on (`meta.model`, never guessed: just
"Model" while the node doesn't know), and the list ticks it. Choosing another sends `POST /v1/sessions/model`
(`{to, model}`) as the person, which takes a few seconds while the node changes it in the session: a badge says
"Switching to …", then "Now on …" with the model the answer names. It changes that session only, and works while
the session is working. A refusal is an error notice in the fleet's own words (it's waiting on a prompt, there's
unsent text in its input box, its harness doesn't offer that model); a control plane without the route says the fleet
can't change models yet. `core/Models.kt` (`SessionModel`, `Capabilities.Models`), `Chats.setModel`,
`ui/SessionScreen.kt`. The made-up fleet's onboarding session offers four models and refuses one.

## Renaming a session

A session's menu has **Rename** (sc-12754) when its machine says the session's tab can be renamed
(`meta.capabilities.rename`: herdr's sessions). It opens a sheet with the name filled in, and a note under the field: messages and approvals sent to the old name won't arrive. Save sends `POST
/v1/sessions/rename` (`{to, tab}`) as the person and stays busy until the machine has renamed the tab, then closes. The
session keeps its place on the screen, since the app follows it by its session ID. The sheet checks the name as the
machine does (up to 64 characters, no `@` or backtick, not starting with `-`), so Save is off for a name that would be
refused. A refusal (another session has the name, the person may not start a session by that name) shows in the
sheet in the fleet's words. `ui/RenameSheet.kt`, `Chats.rename`; the made-up onboarding session renames, and refuses
`docs` and `api`.

## A session the account rotation moved

When the account rotation moves a session to another Claude account (sc-12967), the conversation says so where it
happened: "Moved to another account by the account rotation", then the time. The line sits between what came before
the move and what came after, as a finished turn's time does. The app reads the session's `moved` field in `/v1/fleet`
(`{at, by}`, the latest move only, kept for the 7 days the control plane keeps `session.status` events). A move older
than everything loaded waits until older messages load, so the line never sits at the top by mistake. The words are in
the copy deck (`[session.moved]`), shared with the dashboard. `Chats.makeEntries`, `ChatEntry.Kind.Moved`; the made-up
planning session was moved between its last two turns.

## Running a session's slash commands

A session's menu has **Commands** (sc-10689) when its node lists the slash commands that can be typed into it
(`meta.capabilities.commandList`: Claude Code's `/compact` and `/clear`, the ones that run with no arguments and open
nothing in its terminal). Choosing one sends `POST /v1/sessions/command` (`{to, command}`) as the person; a badge says
"Sending …", then "Sent …". `/clear` asks first, since it drops the conversation from the session's context. The node
types one only while the session is idle, so a refusal is an error notice in the fleet's words (it's working, waiting
on a prompt, or someone is typing in it); a control plane without the route says the fleet can't run commands from
here yet. `core/Models.kt` (`Capabilities.Command`), `Chats.runCommand`, `ui/SessionScreen.kt`. The made-up fleet's
onboarding session offers both and refuses `/clear` while it waits on its prompt.

## Sealed messages

What you send a session goes sealed to its machine (sc-10486) once the phone's approver key counts and the machine
agrees the link capability `say-messages-key`, so the fleet's server carries it unread:
- The phone signs each message with its **messages key**: a third hardware key beside the approver keys
  (`<tag>.messages`), made with no presence prompt. Its one method signs under the say's domain
  (`fleetlayer-say/device/1`), so it can't sign a secret put, an approval or anything else.
- The first time, the approver key that approves vouches for it under its own domain
  (`fleetlayer-messages-key/device/1`), behind one Face ID or fingerprint, and the phone posts the vouch to the sign-in
  service (`POST /workload/messages_keys`). It asks the service first, so a phone whose key is kept already never
  prompts. Turning the prompt down sends in the clear until the app starts again, except to a machine it has sealed to before:
  there it asks again at the next message.
- The machine's keys come from the sign-in service, as for a secret, and a message is sealed again at each try, since
  a machine takes one only for ten minutes.
- **No falling back.** The phone remembers each machine it has sealed a message to, by the fleet's address, in its
  own preferences. Signing out of the fleet and back in keeps that list. From then on a message there that it can't seal
  (the machine stops offering the capability or its keys, the session leaves the list) isn't sent, with the reason
  under it; one the sign-in service can't be reached for waits and tries again. Deleting the app, or moving the fleet
  to a new address, starts the list again.
- The composer says, under what you're writing, when a message will go in the clear ("Not sealed: your fleet's server
  can read this."). For a machine it has sealed to before and can't seal to now, it says "Can't send: sealing isn't
  working right now.", and Send stays off.
- **Notes and follow-ups in Needs you** are sealed the same way (sc-12455). The phone writes the whole message, with the
  words the control plane would have put before yours (`notePrefix` on an item, `followUpPrefix` on an answered row). It
  posts only the sealed copy and its message ID. When a follow-up's session has ended, the control plane answers `ended`
  and sends nothing, because resuming a session needs its first prompt in words it can read. The phone then says so, and
  only a second Send resumes the session with your words unsealed. A follow-up whose row names no session to seal to
  asks the same way. Under both boxes, the phone shows the composer's line when your words will go unsealed, or won't be
  sent. Done with a note sends the note sealed first, then marks the item done. When the item's session has ended, Done
  asks first, as a follow-up does. Typed answers to a question's form still go unsealed (sc-12477).

## Sending a secret to a machine

A session's menu has **Send a secret** (sc-10401) on the person's own machines, once the phone's approver key counts:
a name, the secret, and the variable the machine's `fleetlayer secrets run` sets. It's the device half of
[handing a secret to a session](../credentials.md#handing-a-secret-to-a-session), and the phone does what a node does
for `fleetlayer secrets put`:
- It reads the machine's sealing keys from the fleet's sign-in service (`workload/node_keys`), never the control plane,
  and checks the binding's Ed25519 signature against the workload key a person confirmed there, for this tenant and
  this machine. The tenant and the person come from the sign-in service's record of the phone's own approver key
  (`workload/approver_keys`), which is what the machine checks the signature against.
- The approver key that approves signs the put behind Face ID or a fingerprint, under its own domain
  (`fleetlayer-secret-put/device/1`), so the signature can't stand for an approval.
- The phone seals it to both of the machine's age keys, the post-quantum one inside, so the control plane carries
  ciphertext only. On Android that's BouncyCastle (`AgeSeal` in `AgePq.kt`); on iOS, Kotlin/Native can't call
  CryptoKit, so `AgeSeal.swift` does it with CryptoKit's X-Wing HPKE (iOS 26 and later) through `IosSealingBridge`.
  Both were checked against the `age` command's own reading of what they wrote.
- The machine answers with a receipt (a hash of the put's nonce); a wrong one isn't shown as sent.

While it sends, the form stays on screen with an info notice ("Sending to …") and takes no input. Once the machine's
receipt checks out, the sheet closes: the session's chat shows that the secret arrived. A refusal is an error notice
naming the check that failed ("Not sent: …"), with the form kept as typed to send again. Notices are the web pages'
four kinds in the same colours: success, info, warning and error (`ui/Notice.kt`).

Nothing typed is kept: no draft, no saved state, no log. The sheet is left out of the app switcher's picture (and, on
Android, out of screenshots). On iOS the cover goes up when the app goes to the background or loses focus, except
while the app's own Face ID prompt has it, so approving doesn't black out the screen. The made-up fleet's
sender stands in for the sign-in service, the prompt and the machine (`DemoSecretSender`). `core/SecretPut.kt`,
`app/SecretSender.kt`, `ui/SecretSheet.kt`.

## A website's icon from its address

Asking a site for `/favicon.ico` gets a 16-pixel icon or nothing. Read the front page's `<link rel="…icon…">` tags
instead, and prefer:
1. PNG;
2. then the home-screen icon;
3. then the largest `sizes`;
4. only then the usual paths (`/apple-touch-icon.png`, `/favicon.png`, `/favicon.ico`).

Fetch over HTTPS only, with a size limit, and keep nothing the image decoder can't read.

Sites made from a starter template often link one `favicon.svg` and nothing else, and iOS can't read an SVG as a
picture. The app draws it in a web view that's in the window but under everything, as an `<img>` with scripts off so
nothing in the drawing runs or fetches, then takes a snapshot. Set the scroll view's `contentInsetAdjustmentBehavior`
to `.never`, or the status bar pushes the page down and cuts off the drawing's foot.
`apps/mobile/ios/Fleetlayer/IconPictures.swift` (`SVGPicture`).

## Signed in to several fleets

State kept per fleet in files with one fixed name each (the outbox, drafts, saved conversations) is overwritten, or
sent to the wrong fleet, the moment a second fleet is added. Each fleet gets:
- a prefix for its file names (the first fleet keeps none, so nothing moves on upgrade);
- a Keychain entry of its own;
- its own folder of pending pictures.

Work that outlives a switch, such as the sender's saves, takes its fleet's prefix when it starts, and a request that
answers after the switch is dropped. The other fleets are followed only enough to count the sessions waiting on the
person. `apps/mobile/ios/Fleetlayer/Storage.swift` (`Account`, `Files.scope`) and `AppModel.swift` (`leave`, `enter`,
`watchOthers`).

## A link that opens the app on a fleet

A sign-in service can send someone who just accepted an invite straight into the app, on the right fleet:
`ai.fleetlayer.mobile:/connect?fleet=<the fleet's address, URL-encoded>`, as a button or a QR code (the phone's camera
opens it). The app fills the address into its first screen, or into "Add a fleet" when it's already signed in to
another, and shows a fleet it's already signed in to. It accepts only `https://` addresses (`http://localhost` too in
debug builds), and never signs in by itself: a link any web page can open only fills in a field, and the person taps
Continue.

It's a custom scheme, not a universal link, because an app's associated domains are fixed when it's built: a
self-hosted fleet's own address could never open it. Without the app installed the link does nothing (Safari says the
address is invalid), so a page offering it keeps the "type this address" text and the store links beside it.
`apps/mobile/shared/.../app/ConnectLink.kt`; iOS registers the scheme in `project.yml` (`CFBundleURLTypes`, which
leaves `ASWebAuthenticationSession`'s callbacks on the same scheme working) and hears it with `onOpenURL`; Android's
existing intent filter catches it, and `Foreground.android.kt` tells it apart from the sign-in sheet's answers.

### Pairing from a QR code

The second form is a universal link on fleetlayer.ai, for the QR code `fleetlayer up` prints (an admin can also make a
code with `fleetlayer admin device pair [<handle>]`):
`https://fleetlayer.ai/connect#fleet=<host[:port]>&pair=<code>&pin=<pin>`. Everything rides in the fragment, which never
reaches fleetlayer.ai's server; the address is a bare host with https implied, and one carrying a path, a user, a query
or a fragment is refused, as is a link naming `fleet`, `pair` or `pin` twice, or with a `pin` that isn't 43 characters
of base64url. On a phone with the app the link opens it
(`applinks:fleetlayer.ai` in the app's entitlements, matched by the site's apple-app-site-association file); on one
without, the page leads to both stores and then "Open in Fleetlayer", which rebuilds the app's own link from the
fragment. The scheme form takes optional `pair=` and `pin=` too.

Android doesn't open the link in the app yet: its manifest has no `https` intent filter for fleetlayer.ai/connect,
though the site serves `assetlinks.json` when `ANDROID_CERT_SHA256` is set. So on Android the page opens in the
browser, and its "Open in Fleetlayer" button opens the app with the same link.

The pin is the SHA-256 of the control plane's TLS key (its certificate's SubjectPublicKeyInfo), base64url without
padding. The control plane keeps that key when its certificate is renewed, so a certificate someone else got for the
same name, such as whoever runs a relay between the phone and the computer, doesn't match it. A link with a pin sends
its pairing code only to a server presenting that key, and the fleet keeps the pin: every later request with the
phone's device token goes only to that key too. The check is the platform's, while the connection is set up and before
any of the request goes (OkHttp's certificate pinner on Android; on iOS the system's own trust check and then the
leaf certificate's key), and a pinned connection follows no redirects. Signing in again or typing a device token for a
pinned fleet keeps its pin; only pairing from a scanned link changes it.

A link with a pairing code always stops at "Connect to <host>?", the host shown exactly as it will be used, with one
Connect button and Cancel. A host on Fleetlayer's relay (`<random>.fleetlayer.link`) means nothing to the person, so
there the headline asks "Connect to a computer through Fleetlayer's relay?" and under it "Check that
your computer shows:" stands over the host on a line of its own, in monospace and never broken, to compare with the
address `fleetlayer up` prints above its QR code. The link never carries the
computer's name, and the words never say the code came from the person's computer: any page can open a link to
anyone's relay name. Connect trades the code (`flp_`, ten minutes, works once) at `POST /v1/devices/pair` for an
ordinary device token, kept as a signed-in device's would be: no sign-in sheet and no passkeys. A 403 or 409 is final
and the code is dropped; no answer keeps it to try again. A 403's `reason` picks the app's own words ("That code was
used already", "That code expired", "That computer didn't make this code"); the fleet's text is never shown. The code lives only in the form, never in logs, crash
reports or saved state.

When the server answering at the host presents another key than the link's pin, nothing is sent and the code is kept:
"This code came from a different computer than the one answering at <host>. Run fleetlayer phone on that computer
again and scan the new code." A code for a fleet the phone has pinned to a different key doesn't ask "Connect to
<host>?": it warns "This code is for <host>, but a different computer is answering there than the one this phone
knows. Continue only if you've just moved or rebuilt that computer and ran fleetlayer phone on it.", with Cancel as the
button and "Connect anyway" as the quiet link. The fleet's old pin stays until the new pairing succeeds. A code with
no pin for a pinned fleet pairs over the pin the phone has, so it can't unpin the fleet; a pinned code for a fleet the
phone has without a pin asks as before, and pins it. A pinned fleet's requests go only over https: an `http://`
address or another port for a pinned host is refused before anything is sent.

## Sharing a screenshot straight to a session

The share sheet's "Fleetlayer" is an iOS share extension: a second program in its own sandbox, which can't read the
app's files or its Keychain items. Sending from it needs four things the app leaves where the extension can reach,
all through one App Group:

- **The sessions to offer**, in a file in the App Group's folder (`share.json`): each fleet's sessions as last heard and
  the one opened last, written a moment after the list changes and at once when a session is opened. The extension
  shows that list at once and asks the fleet for the live one while the person types.
- **The device token.** An App Group's ID is also a Keychain access group, so each token gets a copy there, written and
  deleted with the app's own; a token saved before the update gets its copy the first time the app reads it. The app's
  own items stay in its default group (no `keychain-access-groups` entitlement, which would change that default and lose
  them).
- **The messages key**, so what's shared goes sealed as the app's messages do (sc-12541). The iPhone app makes it in
  the Secure Enclave with the App Group as its Keychain access group, and finds and deletes it there alone; one made
  before then, in the app's own group, is deleted when the new one is made, and the app vouches for the new one with
  one Face ID the next time it seals. The handoff names each fleet's approver key ID and sign-in service. The notifications
  extension is in the App Group too, so it could sign with the key as well; the key signs only messages, and the
  approver keys stay in the app's own group. The share extension seals with the key, and never makes or vouches for
  one. A message it can't seal never goes in the clear to a machine that takes sealed messages: it waits for the app,
  which seals it (or says why it can't) and sends it. The extension keeps its own list of machines sealed to: one it
  has sealed to never gets a message in the clear from it.
- **Suggestions.** Each session the person opens is donated as an `INSendMessageIntent` (its identifier the session's
  address), which puts it in the share sheet's top row; the extension lists `INSendMessageIntent` in `IntentsSupported`
  and reads `extensionContext.intent` to pick it. The app needs `NSUserActivityTypes` with `INSendMessageIntent` too.
  Without a picture each suggestion is a grey circle with the app's badge: set one on the intent with
  `setImage(_:forParameterNamed: "speakableGroupName")`. The app gives the session's saved picture, else its icon or its
  initials (the first letters of its first two words) on a colour its name keeps, drawn with Skia.

Traps on the way:

- **"Provisioning profile doesn't match the entitlements file's value for the application-groups entitlement".**
  `xcodebuild -allowProvisioningUpdates` turns on the App Groups capability for the app's ID and the extension's, but
  doesn't create the group or put it on either ID. Register the group once (Certificates, Identifiers & Profiles,
  Identifiers, App Groups) and tick it under App Groups, Configure, on both IDs; the next build makes profiles that
  match. App Group IDs are unique across every team, so a build under another team needs its own (`APP_GROUP`).
- **A bundle ID given on the command line goes to every target.** `PRODUCT_BUNDLE_IDENTIFIER=…` makes the extension's
  ID the app's, which fails. The project takes `APP_ID` and gives the extension `$(APP_ID).share`.
- **The extension needs the shared Kotlin's resources in its own bundle** (the icons' font): it runs the same Gradle
  build phase as the app, which copies them; the app's run finds the framework already built.
- **Compose stops the extension at once without `CADisableMinimumFrameDurationOnPhone`.** Its start-up check of the
  Info.plist throws when the key is missing (`PlistSanityCheck` in the crash log), and the share sheet's pane opens and
  vanishes. The extension's Info.plist needs the key as the app's does.
- **xcodegen writes `CFBundleShortVersionString` 1.0 into a generated Info.plist.** Set it and `CFBundleVersion` to
  `$(MARKETING_VERSION)` and `$(CURRENT_PROJECT_VERSION)` in both targets' `info:`, or the App Store refuses an
  extension whose version isn't the app's.

On Android it's simpler: the share activity is the app's own process, so it reads the app's files, token store and
messages key directly, and shares the app's list of machines sealed to. Opened sessions become long-lived sharing shortcuts in the category a `<share-target>` in
`res/xml/shortcuts.xml` names (with `android.app.shortcuts` meta-data on the launcher activity); the share sheet
starts the activity with `Intent.EXTRA_SHORTCUT_ID`, which picks the session. Give the share activity
`taskAffinity=""` and `excludeFromRecents`, or sharing brings the app's own task forward and replaces what it showed.
Code: `androidApp/.../ShareActivity.kt`, `ShareSuggestions.android.kt`.

A message that doesn't go never leaves the person stuck. A long first line a busy Claude Code shows as a pasted block
is held in the session's input box: the sheet says Held and offers Send Anyway, which enters what the box holds under
the message's ID. Send again after no answer goes under the same ID, so the control plane never types it twice. A try
with no answer after eight seconds can be left to the app (Done), which sends it under that ID. What couldn't be sent
is left in the App Group as the session's draft, which the app puts after anything already typed there.

The screen is shared Compose (`ShareInScreen`), hosted by `apps/mobile/iosApp/iosShare/ShareViewController.swift`,
which loads the pictures (a screenshot from the markup screen comes as an image, not a file) and the files. Code:
`apps/mobile/shared/.../app/ShareIn.kt`, `Keychain.ios.kt` (`KeychainTokens`), `ShareSuggestions.ios.kt`.

**Each share starts in a fresh process** (sc-12559). iOS keeps a share extension's process once it has answered its
request, and suspends it at once. It then reuses that process for the next share, with the last sheet's screen,
drawing surfaces and Kotlin heap still in it. That reused process went over the extension's 120 MB as it opened, and iOS
killed it, so every second share closed by itself. Now the extension answers, asks iOS for half a second with
`ProcessInfo.performExpiringActivity`, and exits. A timer alone never fires there, because the process is suspended
first. Each sheet has a number, so an exit meant for one sheet never ends the next. The extension also runs Kotlin's
garbage collector on iOS's memory warnings (`ShareMemory`), which Kotlin doesn't hear by itself.

**The iPhone draws the share sheet in SwiftUI** (sc-12579). A Compose Multiplatform screen with one screenshot took the
extension from 6 MB to about 76 MB, and to 116 MB at its peaks, of its 120 MB. Skia's caches weren't the cost: Compose,
Metal and their drawing surfaces were. So the extension draws its screen natively (`ShareSheetView.swift`), and
everything it says and does comes from shared Kotlin (`ShareInPage`: the bar's title and buttons, the notice, the
length line, the list and each tap), which Android's Compose screen draws too. `ShareSheet.kt` hands SwiftUI one plain
snapshot of the screen each time it changes. With no Compose screen running, nothing sends Compose's snapshot
notifications, so the bridge sends them itself (`Snapshot.registerGlobalWriteObserver`). The pictures show the two side
by side: `-demoPage sharein` opens the made-up share sheet in the app, in SwiftUI on the iPhone and Compose on Android.

Files of any kind take three things the pictures didn't:

- **Know a file's size before reading it.** A share extension gets little memory (around 120 MB), and the person may
  share a film. iOS: `loadFileRepresentation` hands over a URL that's only there inside its callback, so read
  `fileSizeKey` there and copy the bytes only when they're within the limit. The app's own picker maps the file
  (`NSDataReadingMappedIfSafe`) to look at its size and first bytes. Android: ask the provider for `OpenableColumns.SIZE`,
  then read at most one byte past the limit, off the main thread (a document can come from a cloud drive). A file too
  big still comes through with its name and size, so the person is told which one, before anything is sent.
- **Android's `*/*` filter matches text too.** With the share activity open to any type, a link or a paragraph shared
  from a browser arrives with `EXTRA_TEXT` and no stream: put it in the message box rather than showing an empty share.
  The `<share-target>` in `shortcuts.xml` needs the same type, or the session shortcuts stop showing for files.
- **iOS offers the extension only for the kinds its rule names** (sc-12757). A rule with just images and files left
  Fleetlayer out of the share sheet for a link (Safari's, a chat app's "Share conversation") and for text. The rule
  also names `WebURL`, `WebPage`, `Text`, `Movie` and `Attachments`. In the extension, a provider with `public.url` but
  not `public.file-url` is a link, and `public.plain-text` with no file name is words. Both go in the message box, a
  link under the page's title when the sharing app gives one (`attributedContentText`). Everything else that's data is
  a file. Plain text conforms to `public.data`, so it has to be picked out first, or it goes as a nameless file.
  Android's share target puts `EXTRA_SUBJECT` above a link the same way (Chrome sends the page's title there), and keeps
  `EXTRA_TEXT` when files come with it.
- **Show the screen before the items are read.** A photo can come from iCloud, so reading it can take seconds; the
  extension shows its screen at once and the items arrive in it (`SharedItems` holds snapshot state), Send waiting for
  them.
- **A long message wants iOS's own text view.** Compose's text field on iOS slows with every character of a long
  message. The share sheet's box is SwiftUI's vertical `TextField` (a `UITextView` underneath), fixed under the bar
  rather than inside the scrolling list.
- **Swift 6 and Kotlin objects.** A Kotlin class isn't `Sendable`, so the extension loads tuples of `String`, `Data`
  and `Int64` off the main actor and builds `SharedItems` (the Kotlin side's collector) on it.

## Reading your own summaries: the key goes to the sign-in service, signed by the device

A phone opens sealed summaries with its own sealing key (`SealingKey`: kept on the phone, never synced). An admin's
phone binds it to the fleet key (Settings, Recovery kit, **Read sealed summaries here**). A person's own phone records it at the fleet's sign-in
service instead ([summaries](../plugins/summaries.md#sealed-summaries)), and her machines learn of it from there,
never from the control plane (sc-10382):

- **When:** right after her approver key comes to count on this phone (Settings, Approve from this phone), the app
  offers it by itself, once. The same page keeps a row for it (**Read sealed sessions here**) until the sign-in service
  has taken it. The screens never say "sealing key".
- **What's signed:** a `SealKeyAdd` (`fleetlayer_protocol::seal_key`): the issuer exactly as the sign-in service's
  discovery names it, the tenant and person from its record of the phone's approver key, that key's ID, the phone's
  `age1pq1…` recipient, its name (cut to 64 characters, control and invisible characters dropped) and the time. The
  approver key that approves signs it behind Face ID or a fingerprint, under its own domain
  (`fleetlayer-seal-key/device/1`), so the signature can't stand for an approval or a secret.
- **Where:** the app opens `/account/devices/add` with the body and signature (base64url, no padding) in the system's
  sign-in sheet, where her passkey confirms it within ten minutes. The page shows the phone's name and a fingerprint,
  the first 8 bytes of SHA-256 of the recipient in groups of 4; the app shows the same under the row. A link someone
  else made can't add their key to her account: it's signed by an approver key the sign-in service pinned to someone.
- **Back:** the page sends her to `ai.fleetlayer.mobile://seal-key?status=added` (or `cancelled`); the callback scheme
  comes from the sign-in service's own list (`workload.device_callbacks`). The phone keeps which approver key and
  recipient were added, so a new approver key offers it again. A removal at the sign-in service's devices page
  (`/account/devices`) isn't seen by the phone.

`core/SealKeyAdd.kt`, `app/SummaryReading.kt`, `ui/ApprovalsScreen.kt`.

## A message held in a session's input box

A message of the person's that a session's input box holds unsent is listed in the session's `leftSays`
([protocol](../protocol.md)). One the phone's outbox still has shows in the chat as stopped, with Send anyway. One it
doesn't (Claude Code put it back after the phone counted it as sent, or another device sent it) shows as a bar above
the message box with Send anyway (`POST /v1/sessions/send-anyway` with its ID) and Clear (sc-10460); later messages
wait behind it (`earlier_left`) until one is done. `Chats.heldElsewhere`, `Chats.sendHeld`.

## A message that hasn't gone yet

Each message waiting in the phone's outbox says why, in one of four ways (sc-10512):
- **Its machine is offline:** said with how long (the node's `lastSeenAt` in the fleet), and that it goes once the
  machine is back. Offline means away a while (`Node.awayAt`, sc-10532): a deploy of the control plane unlinks every
  node for a few seconds, which reads as reconnecting until 30 seconds after its link ended (`lastSeenAt`, written when
  a link ends), and at least 10 seconds after the phone first saw it unlinked. The outbox keeps trying under the same ID while the app is open.
- **Not delivered yet:** the fleet gave a reason (the session is waiting on a prompt, someone is typing in it), shown
  after the few seconds a message normally takes. A try still out after that says it's waiting for the machine to
  answer.
- **Checking whether it went** (sc-10645): the node took the message and didn't answer in time, or its link dropped
  mid-say. The control plane records that outcome as unknown and answers it as a 400 carrying the node's error
  (`link/… didn't answer within 35s`): the app reads any node error that isn't a refusal which typed nothing
  (`sends::nothing_typed`) as unknown, never as refused. It then tries the same ID again, with its words fixed, and
  the control plane asks the node how the first try ended (`link/say_outcome`, [the protocol](../protocol.md)): typed
  is answered as sent, never arrived is typed now, once. While the node is offline or still typing it (409
  `outcome_unknown` with `askAgain: true`), the phone keeps asking on its usual waits, and says so, with how long the
  machine has been offline; the messages after it wait, so they stay in order.
- **It may or may not have been sent:** the node can't tell (it was cut off mid-typing, or runs an older Fleetlayer:
  409 `outcome_unknown` with `askAgain: false`). The ID is never typed again: the app offers Send again (a new ID) and
  Delete. The share sheet does the same, handing a message it can still check to the app's outbox.

A stopped message (refused, or its outcome unknown for good) no longer holds back the ones after it: they go, and it stays for
the person. Only a message held in the session's input box keeps the rest waiting, since the node takes nothing past
it, and the node never types a message beside text already in the box. `core/Outbox.kt` (`next`, `SendOutcome.from`),
`ui/ChatList.kt` (`onItsWay`).

## A long message: the 10,000-character limit

A message holds up to 10,000 characters (code points, as the control plane counts them) in up to 400 lines, the same
as the pages chat (sc-10555, sc-10554). The control plane takes 12,000: the rest is room for what a page's chat puts in
front. Nothing is ever cut short:
- From 9,000 characters the count shows above the message box ("9,412 / 10,000 characters").
- Past the limit it says so in red, Send is off, and where the session takes files, Send as a file moves the whole
  message into `message-YYYYMMDD-HHMMSS.txt` (local time) and empties the box.
- A paste of 20 characters or more that would take the message past the limit isn't put in the box: it's attached as
  `pasted-text-YYYYMMDD-HHMMSS.txt`, and the box says so until the next edit. A shorter paste, an autocorrection or a
  character typed past the limit stays in the box. Where the session takes no more files, the paste goes into the box
  after all, past the limit.

The share sheet's "Add a message" box follows the same limit (sc-10565): the count from 9,000, the red line and Send
off past it, and Send as a file where the chosen session takes files (or the fleet hasn't said yet), which moves the
words into `message-YYYYMMDD-HHMMSS.txt` beside what was shared. A paste there isn't moved into a file by itself.

`Sayable.spill` decides; on iOS the text view's `shouldChangeTextInRange` asks it first, so a long paste never lands in
the box (`MessageField`'s `diverts`). XCUITest's `typeText` doesn't reach a box holding thousands of characters: a UI test
taps the keys, or pastes.

## Restarting a node's sessions

With sessions grouped by node, a long press on a linked node's heading offers "Restart all N sessions" and, when some
say they need a restart, "Restart the N that need it". After a confirmation it asks the control plane's `POST
/v1/nodes/restart`, which restarts them one at a time as the person; the heading says how far it has got from the
node's `restarting` in the fleet (`NodeRestart`, the same words on both phones). While it runs, the person who started
it (`restarting.yours`) gets "Stop restarting" on the same long press instead, which sends `DELETE
/v1/nodes/restart?node=<node>`: the session under way finishes, no other starts, and the heading then reads "Stopped
after 2 of 5".

## Sealed conversations: every read carries a nonce

A machine with `transcripts: {sealed: true}` seals each page of a conversation, each subagent list, record and piece
of an image, and each search hit to the person's own devices, for that one request
([envelopes](../envelopes.md#sealed-transcripts), sc-10392). Once the phone is a reader (above), every read it makes
carries a fresh nonce, and a sealed answer is opened and turned into the answer the route would have given in the
clear, so the screens don't know the difference:

- **The sender's key comes from the sign-in service**, never the control plane: `workload/node_keys/<tenant>/<node>`, signed
  by the key it names, for the tenant the service pins this phone's approver key to (`IssuerSenderKeys`).
- **The range is rebuilt as the control plane builds it** from the app's own query (`SealedReads`: the timeline's default
  2 MiB tail and its 16 MiB limit included), and the page must answer exactly that, for a name the session goes by.
- **A clear page from a machine that sealed one before is refused** (`sealed-transcripts-seen` in the fleet's store),
  so the control plane can't answer for it in its own words. A hit that doesn't open is left out of a search.
- **The speaker** of a person's message in a sealed timeline comes from the session's own machine, inside the seal
  (from this release on; an older machine's sealed timeline names nobody).

`core/SealedTranscripts.kt`, `core/SealedReads.kt`, `app/SealedSenders.kt`.

## Sealed session names

A machine that seals names ([envelopes](../envelopes.md#sealed-session-names)) sends each session's tab, title and
folder only in a sealed directory entry (`directory` on the session, kind `session.directory`, subject `<node>
<session id>`), which the control plane passes on only for the sealing key a fleet read names: once the phone is a reader it
asks `GET /v1/fleet?reader=<its sealing key ID>`. `core/SealedDirectory.kt` opens it with the node's checks (sealed_directory.rs), the sender's key from
the sign-in service as for conversations above. A key not had yet is fetched in the background and the fleet opened
again once it's in (asked again after a minute when the service had none). Once a machine has sent an entry, none of
its sessions shows a name in the clear for the app's run; one whose entry doesn't open is named by the start of its
ID. A tab that reads as a person, team, role or plugin (`person:…`) isn't shown as one.

## Joining your device chain with a code

A phone joins your [device chain](../device-chains.md) as the new device in typed-code enrolment, the same protocol
and the same relay as `fleetlayer plane chain join` (`core/Enrol.kt`, `core/EnrolRelay.kt`, `core/EnrolJoin.kt`).
"Join with a code" on the first screen and "Add this phone with a code" in Settings both run `app/ChainJoin.kt`.

- **The fleet key comes from the fleet's address, so it starts unconfirmed.** The command line asks you for `--root`. The
  phone instead reads the fleet key the fleet serves, checks it from version 1 (and against any pin it already has), and
  keeps nothing. The device that's already yours names its own root in the link it signs. The phone joins only if that
  root is the one it read, and only then pins it (`PlaneRoots.served`, `pinJoined`). Before that, the only token is
  the relay's, which is good for this enrolment alone. The person's name the fleet gives on the "Add this phone to …'s devices?" step
  is labelled as the fleet's word.
- **Two keys, made fresh for each try** (`app/ChainKeys.kt`). The chain key asks for Face ID or the fingerprint every
  time, and signs the proof and approval decisions. The login key never asks, and only signs in for a device token
  (`POST /v1/chains/verify`). A join that fails for any reason deletes both, including one whose link was proved but
  whose chain couldn't be read: if your other device lists the phone, remove it there. A phone that's already on a chain
  at that control plane, through a fleet it keeps, refuses to join again before touching its keys: sign out of that
  fleet first.
- **The phone keeps its place per fleet** (`app/Chains.kt`): control plane, fleet key, chain, its key's ID and its device. Approvals
  are signed from that, never from what the control plane says, with the chain key and `fleetlayer-chain-key` and
  `fleetlayer-chain-signature` (`core/Approvals.kt`, `ChainDecision`; `app/ChainApprover.kt`). Signing out forgets
  the place, and removes the keys when no other fleet on the phone uses that control plane.

## Approving with Touch ID or Face ID: what's read is what's signed

A prompt that shows text handed to it by whoever launched it can be made to show one thing and approve another. So
the app gets only a request's ID. It fetches the request, draws the screen from that value, and signs bytes built
from the same value. Each field goes in with its length in bytes, so a line break inside one field can't pass for
another field. Each device has two Secure Enclave keys: one behind the fingerprint or face, for approvals, and one
with no prompt, for reads and refusals. The bytes also name the fleet the key was enrolled in, taken from the
device's own saved copy, so a key enrolled in two fleets can't have a signature from one count in the other.

Footguns:

- **A Secure Enclave key on a Mac needs the data-protection keychain.** That means the `keychain-access-groups`
  entitlement, which needs a provisioning profile inside the bundle, even for a Developer ID app. Automatic development
  signing makes one.
- **Looking a biometric key up must not prompt** (`interactionNotAllowed` on the lookup's context); only signing does.
- **macOS writes "<App> is trying to" before the reason,** so the reason starts with a verb.
- **A button that then opens the system's Touch ID sheet is one click too many.** `LAAuthenticationView`
  (LocalAuthenticationEmbeddedUI) puts the sensor's mark in the app's own window, live as soon as the request is
  drawn, and the context it answered signs with the Secure Enclave key without asking again. The prompt is tied to
  the request on screen: if what's fetched changes, it's withdrawn and started again.
- **Default actor isolation set in build settings compiles differently on an older Xcode,** so the code marks its
  main-actor classes itself.
- **Enrolling a key through a node, or a command, lets any program running as the person enrol a key of its own.**
  Each device enrols itself with its own device token (the Mac app signs in as the phone does). The key counts only
  after the person's passkey on the sign-in page that shows the fingerprints the device shows ("They match: confirm
  with passkey").
- **Keep the Mac app's token and addresses in one keychain item in its own access group, not a file.** Another program
  could rewrite a file to send the token to a server of its own.
- **SwiftUI's `webAuthenticationSession` has no window to present from in an app that builds its window with AppKit**
  ("Cannot start ASWebAuthenticationSession without providing presentation context"). Use
  `ASWebAuthenticationSession` with a presentation context provider.
- **An app with no Dock icon has no Edit menu,** so a text field takes no paste until the app sets a main menu.
- **Compute the hash of the request's detail where the bytes are built,** from the fetched value, so no caller can
  sign a hash of something else.

`apps/approve` (its `README.md` covers building and trying it) and
`apps/mobile/core/Sources/FleetlayerCore/Approvals.swift`. How approvals work for a person is in
[Approvals](../approvals.md). Not tested by automation: the Refuse button (there's no UI scripting for an app with no
Dock icon), and the Mac's sign-in window returning to the app.

## Publishing from the command line

Everything up to App Review works from a terminal: `xcodebuild archive`, then `xcodebuild -exportArchive` with an
export options file whose `destination` is `upload`. `apps/mobile/iosApp/scripts/publish <build number>` does both for
the shared Kotlin app, the App Store's from 0.2.0, with `DEVELOPMENT_TEAM` set to the publishing team; it builds under
the App Store's identity (`ai.fleetlayer.app`, named Fleetlayer) in place of the project's side-by-side one.
`apps/mobile/ios/scripts/publish` did the same for the SwiftUI app.

**Signing without Xcode's sign-in.** The script signs with the team's own Apple Distribution certificate and an App
Store profile for each target (the app, its share extension and its notification service), and uploads with an App
Store Connect API key. It reads all of them from 1Password for the run (`FLEETLAYER_IOS_DISTRIBUTION`,
`FLEETLAYER_ASC_KEY`), puts the certificate in a keychain of its own and deletes both afterwards. Xcode's signed-in
account lapses every few days and then fails an unattended upload with "Failed to Use Accounts"; an API key doesn't
lapse. The key can have the Developer role, since it only uploads: Apple lets a Developer key neither create
certificates or profiles nor use Apple's cloud signing ("Cloud signing permission error"). So the certificate and the
profiles are made once a year by a person on developer.apple.com, from a signing request whose private key never leaves
the machine that made it, and go into 1Password. `scripts/publish --xcode-account <build>` signs and uploads as
Xcode's account instead, with Apple's cloud signing, for anyone without the certificate.

The shared app's project carries what App Review
looks for: a privacy manifest (`PrivacyInfo.xcprivacy`, crash data and the reasons for reading file times and
`UserDefaults`), `ITSAppUsesNonExemptEncryption` set to NO, and iPhone only, since a build that runs on iPad needs
iPad screenshots in the listing.

**Crash reports** go to Sentry ([sentry-cocoa](https://github.com/getsentry/sentry-cocoa), through Sentry's Kotlin
Multiplatform SDK: `CrashReports.kt`) only from a build given a DSN: `SENTRY_DSN=… scripts/publish`. The repository
holds none, so nobody else's build reports to the publisher's Sentry, and the demo fleet never reports. With
`SENTRY_AUTH_TOKEN`, `SENTRY_ORG` and `SENTRY_PROJECT` set too, every build of the app sends its debug symbols to Sentry
as its last step, so a report names functions and lines: an archive for the App Store, a build put on a phone with
`devicectl` or one from Xcode. Keep the token for the builds that reach phones; a crash from a build whose symbols never
went up can only be read by rebuilding the same commit. An uncaught Kotlin exception arrives as that exception, with
its type and the stack it was thrown from. Sentry's C++ exception monitor is off for that: left on, it reports every
Kotlin exception that escapes Compose as a bare "C++ Exception" that stops where Compose rethrew it. Reports carry only the
crash: no breadcrumbs, screenshots, view trees, network capture, hang or performance tracking, user, Objective-C
exception reasons (they can quote a string's text), or the per-install hash and folder paths Sentry adds. Sentry also
works out the sender's town from the connection's IP address on its side, whatever the app sends: turn on the
project's "Prevent Storing of IP Addresses" (Security & Privacy). A debug build launched with `-crashReportTest`
crashes once on purpose, so you can read in Sentry exactly what a report carries. Settings has "Send crash reports" to turn them off. When a build starts sending them, App Store
Connect's App Privacy answers must say "Crash Data, not linked to you" before it's submitted, and the privacy manifest
declares the same. **Notifications** add one more: once they're on, the push relay keeps the
phone's push token (Apple's or Google's) to wake it, so App Privacy also says "Device ID, not linked to you, App
Functionality", and the manifest declares that too. What's in a notification never reaches the relay readable: it's
sealed to the phone's own key.

What stops the first upload:

- **Choose the publishing team before the first build.** A bundle ID first built with a free personal team stays
  registered there and "cannot be registered to your development team" anywhere else, and the paid team can't release
  it. Pick the team first, or take a new bundle ID.
- **Register the explicit App ID first.** Automatic signing archives with the team's wildcard profile, so the explicit
  App ID may not exist yet, and App Store Connect's New App form lists only explicit IDs.
- **"Copy failed" from `-exportArchive`** means a newer rsync (Homebrew's) comes first on `PATH`. Run it with
  `PATH=/usr/bin:/bin:/usr/sbin:/sbin`.
- **A privacy manifest** (`PrivacyInfo.xcprivacy`) must name each "required reason" API the app touches (UserDefaults,
  file timestamps). Set `ITSAppUsesNonExemptEncryption` in the Info.plist, or every build waits on an
  export-compliance question.
- **The upload uses Xcode's signed-in account, and that sign-in can lapse.** "Failed to Use Accounts … App Store
  Connect access for "<team>" is required", with "missing Xcode-Token" in the log, means the account's token is gone
  from the keychain: sign in again under Xcode's Settings > Accounts. An App Store Connect API key doesn't stand in
  unless its role may use the team's cloud-managed distribution certificate: a key with the Developer role is refused
  ("You haven't been given access to cloud-managed distribution certificates").
- **A reviewer can't sign in to a self-hosted fleet.** The sign-in screen offers the demo fleet, served inside the
  app at an address that can't exist on a network. It's also how someone without a fleet looks around.

App Store Connect asks for iPhone screenshots at 1206 × 2622 (6.3"), not the 6.9" size; take them on that simulator.

### Store listings

The listings' pictures are posters made from the app's approved screens. `scripts/screenshots/store-posters.mjs` puts
each light screen from VisualCI's gallery in the site's phone frame, under the headline and line the screenshots page
gives it (visualci.yml's gallery entries). So the listing, fleetlayer.ai and the screenshots page use the same words.
It makes iPhone posters at 1206 × 2622, Android posters at 1080 × 1920 and Google Play's 1024 × 500 feature graphic.
Android's screenshots have no status bar, so the poster draws one. An approval poster shows the whole phone, so its
Deny and Approve buttons show too.

The Store posters workflow (`.github/workflows/store-posters.yml`) draws them on main every day, and when the script or
the gallery's words change. It sends them to VisualCI as the `store` suite. Upload the approved ones with each listing
change. To change a headline, change the gallery entry: the screenshots page and the posters follow it.

Each new version's Version Release is set to "Automatically release this version", so it reaches the App Store as soon
as Apple approves it, as Google Play does with managed publishing off. Releasing a version held for a manual release
needs the Admin or App Manager role: an API key with the Developer role can't.

### The first review asks for information

A new app's first App Store review came back "Information Needed" (Guideline 2.1) two hours after submitting, demo
mode or not. Apple wanted six things in the review notes:
1. a screen recording made on a real iPhone, from launch through the usual flow, sign-in included;
2. the app's purpose and audience;
3. how to get in;
4. the outside services it uses;
5. regional differences;
6. anything regulated.

Put all six in the notes before the first submission, numbered as Apple numbers them, and attach the recording under
App Review Information. For a client of a server people run themselves, say plainly that there's no account with the
publisher (so no demo login and no account deletion), and that the software is open for anyone to install (Guideline
3.2).

The project's settings live in `apps/mobile/ios/project.yml` (XcodeGen; the `.xcodeproj` isn't kept in git), with
`Fleetlayer/Demo.swift` and `Fleetlayer/PrivacyInfo.xcprivacy` beside it.

### Google Play

The Android app (`ai.fleetlayer.app`, the iPhone app's ID) builds on the build server and is signed on the Mac, so no
signing key reaches the build server:

```sh
SENTRY_DSN=… scripts/on-dev kmp release   # apps/mobile/out/fleetlayer-release-unsigned.{aab,apk}
scripts/android-release                   # signs them: fleetlayer-release.aab (upload it) and .apk (try it)
```

`android-release` reads the upload key and its password from 1Password (`$FLEETLAYER_UPLOAD_KEYSTORE` and
`$FLEETLAYER_UPLOAD_KEY_PASSWORD` name someone else's items). It's only an upload key: with Play App Signing, Google
holds the key that signs what people install, and Play can replace a lost upload key. The first bundle uploaded sets
it. Release builds send crash reports as `production`, or as `emulator` from an emulator, so trying the signed APK
there doesn't look like a real user's crash; `adb shell am crash ai.fleetlayer.app` tests the handler.

What the Play Console asks, and where it trips you:

- **App access:** the demo fleet is the reviewer's way in. Give it as sign-in details with no account ("tap Look around
  a demo fleet"). The instructions field takes 500 characters at most.
- **Data safety:** crash logs and diagnostics, collected, not shared, optional (Settings turns them off), encrypted in
  transit, for analytics, deleted within 90 days. No account is created; the sign-in is to the person's own server
  ("other"). Once the Android app turns notifications on (it sends its push token to the push relay), add "Device or
  other IDs: collected, not shared, optional, for app functionality" in the same release.
- **Content rating:** the questionnaire's "online content" question is about content made by users or AI; an app that
  shows what AI agents write answers yes. Press Save before Next, or Next stays greyed out.
- **Financial features:** a separate declaration that's easy to miss ("My app doesn't provide any financial features").
- **Screenshots** must be exactly 9:16 (or 16:9), each side 320–3,840 px: pad a phone's taller screenshot rather than
  crop the content. Upload them one at a time and wait for each: several sent at once can leave some unattached.
- **AI asset declaration** on the listing: screenshots of the app and a drawn icon aren't AI-generated.
