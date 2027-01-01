package ai.fleetlayer.mobile.android

import ai.fleetlayer.mobile.App
import androidx.compose.ui.test.hasScrollAction
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.test.swipe
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.hasAnyDescendant
import androidx.compose.ui.test.isFocused
import androidx.compose.ui.test.junit4.ComposeContentTestRule
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithContentDescription
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onFirst
import androidx.compose.ui.test.onLast
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTextInput
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.swipeDown
import androidx.compose.ui.test.swipeUp
import androidx.compose.ui.test.onRoot
import com.github.takahirom.roborazzi.ExperimentalRoborazziApi
import com.github.takahirom.roborazzi.captureScreenRoboImage
import java.io.File
import java.util.Locale
import java.util.TimeZone
import org.junit.Assume.assumeTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.ParameterizedRobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/**
 * The Android tab of fleetlayer.ai/screenshots: the app's screens from its made-up fleet at a fixed moment (`-demo
 * -frozen`), light and dark, the same screens as the iPhone app's pictures (ios/UITests/ChatTests.swift). Drawn on the
 * JVM by Robolectric with Android's own graphics code, on a phone-sized screen (411 × 914 dp at 420 dpi, a Pixel's),
 * with no emulator. Each screen is opened by the launch arguments the iPhone app's pictures use, since nobody taps.
 *
 * Runs only when `SHOTS` names a folder (CI's Android screenshots job); writes `<screen>-<light|dark>.png` there.
 */
@RunWith(ParameterizedRobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [34], qualifiers = "w411dp-h914dp-420dpi")
class ScreenshotsTest(private val screen: String, private val theme: String) {
    @get:Rule
    val compose = createComposeRule()

    /** Each screen's launch arguments, and words on it that say it has loaded. */
    /** `picture`: the caption of a picture on the screen, waited for until it's drawn (not its loading spinner). */
    /** `then`: what's done on the screen before its picture, for a state no launch opens in. */
    private class Screen(
        val arguments: List<String>,
        val shows: String,
        val picture: String? = null,
        val fontScale: Float = 1f,
        val then: (ComposeContentTestRule.() -> Unit)? = null,
    )

    companion object {
        /**
         * The screen's list moved up by a swipe across the middle of the screen: whatever list shows there takes it (the
         * first scrollable node can be another tab's, kept composed).
         */
        private val scrolledUp: ComposeContentTestRule.() -> Unit = {
            onRoot().performTouchInput { swipeUp(startY = height * 0.7f, endY = height * 0.3f) }
            waitForIdle()
        }

        /**
         * A conversation's older messages pulled down under its bar. The swipe goes to the conversation's own list, found
         * by one of its messages: the tab's list behind it stays composed and scrolls too. It starts below the bar, since
         * the list runs under the bar and a touch on the bar scrolls nothing.
         */
        private val olderUnderBar: ComposeContentTestRule.() -> Unit = {
            onAllNodes(hasScrollAction() and hasAnyDescendant(hasText("Try again with the cache off"))).onLast()
                .performTouchInput { swipeDown(startY = height * 0.15f, endY = height * 0.95f) }
            waitForIdle()
        }

        /** Machines' list, short enough to fit, moved up through its own node: a swipe beside its rows reaches nothing. */
        private val listScrolledUp: ComposeContentTestRule.() -> Unit = {
            onAllNodes(hasScrollAction()).onFirst().performTouchInput { swipeUp() }
            waitForIdle()
        }

        private val SCREENS = linkedMapOf(
            // The first run (sc-11014): the sign-in screen as just installed, then one computer and no sessions.
            "signin" to Screen(listOf("-fresh"), "Use a device token"),
            "signin-large" to Screen(listOf("-fresh"), "Use a device token", fontScale = 1.3f),
            "first-sessions" to Screen(listOf("-demoFleet", "one"), "Your sessions show up here"),
            "first-machines" to Screen(listOf("-demoFleet", "one", "-place.tab", "2"), "laptop"),
            "sessions" to Screen(listOf(), "Saving usage until"),
            // The large title takes more room at the top: the first row is what shows the list has loaded.
            "sessions-large" to Screen(listOf(), "Deploying the site", fontScale = 1.3f),
            // Server's rows with icons: the mark and icon centred on the name and line (sc-12468).
            "sessions-icons" to Screen(listOf("-demoIcons"), "Writing the invoice export"),
            "conversation" to Screen(listOf("-place.sessions", "planning-1@server"), "Why do some rows show twice?"),
            // Older messages under the bar: Android's takes its tint.
            "conversation-scrolled" to Screen(listOf("-place.sessions", "planning-1@server"), "Why do some rows show twice?") {
                olderUnderBar()
            },
            // At work: the last run of tool steps opened into its panel, and the working line with its clock.
            "conversation-working" to Screen(listOf("-demoWorking", "-place.sessions", "planning-1@server"), "Why do some rows show twice?") {
                onAllNodesWithText("Ran 1 shell command").onLast().performClick()
                waitForIdle()
            },
            // A long draft (sc-12056): the words take the box's width, the buttons a row under them, and the jump to the
            // latest message sits above the box, never over it.
            "composer-long" to Screen(listOf("-demoWorking", "-demoDraft", "long", "-place.sessions", "planning-1@server"), "Why do some rows show twice?") {
                olderUnderBar()
            },
            // A file sent with a message: named under it, never opened.
            "conversation-file" to Screen(listOf("-demoExtras", "-place.sessions", "release-1@studio"), "error-rates.csv", picture = "Build time by step"),
            "search" to Screen(listOf("-demoSearch", "build"), "Not searched"),
            "machines" to Screen(listOf("-place.tab", "2"), "Machines"),
            "usage" to Screen(listOf("-place.tab", "4"), "Usage"),
            "settings" to Screen(listOf("-place.tab", "3"), "Settings"),
            // Each tab's list scrolled up (sc-13385): the large title collapsed into the small bar, tinted, with its
            // hairline.
            "sessions-scrolled" to Screen(listOf(), "Saving usage until", then = scrolledUp),
            "needs-you-scrolled" to Screen(listOf("-demoApprover", "-demoExtras", "-demoPresence", "away", "-place.tab", "5"), "for your desk", then = scrolledUp),
            "machines-scrolled" to Screen(listOf("-place.tab", "2"), "Machines", then = listScrolledUp),
            "usage-scrolled" to Screen(listOf("-place.tab", "4"), "Usage", then = scrolledUp),
            "settings-scrolled" to Screen(listOf("-place.tab", "3"), "Settings", then = scrolledUp),
            // The share sheet (the iPhone draws its own in SwiftUI, sc-12579): a screenshot shared with words typed, then
            // words past the limit, then no fleet signed in. "studio" is a machine under a session, once listed.
            "sharein" to Screen(listOf("-demoPage", "sharein", "-place.sessions", "planning@server", "-demoTyped", "The build fails at the migration step."), "studio", picture = "Picture"),
            "sharein-over" to Screen(listOf("-demoExtras", "-demoPage", "sharein", "-place.sessions", "api@studio", "-demoTyped", "over"), "Send as a file", picture = "Picture"),
            "sharein-file" to Screen(listOf("-demoPage", "sharein", "-place.sessions", "planning@server", "-demoTyped", "file"), "Standup.m4a"),
            "sharein-link" to Screen(listOf("-demoPage", "sharein", "-place.sessions", "planning@server", "-demoTyped", "link"), "docs.example.com/release-checklist"),
            "sharein-signedout" to Screen(listOf("-fresh", "-demoPage", "sharein"), "Sign in to your fleet in Fleetlayer first.", picture = "Picture"),
            // The question before the system's own about notifications (sc-11101).
            // A lone step with words typed in its box, which is always open (Nathan, 9 Dec): Send and Done beside it.
            "step-note" to Screen(listOf("-demoExtras", "-demoForm", "step", "-place.sessions", "docs-1@server"), "Write to the agent") {
                onNodeWithText("Write to the agent").performClick()
                waitForIdle()
                onNode(isFocused()).performTextInput("The hosting console is down for maintenance until noon.")
            },
            "notifications" to Screen(listOf("-demoPage", "notifications"), "Should the release ship as 2.0.0?"),
            "newsession" to Screen(listOf("-demoPage", "new"), "Usage tier"),
            // A fresh computer's first session (sc-12517): nothing to type, the name and folder the computer will make.
            "newsession-first" to Screen(listOf("-demoFleet", "one", "-demoPage", "new"), "New folder: ~/fleetlayer/claude-1"),
            // A start on a computer where Claude Code has never run: its setup sentence as a warning, and Done (sc-12521).
            // Then a start still waiting for its answer: Start's spinner.
            "new-session-setup" to Screen(listOf("-demoPage", "new.setup"), "first-time setup"),
            "new-session-trust" to Screen(listOf("-demoPage", "new.trust"), "whether to trust"),
            "new-session-starting" to Screen(listOf("-demoPage", "new.starting"), "Usage tier", picture = "Starting"),
            "rename" to Screen(listOf("-demoExtras", "-place.sessions", "onboarding-1@server", "-demoPage", "rename"), "On server"),
            "prompt-form" to Screen(listOf("-demoExtras", "-demoPrompt", "form", "-place.sessions", "onboarding-1@server"), "Inline annotations"),
            "prompt-plan" to Screen(listOf("-demoExtras", "-demoPrompt", "plan", "-place.sessions", "onboarding-1@server"), "Tell Claude what to change"),
            "prompt-permission" to Screen(listOf("-demoExtras", "-demoPrompt", "permission", "-place.sessions", "onboarding-1@server"), "No, and tell Claude what to do differently"),
            // Every Claude account spent (sc-12808): one quiet line at the top of Sessions, and the two sessions marked out of usage.
            "sessions-out-of-usage" to Screen(listOf("-demoOutOfUsage"), "sessions are waiting for it"),
            "approval" to Screen(listOf("-demoApprover", "-demoPage", "ap_1"), "For 10 minutes"),
            "proposal" to Screen(listOf("-demoApprover", "-demoPage", "ap_2"), "Three sessions this week wrote dates"),
            // Both again at a large text size: the agent's words beside the orange bar, which alone marks them (sc-11403).
            "approval-large" to Screen(listOf("-demoApprover", "-demoPage", "ap_1"), "For 10 minutes", fontScale = 1.6f),
            "proposal-large" to Screen(listOf("-demoApprover", "-demoPage", "ap_2"), "Three sessions this week wrote dates", fontScale = 1.6f),
            // Needs you (sc-11406): away from the desk, what needs it folded into one row; at the desk, one list; a step and a question opened.
            "needs-you" to Screen(listOf("-demoApprover", "-demoExtras", "-demoPresence", "away", "-place.tab", "5"), "for your desk"),
            "needs-you-desk" to Screen(listOf("-demoApprover", "-demoExtras", "-demoPresence", "desk", "-place.tab", "5"), "Paste the staging token"),
            "needs-you-step" to Screen(listOf("-demoPage", "todo:form:server:deploy-1:t-2"), "Write to the agent"),
            // A step whose session has ended: the line says Done resumes it, and the box has no send of its own.
            "needs-you-ended" to Screen(listOf("-demoPage", "todo:form:server:support-1:t-4"), "answering resumes it"),
            "needs-you-question" to Screen(listOf("-demoExtras", "-demoPage", "todo:form:server:docs-1:f-1"), "Send answer"),
            "needs-you-question-large" to Screen(listOf("-demoExtras", "-demoPage", "todo:form:server:docs-1:f-1"), "Send answer", fontScale = 1.3f) {
                // Scrolled to the end: Snooze and Dismiss clear the floating bar at the larger font too.
                // A finger's swipe, as Material's bar hears it, in the margin beside the cards: one that starts on a field focuses
                // it, and one from the bottom edge starts on the tab bar.
                repeat(4) {
                    onNode(hasScrollAction() and hasAnyDescendant(hasText("Dismiss"))).performTouchInput {
                        swipe(Offset(left + 4f, centerY), Offset(left + 4f, top + 4f))
                    }
                }
                waitForIdle()
            },
            // One pick: its choices are buttons, sent on a tap, and no Send answer until there are words (sc-12398).
            "needs-you-choice" to Screen(listOf("-demoExtras", "-demoForm", "one", "-demoPage", "todo:form:server:docs-1:f-1"), "Wait for the screenshots"),
            "needs-you-yes-no" to Screen(listOf("-demoForm", "yes-no", "-demoPage", "todo:form:server:deploy-1:f-1"), "Run the migration on staging?"),
            // Nothing waiting (sc-12075): the nine squares all green, how many sessions are at work, and what was
            // answered lately; then Done's list, and one answered question opened with its follow-up box.
            "needs-you-caught-up" to Screen(listOf("-demoCaughtUp", "-place.tab", "5"), "Answered lately"),
            "needs-you-done" to Screen(listOf("-demoCaughtUp", "-place.tab", "5"), "Answered lately") {
                onNodeWithText("Done").performClick()
                waitForIdle()
            },
            "needs-you-answered" to Screen(listOf("-demoCaughtUp", "-place.tab", "5"), "Answered lately") {
                onAllNodesWithText("Which setup should the quick start lead with?").onFirst().performClick()
                waitForIdle()
            },
            // A question typed into and withdrawn under the person (sc-12201): it stays with their words.
            "needs-you-withdrawn" to Screen(listOf("-demoWithdrawn", "-demoPage", "todo:form:studio:release-1:f-7"), "withdrew this question"),
            "needs-you-withdrawn-list" to Screen(listOf("-demoWithdrawn", "-place.tab", "5"), "withdrew this question"),
            // Sessions at their usage limit to tick for the overflow account's extra usage (sc-13059): three, one a row;
            // seventeen, a machine a row, and Show all.
            "needs-you-limits" to Screen(listOf("-demoLimits", "3", "-demoPage", "todo:limits:claude"), "monthly limit"),
            "needs-you-limits-many" to Screen(listOf("-demoLimits", "17", "-demoPage", "todo:limits:claude"), "Show all 17"),
            "needs-you-limits-list" to Screen(listOf("-demoLimits", "17", "-place.tab", "5"), "sessions are waiting for it"),
            // The fleet's paired browsers, and pairing one (sc-9994): the code pasted, as a phone with no camera does.
            "browsers" to Screen(listOf("-demoPage", "browsers"), "Chrome on MacBook"),
            "pair" to Screen(listOf("-demoPage", "pair"), "Paste it from Copy code on the dashboard."),
            // Outside agents (sc-12803): an admin's list, none yet, a key just made (shown once), and Kiwi's answers.
            "outside-agents" to Screen(listOf("-demoPage", "outside"), "answers waiting"),
            "outside-agents-empty" to Screen(listOf("-demoPage", "outside.none"), "Agents in other apps show up here"),
            "outside-agents-key" to Screen(listOf("-demoPage", "outside.key"), "Key for fig@muse"),
            "outside-agent-answers" to Screen(listOf("-demoPage", "outside.answers"), "watch strap"),
            // The fleet's recovery kit (sc-11335): before it's made, the kit just made, and the screen once it is.
            "recovery-kit-new" to Screen(listOf("-demoPage", "planeroot.new"), "Make the recovery kit"),
            "recovery-kit-made" to Screen(listOf("-demoPage", "planeroot.kit"), "Save the kit"),
            "recovery-kit" to Screen(listOf("-demoPage", "planeroot"), "Vouch for the key log"),
            // The key log's key vouched for by this admin phone (sc-12411)
            "recovery-kit-vouched" to Screen(listOf("-demoPage", "planeroot.vouched"), "Your machines check signed records against this key."),
            // A QR code from `fleetlayer up` just scanned (sc-11018): the one question before the phone connects.
            "connect" to Screen(listOf("-fresh", "-demoPage", "signin.pair"), "Connect to laptop.\u200Btail1234.\u200Bts.\u200Bnet?"),
            "connect-long" to Screen(listOf("-fresh", "-demoPage", "signin.pair.long"), "Connect to studio-workstation-2.\u200Btailnet-abc123.\u200Bts.\u200Bnet:8443?"),
            "connect-relay" to Screen(listOf("-fresh", "-demoPage", "signin.pair.relay"), "Connect to a computer through Fleetlayer’s relay?"),
            // Joining the person's chain with a code from a device that's already theirs (sc-10755): the code typed,
            // whose chain it is, and the three numbers to type there.
            "join" to Screen(listOf("-fresh", "-demoPage", "signin.join"), "K7QMP-4XR2D"),
            "join-asked" to Screen(listOf("-fresh", "-demoPage", "signin.join.asked"), "dana’s devices?"),
            "join-numbers" to Screen(listOf("-fresh", "-demoPage", "signin.join.numbers"), "Type these on your other device"),
        )

        @JvmStatic
        @ParameterizedRobolectricTestRunner.Parameters(name = "{0}-{1}")
        fun screens(): List<Array<String>> = SCREENS.keys.flatMap { s -> listOf("light", "dark").map { arrayOf(s, it) } }
    }

    @Before
    fun setUp() {
        // One language and time zone, so the times read as the iPhone app's pictures do (9:41 in California).
        Locale.setDefault(Locale.US)
        TimeZone.setDefault(TimeZone.getTimeZone("America/Los_Angeles"))
        // The app keeps its state for the process (App.kt's Started), and Robolectric runs every test in one: each
        // picture starts the app afresh with its own arguments.
        val started = Class.forName("ai.fleetlayer.mobile.Started")
        val instance = started.getDeclaredField("INSTANCE").apply { isAccessible = true }.get(null)
        started.getDeclaredField("started").apply { isAccessible = true }.set(instance, null)
    }

    @OptIn(ExperimentalRoborazziApi::class)
    @Test
    fun takesThePicture() {
        val folder = System.getenv("SHOTS")
        assumeTrue("no folder for pictures (SHOTS)", folder != null)
        val s = SCREENS.getValue(screen)
        val arguments = listOf("-demo", "-plain", "-frozen", "-demoTheme", theme) + s.arguments
        RuntimeEnvironment.setFontScale(s.fontScale)
        compose.setContent { App(arguments, null) }
        compose.waitUntil(timeoutMillis = 20_000) {
            compose.onAllNodesWithText(s.shows, substring = true).fetchSemanticsNodes().isNotEmpty()
        }
        // A picture is decoded off the main thread: only once it's drawn does it carry its caption as a description.
        s.picture?.let { caption ->
            compose.waitUntil(timeoutMillis = 20_000) {
                compose.onAllNodesWithContentDescription(caption).fetchSemanticsNodes().isNotEmpty()
            }
        }
        s.then?.invoke(compose)
        // A beat for scrolling and transitions to settle.
        compose.mainClock.advanceTimeBy(1_500)
        compose.waitForIdle()
        File(folder!!).mkdirs()
        captureScreenRoboImage("$folder/$screen-$theme.png")
        println("android/$screen-$theme")
    }
}
