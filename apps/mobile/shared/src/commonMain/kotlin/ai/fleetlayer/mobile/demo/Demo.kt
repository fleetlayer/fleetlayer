package ai.fleetlayer.mobile.demo

import ai.fleetlayer.mobile.core.AnswerDraft
import ai.fleetlayer.mobile.core.APIRequest
import ai.fleetlayer.mobile.core.DisplayClock
import ai.fleetlayer.mobile.core.HexColour
import ai.fleetlayer.mobile.core.SessionIcon
import ai.fleetlayer.mobile.core.USAGE_LIMIT_PROMPT
import ai.fleetlayer.mobile.core.ShareLevel
import ai.fleetlayer.mobile.core.Theme
import ai.fleetlayer.mobile.core.Transport
import ai.fleetlayer.mobile.core.TransportResponse
import kotlin.io.encoding.Base64
import kotlin.time.Duration.Companion.minutes
import kotlin.time.Clock
import kotlin.time.Duration
import kotlin.time.Duration.Companion.days
import kotlin.time.Duration.Companion.hours
import kotlin.time.Duration.Companion.milliseconds
import kotlin.time.Duration.Companion.seconds
import kotlin.time.Instant
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.awaitCancellation
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.booleanOrNull
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive

/**
 * A made-up fleet served inside the app, for anyone without a fleet of their own yet (the sign-in screen offers it) and
 * for whoever reviews the app. Nothing leaves the phone: its addresses can't exist on any network.
 *
 * A debug build launched with `-demo` (the simulator, the pictures of the app) opens on it with nothing kept on the
 * phone, and takes the rest of these launch arguments; without `-demo` they do nothing but `-place.tab` and
 * `-place.sessions`.
 */
data class DemoOptions(
    /** The made-up fleet's launch (`-demo`): no sign-in, no lock, and nothing read from or written to the phone. */
    val on: Boolean = false,
    /**
     * The pictures of the app (`-frozen`) are taken at one fixed moment, so every run draws the same times and a
     * changed picture means changed code. Otherwise the made-up fleet's times are counted back from its launch.
     */
    val frozen: Boolean = false,
    /**
     * The tests find their place in the long conversation by a number on each message. Someone looking around, and the
     * pictures of the app (`-plain`), get the conversation without them.
     */
    val numbered: Boolean = true,
    /** A second made-up fleet, signed in as well (`-two-fleets`). */
    val two: Boolean = false,
    /** The pictures of the app take each screen light and dark (`-demoTheme dark`). */
    val theme: Theme? = null,
    /** The tab to open on (`-place.tab 2`), by the iPhone app's numbers: 1 Sessions, 2 Machines, 3 Settings, 4 Usage, 5 Needs you. */
    val tab: Int? = null,
    /**
     * Opens on a search of the transcripts for this text (`-demoSearch build`), for the pictures of the search: a
     * picture taken without a person can't type into the box.
     */
    val search: String? = null,
    /** Opens on this session's conversation (`-place.sessions planning-1@server`), as the iPhone app opens on the one left open. */
    val session: String? = null,
    /**
     * More of the kinds of rows a conversation has (`-demoExtras`), for the pictures of the chat: `onboarding` stops to
     * ask a question, and `release` has a finished conversation with an image, a notice and a thought. With it too,
     * `pairing` on Dana's laptop is shared with Sam by `dana`, and with `-demoApprover` a third request (`ap_3`, a
     * sensitive tool's) carries words the agent wrote. Off by default, so the sessions list and Needs you stay
     * the iPhone app's.
     */
    val extras: Boolean = false,
    /**
     * A question the person had typed into, withdrawn under them (`-demoWithdrawn`, sc-12201): its draft kept on the
     * phone, its question gone from the list. Opened as `-demoPage todo:<WITHDRAWN_ID>`.
     */
    val withdrawn: Boolean = false,
    /** Server's sessions have icons (`-demoIcons`), for the picture of rows with icons (sc-12468). */
    val icons: Boolean = false,
    /** As just installed, with no fleet (`-fresh`): the sign-in screen. */
    val fresh: Boolean = false,
    /** The phone's lock over the app (`-demoLocked`), its prompt cancelled: the lock screen's picture. */
    val locked: Boolean = false,
    /** This phone already set up to approve (`-demoApprover`), so approvals are under Needs you from the start. */
    val approver: Boolean = false,
    /** Where the person is for Needs you (`-demoPresence away`): `desk`, `away`, or unknown when not given. */
    val presence: String? = null,
    /**
     * Opens on one of the screens a person reaches by taps (`-demoPage icons`), for the pictures: `marks`,
     * `mark.working`, `icons`, `rule`, `icon` (the planning session's icon), `view`, `view.custom`, `groups`, `new` (New Session), `approver`, `outside` (Settings › Outside agents; `outside.none` with none, `outside.key` with a key just made, `outside.answers` Kiwi's page),
     * `addfleet`, a request by its ID in Needs you (`ap_1`, `ap_2`, and `ap_3` with `-demoExtras`), an item of Needs you as `todo:<id>`, `share` (the
     * Share sheet over the conversation `-place.sessions` opens), and with `-fresh` the sign-in screen's
     * `signin.service`, `signin.token` and `signin.pair` (a QR code from `fleetlayer up` just scanned; `signin.pair.long` with a host that wraps, `signin.pair.relay` through Fleetlayer's relay), and joining a chain with a code:
     * `signin.join` (the address and code typed), `signin.join.asked` (whose chain) and `signin.join.numbers`.
     */
    val page: String? = null,
    /**
     * With `-demoExtras`, what `onboarding` asks (`-demoPrompt form`): `form`, two questions (a multiple choice, and one
     * with a preview on each option and "Type something"); `plan`, a plan to approve; `permission`, a command to allow,
     * with "No, and tell Claude what to do differently". Without it, one question.
     */
    val prompt: String? = null,
    /**
     * With `-demoExtras`, what `docs` asks without stopping (`-demoForm step`): `step`, one step for the person to do
     * (a box to write in, Send and Done); `one`, one question with one pick (its choices sent on a tap); `yes-no`, a
     * yes or no from deploy and nothing else waiting, so answering it leaves the list caught up. Without it, a choice
     * with a recommendation, and words.
     */
    val form: String? = null,
    /**
     * The share sheet sends to the made-up fleet too (`-demoShare`), for the simulator's checks of sharing from other
     * apps: the app leaves the made-up fleet in the share sheet's handoff, which it otherwise never does. Debug builds only,
     * as all of `-demo` is.
     */
    val share: Boolean = false,
    /**
     * The made-up fleet's plane has a root, and this phone is its admin (`-demoRoot`), for the pictures and the simulator's
     * checks of pairing a browser ([DemoPlane]). The `planeroot`, `browsers` and `pair` pages turn it on too;
     * `planeroot.new` shows the plane before its root is made, `planeroot.kit` the kit just made, and
     * `planeroot.vouched` the key log's key vouched for (sc-12411).
     */
    val root: Boolean = false,
    /**
     * Something happens to `onboarding` while its conversation is open (`-demoBlip missing`), for the simulator's checks
     * that a chat never blanks and its draft survives: from [Blip.STARTS] after launch, `missing` leaves it out of the
     * fleet's answers for [Blip.LASTS], `plane` makes the plane unreachable for as long, `ended` stops it, and `moved`
     * puts a new session in its place in its tab.
     */
    val blip: Blip? = null,
    /** A made-up fleet of one computer with no sessions yet (`-demoFleet one`), for the pictures of the first run. */
    val one: Boolean = false,
    /** `planning` is at work from the start (`-demoWorking`), for the conversation's working line. */
    val working: Boolean = false,
    /**
     * Words already in a step's box (`-demoTyped "…"`), which has the caret and no software keyboard, for the pictures:
     * the simulator under test has no hardware keyboard, and the software one would cover half the screen.
     */
    val typed: String? = null,
    /** Nothing waiting in Needs you (`-demoCaughtUp`): its empty screen, with what was answered lately (sc-12075). */
    val caughtUp: Boolean = false,
    /**
     * Words already in the opened conversation's message box, for the composer's pictures: `-demoDraft long`, a draft of
     * two paragraphs. Named, not passed: the iPhone's UI tests lose the launch arguments after one holding a line break.
     */
    val draft: String? = null,
    /**
     * Every Claude account spent (`-demoOutOfUsage`): docs and mobile wait at Claude Code's usage-limit menu, and the
     * trend says usage is back in 9 hours, for the line at the top of Sessions (sc-12808).
     */
    val outOfUsage: Boolean = false,
    /**
     * Sessions at their usage limit to tick for the overflow account's extra usage (`-demoLimits 3` or `17`, sc-13059):
     * a Needs you item listing that many, usage back in 9 hours. 0: none.
     */
    val limits: Int = 0,
) {
    /** Tuesday 1 December 2026, 9:41 in the morning in California. */
    val launched: Instant = if (frozen) Instant.fromEpochSeconds(1_796_146_860) else Clock.System.now()

    companion object {
        const val ADDRESS = "https://demo.invalid"

        /** The Needs you item of the question withdrawn under the person with `-demoWithdrawn`. */
        const val WITHDRAWN_ID = "form:studio:release-1:f-7"

        /** What the person had typed into it before `release` withdrew it. */
        val WITHDRAWN = AnswerDraft(
            id = WITHDRAWN_ID,
            title = "Should the release notes lead with the new Usage screen?",
            asker = "release-1@studio",
            questions = listOf(
                AnswerDraft.Asked(
                    "Should the release notes lead with the new Usage screen?",
                    listOf(AnswerDraft.Asked.Option(0, "Lead with Usage"), AnswerDraft.Asked.Option(1, "Lead with the fixes")),
                    typed = "Lead with Usage, but put the sync fix right under it: three people asked about that bug this week, " +
                        "and they'll look for it first.",
                ),
            ),
        )

        /** `-demoDraft long`: a draft that wraps onto several lines, with a line break in it. */
        const val LONG_DRAFT = "Before you merge, run the EU tests again with the parser fix and check the invoice totals match last month's.\n\nThen tell me which of the three failing cases are flaky and which are real."
        const val SECOND = "https://work.invalid"

        /** Read from the launch arguments the iPhone app's pictures and tests use. */
        fun from(arguments: List<String>): DemoOptions {
            fun after(flag: String): String? = arguments.indexOf(flag).takeIf { it >= 0 }?.let { arguments.getOrNull(it + 1) }
            return DemoOptions(
                on = "-demo" in arguments,
                frozen = "-frozen" in arguments,
                numbered = "-plain" !in arguments,
                two = "-two-fleets" in arguments,
                theme = after("-demoTheme")?.let { raw -> Theme.entries.firstOrNull { it.raw == raw } },
                tab = after("-place.tab")?.toIntOrNull(),
                search = after("-demoSearch"),
                session = after("-place.sessions"),
                extras = "-demoExtras" in arguments,
                withdrawn = "-demoWithdrawn" in arguments,
                icons = "-demoIcons" in arguments,
                fresh = "-fresh" in arguments,
                locked = "-demoLocked" in arguments,
                approver = "-demoApprover" in arguments,
                presence = after("-demoPresence"),
                page = after("-demoPage"),
                prompt = after("-demoPrompt"),
                form = after("-demoForm"),
                share = "-demoShare" in arguments,
                root = "-demoRoot" in arguments || after("-demoPage") in setOf("planeroot", "planeroot.new", "planeroot.kit", "planeroot.vouched", "browsers", "pair"),
                blip = after("-demoBlip")?.let { raw -> Blip.entries.firstOrNull { it.name.lowercase() == raw } },
                one = after("-demoFleet") == "one",
                working = "-demoWorking" in arguments,
                typed = after("-demoTyped"),
                caughtUp = "-demoCaughtUp" in arguments,
                draft = after("-demoDraft")?.let { if (it == "long") LONG_DRAFT else it },
                outOfUsage = "-demoOutOfUsage" in arguments,
                limits = after("-demoLimits")?.toIntOrNull() ?: 0,
            )
        }
    }
}

/** What happens to `onboarding` with `-demoBlip` ([DemoOptions.blip]). */
enum class Blip {
    MISSING,
    PLANE,
    ENDED,
    MOVED,
    ;

    companion object {
        /** Time for a test to open the chat and type a draft first. */
        val STARTS: Duration = 8.seconds

        /** How long `missing` and `plane` last: well inside the wait before a missing session counts as ended. */
        val LASTS: Duration = 8.seconds
    }
}

/** The control plane's answers for one of the made-up fleets, by its address. */
class DemoTransport(private val server: DemoServer, private val address: String) : Transport {
    override suspend fun send(request: APIRequest): TransportResponse {
        val (status, json) = server.answer(address, request)
        return TransportResponse(status, json.toString().encodeToByteArray())
    }
}

/** The made-up fleets' state and answers. Every item of a conversation counts as 1,000 bytes of transcript. */
/** The made-up answered items' IDs, which take a follow-up. */
private val DONE_IDS = listOf("d_quickstart", "d_rotate", "d_notes", "d_empty")

class DemoServer(private val options: DemoOptions, private val scope: CoroutineScope = CoroutineScope(SupervisorJob() + Dispatchers.Default)) {
    private val lock = Mutex()
    private val launched = options.launched
    private var items: MutableList<JsonObject> = history()

    /**
     * The made-up outside agents (sc-12803): Kiwi in Muse, who may message billing and has two answers waiting, and a
     * notes app's helper that no rule names yet. Sam is an admin, so both people's show. `-demoPage outside.none` starts
     * with none.
     */
    private val outsideAgents: MutableList<JsonObject> = if (options.page == "outside.none") mutableListOf() else mutableListOf(
        outsideAgent("kiwi@muse", "Kiwi", "rosa", launched - 6.days, listOf("billing@workers")),
        outsideAgent("helper@notes-app", null, "jun", launched - 40.minutes, emptyList()),
    )
    private val outsideAnswers = mutableMapOf(
        "kiwi@muse" to mutableListOf(
            obj(
                "id" to 1, "from" to "billing@workers", "fromTitle" to "Billing", "at" to (launched - 50.minutes).toEpochMilliseconds(),
                "text" to "The watch strap was NZ\$89 on 2 December, paid with the household card.",
            ),
            obj(
                "id" to 2, "from" to "billing@workers", "fromTitle" to "Billing", "at" to (launched - 12.minutes).toEpochMilliseconds(),
                "text" to "Three subscriptions renew this month: music, cloud storage and the meal kit.",
            ),
        ),
    )
    private var outsideKeys = 0

    private fun outsideAgent(address: String, title: String?, owner: String, made: Instant, to: List<String>): JsonObject = obj(
        "address" to address, "title" to title, "owner" to "person:$owner", "createdAt" to made.toEpochMilliseconds(),
        "mayMessage" to JsonArray(if (to.isEmpty()) emptyList() else listOf(obj("to" to JsonArray(to.map(::JsonPrimitive))))),
    )

    /** `/v1/outside-agents` and its agents' keys and inboxes, as the control plane answers them. */
    private fun outside(method: String, path: String, body: JsonObject): Pair<Int, JsonElement> {
        fun listed(a: JsonObject): JsonObject {
            val address = a.str("address") ?: ""
            return JsonObject(a + ("answers" to JsonPrimitive(outsideAnswers[address]?.size ?: 0)))
        }
        if (path == "/v1/outside-agents") {
            return when (method) {
                "GET" -> 200 to obj("admin" to true, "agents" to JsonArray(outsideAgents.map(::listed)))
                "POST" -> {
                    val address = body.str("address") ?: ""
                    if (!Regex("^[a-z0-9][a-z0-9._-]{0,63}@[a-z0-9][a-z0-9._-]{0,63}$").matches(address)) {
                        return 400 to obj("error" to "bad_request", "message" to "an outside agent's address is <name>@<label>")
                    }
                    if (outsideAgents.any { it.str("address") == address }) {
                        return 400 to obj("error" to "bad_request", "message" to "$address can't be used: choose another name")
                    }
                    val agent = outsideAgent(address, null, "sam", DisplayClock.now, emptyList())
                    outsideAgents += agent
                    outsideKeys += 1
                    200 to obj("agent" to listed(agent), "key" to "flk_out_demo${outsideKeys}x7Hq2mVb9KcR4tWzLp8Ns3Yd")
                }
                else -> 405 to obj("error" to "method")
            }
        }
        val m = Regex("^/v1/outside-agents/([^/]+)(/key|/inbox)?$").find(path) ?: return 404 to obj("error" to "not_found")
        val address = m.groupValues[1]
        val at = outsideAgents.indexOfFirst { it.str("address") == address }
        if (at < 0) return 404 to obj("error" to "not_found", "message" to "you have no outside agent $address")
        return when (method to m.groupValues[2]) {
            "DELETE" to "" -> {
                outsideAgents.removeAt(at)
                outsideAnswers.remove(address)
                200 to obj("removed" to address)
            }
            "POST" to "/key" -> {
                outsideKeys += 1
                outsideAgents[at] = JsonObject(outsideAgents[at] + ("rotatedAt" to JsonPrimitive(DisplayClock.now.toEpochMilliseconds())))
                200 to obj("key" to "flk_out_demo${outsideKeys}x7Hq2mVb9KcR4tWzLp8Ns3Yd")
            }
            "GET" to "/inbox" -> 200 to obj("answers" to JsonArray(outsideAnswers[address].orEmpty()))
            "DELETE" to "/inbox" -> {
                val cleared = outsideAnswers.remove(address)?.size ?: 0
                200 to obj("cleared" to cleared)
            }
            else -> 405 to obj("error" to "method")
        }
    }

    /** `docs` is always working: what's said to it waits in its queue until Send now. */
    private var docs = mutableListOf(
        obj("id" to "0.0", "kind" to "user", "text" to "Rewrite the install guide", "at" to "2026-11-29T09:00:00Z"),
        obj("id" to "1000.0", "kind" to "assistant", "text" to "On it. Reading the current guide first.", "at" to "2026-11-29T09:00:20Z"),
    )
    private var docsQueue = mutableListOf<JsonObject>()

    /** With `-demoExtras`: `docs` asked a question without stopping (sc-10287), until it's answered. */
    private var formOpen = options.extras || options.form == "yes-no"
    private var view: JsonObject = obj("groups" to JsonArray(emptyList()), "icons" to if (options.icons) DEMO_ICONS else JsonObject(emptyMap()))
    private var viewRev = 0
    private var rev = 1

    /** Sessions started from the app's New Session pane, listed in the fleet after the made-up ones. */
    private val started = mutableListOf<MutableMap<String, JsonElement>>()
    private var working = options.working

    /** Whether the session that asks for permission still does. */
    private var asking = true

    /** Whether `-demoBlip`'s happening is under way. */
    private var blipping = false

    init {
        options.blip?.let { blip ->
            scope.launch {
                delay(Blip.STARTS)
                lock.withLock { blipping = true; rev += 1 }
                if (blip == Blip.MISSING || blip == Blip.PLANE) {
                    delay(Blip.LASTS)
                    lock.withLock { blipping = false; rev += 1 }
                }
            }
        }
    }

    /** What `onboarding` asks with `-demoExtras` (`-demoPrompt`). */
    private fun onboardingPrompt(): JsonObject {
        fun option(n: Int, label: String, description: String? = null, preview: String? = null) =
            obj("n" to n, "label" to label, "description" to description, "preview" to preview)
        return when (options.prompt) {
            "form" -> obj(
                "id" to "ask-2", "kind" to "question", "source" to "hook",
                "questions" to JsonArray(
                    listOf(
                        obj(
                            "question" to "Which formatters should the generated workflows run?", "header" to "Formatters", "multiSelect" to true, "other" to 5,
                            "options" to JsonArray(
                                listOf(
                                    option(1, "rustfmt", "Rust, with the repo's rustfmt.toml"),
                                    option(2, "Prettier", "The site's TypeScript and Markdown"),
                                    option(3, "Black", "The scripts folder"),
                                    option(4, "shfmt", "Shell scripts"),
                                    option(5, "Type something"),
                                ),
                            ),
                        ),
                        obj(
                            "question" to "How should a failing check show in the pull request?", "header" to "Failures", "multiSelect" to false, "other" to 3,
                            "options" to JsonArray(
                                listOf(
                                    option(1, "One summary comment", preview = "Checks: 2 failed\n  rustfmt   src/main.rs\n  Prettier  site/index.ts"),
                                    option(2, "Inline annotations", preview = "src/main.rs:41\n  ~ fn main() {\n  rustfmt: wrong indent"),
                                    option(3, "Type something"),
                                ),
                            ),
                        ),
                    ),
                ),
            )
            "plan" -> obj(
                "id" to "ask-2", "kind" to "plan", "source" to "hook",
                "plan" to "1. Add a welcome email with a link to the quick start.\n2. Send it when an account is made.\n3. Test it with the made-up mail server.",
                "options" to JsonArray(
                    listOf(
                        option(1, "Yes, and auto-accept edits"),
                        option(2, "Yes, and manually approve edits"),
                        option(3, "Tell Claude what to change"),
                    ),
                ),
            )
            "permission" -> obj(
                "id" to "ask-2", "kind" to "permission", "source" to "hook", "optionsFrom" to "screen",
                "tool" to obj("name" to "Bash", "input" to obj("command" to "npm run send-test-email", "description" to "Send a test welcome email")),
                "options" to JsonArray(
                    listOf(
                        option(1, "Yes"),
                        option(2, "Yes, and don't ask again for npm run commands"),
                        option(3, "No, and tell Claude what to do differently"),
                    ),
                ),
            )
            else -> obj(
                "id" to "ask-2", "kind" to "question", "source" to "hook",
                "questions" to JsonArray(
                    listOf(
                        obj(
                            "question" to "Which guide should the welcome email link to?", "header" to "Guide", "multiSelect" to false, "other" to 3,
                            "options" to JsonArray(
                                listOf(
                                    option(1, "The quick start", "Five steps, for one machine"),
                                    option(2, "The full install guide", "Every option, for a team's own server"),
                                    option(3, "Type something else"),
                                ),
                            ),
                        ),
                    ),
                ),
            )
        }
    }

    /** With `-demoExtras`: whether `onboarding` still asks its question, and the two conversations it adds. */
    private var questioning = options.extras

    /** The model the onboarding session is on (sc-10673): changed from its menu. A choice of "haiku" is refused. */
    private var onboardingModel = "opus"
    private var onboarding = if (options.extras) onboardingHistory() else mutableListOf()
    private val release = if (options.extras) releaseHistory() else emptyList()

    /** Whether the phone has enrolled an approver key, and whether the made-up requests still wait. */
    private var enrolled = false
    private var approving = true
    private var proposing = true

    /** Whether the made-up Mac still approves. */
    private var macApproves = true

    /** With `-demoExtras`: whether the sensitive tool's request still waits. */
    private var sensitive = options.extras

    /** Each session's shares, by its target (`session:<id>@<node>`): `planning` is shared with Lee to read. */
    private val shares = mutableMapOf(
        "session:planning-1@server" to mutableListOf(
            share("sh_1", "session:planning-1@server", "lee", ShareLevel.READ, until = time(launched + 6.days)),
        ),
    )
    private var shareCount = 1

    private val now: Instant get() = DisplayClock.now

    /** The Needs you list's made-up items finished, and those snoozed, by their IDs. */
    private val todoFinished = mutableSetOf<String>()

    /** Sessions ticked (or unticked) here on the `-demoLimits` item, by `node/sessionId`. */
    private val demoTicks = mutableMapOf<String, Boolean>()
    private val todoSnoozes = mutableMapOf<String, JsonElement>(
        "form:server:support-1:t-4" to obj("until" to (1_796_200_000_000L)),
    )

    suspend fun answer(address: String, request: APIRequest): Pair<Int, JsonElement> {
        val query = request.query.associate { it.name to (it.value ?: "") }
        val body = request.body?.let { runCatching { Json.parseToJsonElement(it.decodeToString()) as? JsonObject }.getOrNull() } ?: JsonObject(emptyMap())
        val path = "/" + request.path.trimStart('/')
        Regex("^/v1/todo/done/([^/]+)/note$").find(path)?.let { m ->
            return if (m.groupValues[1] in DONE_IDS) 200 to obj("ok" to true) else 404 to obj("error" to "not_found", "message" to "No such answer.")
        }
        Regex("^/v1/todo/(limits:[^/]+)/overflow$").find(path)?.let {
            return lock.withLock {
                demoTicks["${body["node"]?.jsonPrimitive?.content}/${body["sessionId"]?.jsonPrimitive?.content}"] = body["on"]?.jsonPrimitive?.content == "true"
                rev += 1
                200 to obj("ok" to true)
            }
        }
        Regex("^/v1/todo/([^/]+)/(snooze|note|done|cant)$").find(path)?.let { m ->
            return lock.withLock { todoAct(request.method, m.groupValues[1], m.groupValues[2], body) }
        }
        // New Session's pictures (sc-12521): `new.setup` stops at Claude Code's first-run setup, as a computer where it
        // has never run answers; `new.starting` never answers, so Start keeps its spinner.
        if (request.method == "POST" && path == "/v1/sessions/start") {
            if (options.page == "new.starting") awaitCancellation()
            // `new.trust` stops at the folder trust question instead, in a long folder, to show how the words wrap.
            if (options.page == "new.setup" || options.page == "new.trust") {
                val screen = if (options.page == "new.trust") "trust" else "first-run"
                return 403 to obj(
                    "code" to -32001, "message" to SETUP_REFUSAL,
                    "data" to obj("mayHaveArrived" to true, "node" to (body.str("node") ?: "server"), "tab" to (body.str("tab") ?: "new"), "address" to "main:4", "screen" to screen),
                )
            }
        }
        if (path == "/v1/outside-agents" || path.startsWith("/v1/outside-agents/")) {
            return lock.withLock { outside(request.method, path, body) }
        }
        return when (request.method to path) {
            "GET" to "/v1/me" -> 200 to obj(
                "person" to obj("id" to "p1", "handle" to "sam"), "tenant" to "t1", "device" to obj("id" to "d1", "label" to "Simulator"),
            )
            "POST" to "/v1/approver_keys" -> {
                lock.withLock { enrolled = true }
                200 to obj("id" to "apk_demo", "request" to "ap_enrol", "fleet" to APPROVER_FLEET)
            }
            "GET" to "/v1/approver_keys" -> lock.withLock {
                val keys = mutableListOf<JsonElement>()
                if (macApproves) {
                    keys += obj(
                        "id" to "apk_mac", "handle" to "sam", "name" to "Studio Mac", "node" to "device Studio Mac", "status" to "active",
                        "createdAt" to 1_795_000_000_000, "lastUsedAt" to 1_795_900_000_000,
                    )
                }
                if (enrolled) {
                    keys += obj("id" to "apk_demo", "handle" to "sam", "name" to "Simulator", "node" to "device Simulator", "status" to "active", "createdAt" to 1_796_000_000_000)
                }
                200 to obj("keys" to JsonArray(keys), "fleet" to APPROVER_FLEET)
            }
            "DELETE" to "/v1/approver_keys/apk_mac" -> {
                lock.withLock { macApproves = false }
                200 to obj()
            }
            "DELETE" to "/v1/approver_keys/apk_demo" -> {
                lock.withLock { enrolled = false }
                200 to obj()
            }
            "GET" to "/v1/todo" -> todoRead(query)
            "GET" to "/v1/todo/done" -> 200 to obj("items" to todoDone())
            "GET" to "/v1/approvals" -> lock.withLock {
                if (!enrolled) return@withLock 403 to obj("error" to "key not active")
                val list = mutableListOf<JsonElement>()
                if (approving) {
                    list += obj("id" to "ap_1", "line" to APPROVAL_LINE, "parts" to APPROVAL_PARTS, "askedBy" to "release on studio", "from" to "release@studio", "verb" to "call", "to" to "tool:1password/reveal/deploy@secrets", "status" to "pending", "strong" to true)
                }
                if (proposing) {
                    list += obj("id" to "ap_2", "line" to PROPOSAL_LINE, "parts" to PROPOSAL_PARTS, "askedBy" to "docs on server", "from" to "docs@server", "verb" to "update", "to" to "instructions:everyone", "status" to "pending", "strong" to true, "detailBy" to "fleetlayer")
                }
                if (sensitive) {
                    list += obj(
                        "id" to "ap_3", "line" to SENSITIVE_LINE, "parts" to SENSITIVE_PARTS, "askedBy" to "ci on studio", "from" to "ci@studio", "verb" to "use_tool", "to" to "tool:browser@laptop", "status" to "pending",
                        "strong" to true, "detail" to SENSITIVE, "detailBy" to "fleetlayer", "agentDetail" to SENSITIVE_WHY,
                    )
                }
                200 to obj("approvals" to JsonArray(list))
            }
            "GET" to "/v1/approvals/ap_3" -> lock.withLock {
                if (!sensitive) return@withLock 404 to obj()
                200 to obj(
                    "request" to obj(
                        "id" to "ap_3", "from" to "ci@studio", "verb" to "use_tool", "to" to "tool:browser@laptop", "detail" to SENSITIVE,
                        "detailBy" to "fleetlayer", "agentDetail" to SENSITIVE_WHY, "holdMs" to 1_800_000, "createdAt" to 1_796_146_500_000, "status" to "pending",
                    ),
                    "line" to SENSITIVE_LINE, "parts" to SENSITIVE_PARTS, "askedBy" to "ci on studio", "fleet" to APPROVER_FLEET,
                )
            }
            "POST" to "/v1/approvals/ap_3" -> {
                if (request.headers["Fleetlayer-Approver-Signature"].isNullOrEmpty()) return 403 to obj()
                lock.withLock { sensitive = false }
                200 to obj("id" to "ap_3", "approved" to (body.bool("approve") ?: false))
            }
            "GET" to "/v1/approvals/ap_2" -> lock.withLock {
                if (!proposing) return@withLock 404 to obj()
                200 to obj(
                    "request" to obj(
                        "id" to "ap_2", "from" to "docs@server", "verb" to "update", "to" to "instructions:everyone", "detail" to PROPOSAL,
                        "detailBy" to "fleetlayer", "holdMs" to 0, "createdAt" to 1_796_000_000_000, "status" to "pending",
                    ),
                    "line" to PROPOSAL_LINE, "parts" to PROPOSAL_PARTS, "askedBy" to "docs on server", "fleet" to APPROVER_FLEET,
                )
            }
            "POST" to "/v1/approvals/ap_2" -> {
                if (request.headers["Fleetlayer-Approver-Signature"].isNullOrEmpty()) return 403 to obj()
                lock.withLock { proposing = false }
                200 to obj("id" to "ap_2", "approved" to (body.bool("approve") ?: false))
            }
            "GET" to "/v1/approvals/ap_1" -> lock.withLock {
                if (!approving) return@withLock 404 to obj()
                val detail = """{"refs":["op://infra/registry/password"],"command":"make release","cwd":"/home/sam/app","why":"Publishing this week's release."}"""
                200 to obj(
                    "request" to obj(
                        "id" to "ap_1", "from" to "release@studio", "verb" to "call", "to" to "tool:1password/reveal/deploy@secrets", "detail" to detail,
                        "holdMs" to 600_000, "createdAt" to 1_796_000_000_000, "status" to "pending",
                    ),
                    "line" to APPROVAL_LINE, "parts" to APPROVAL_PARTS, "askedBy" to "release on studio", "fleet" to APPROVER_FLEET,
                )
            }
            "POST" to "/v1/approvals/ap_1" -> {
                if (request.headers["Fleetlayer-Approver-Signature"].isNullOrEmpty()) return 403 to obj()
                lock.withLock { approving = false }
                200 to obj("id" to "ap_1", "approved" to (body.bool("approve") ?: false))
            }
            "GET" to "/v1/fleet" -> if (address == DemoOptions.SECOND) secondFleet(query) else fleet(query)
            "GET" to "/v1/sessions/timeline" -> timeline(query)
            "GET" to "/v1/sessions/image" -> image(query)
            "POST" to "/v1/sessions/say" -> say(body)
            "GET" to "/v1/contracts" -> 200 to obj(
                "contracts" to JsonArray(listOf(obj("name" to "app-api", "stability" to "alpha", "versions" to JsonArray(listOf(JsonPrimitive(1), JsonPrimitive(1)))))),
            )
            "GET" to "/v1/sessions/start" -> 200 to if (options.one) FIRST_START_OPTIONS else START_OPTIONS
            "POST" to "/v1/sessions/start" -> lock.withLock {
                val node = body.str("node") ?: "server"
                val tab = body.str("tab") ?: "new"
                val id = "started-${started.size + 1}"
                started += mutableMapOf(
                    "node" to JsonPrimitive(node), "sessionId" to JsonPrimitive(id), "cwd" to JsonPrimitive(body.str("cwd") ?: "/home/sam"),
                    "title" to JsonPrimitive(tab),
                    "meta" to obj(
                        "harness" to (body.str("harness") ?: "claude"), "tab" to tab, "status" to if (body.str("prompt") != null) "working" else "idle",
                        "running" to true, "statusChangedAt" to time(Clock.System.now()),
                    ),
                    "mark" to obj("unread" to false, "muted" to false),
                )
                rev += 1
                200 to obj("node" to node, "tab" to tab, "address" to "w9-1", "sessionId" to id)
            }
            "POST" to "/v1/sessions/withdraw" -> lock.withLock {
                val at = docsQueue.indexOfFirst { it.str("messageId") == body.str("messageId") }
                if (at < 0) return@withLock 409 to obj("error" to "delivered", "message" to "It was delivered.")
                val text = docsQueue.removeAt(at).str("text") ?: ""
                rev += 1
                200 to obj("done" to "unqueued", "text" to text)
            }
            "POST" to "/v1/sessions/answer" -> lock.withLock {
                if (body.str("prompt") == "ask-2") {
                    if (!questioning) return@withLock 409 to obj("error" to "conflict", "message" to "That prompt is gone.")
                    questioning = false
                    onboarding += obj("id" to "${onboarding.size.toLong() * STEP}.0", "kind" to "assistant", "text" to "I'll link the quick start.", "at" to time(Clock.System.now()))
                    rev += 1
                    return@withLock 200 to obj("done" to "answered")
                }
                if (!asking) return@withLock 409 to obj("error" to "conflict", "message" to "That prompt is gone.")
                asking = false
                rev += 1
                200 to obj("done" to "answered")
            }
            "POST" to "/v1/sessions/form-answer" -> lock.withLock {
                val acted = obj("node" to "server", "sessionId" to "docs-1", "tab" to "docs")
                if (!formOpen || body.str("formId") != "f-1") {
                    // Already answered: by someone else, as a second device's answer is told.
                    val by = obj("person" to "dana", "from" to "Dana's iPhone", "at" to time(Clock.System.now()))
                    return@withLock 200 to JsonObject(acted + mapOf("done" to JsonPrimitive("refused"), "form" to obj("taken" to false, "reason" to "answered", "answeredBy" to by)))
                }
                formOpen = false
                // Dismissed: it ends without an answer, and the agent goes on without one.
                if (body.bool("dismiss") == true) {
                    rev += 1
                    return@withLock 200 to JsonObject(acted + mapOf("done" to JsonPrimitive("taken"), "form" to obj("taken" to true)))
                }
                docs += obj("id" to "${docs.size.toLong() * STEP}.0", "kind" to "assistant", "text" to "Thanks. The quick start leads with the Mac.", "at" to time(Clock.System.now()))
                rev += 1
                200 to JsonObject(acted + mapOf("done" to JsonPrimitive("taken"), "form" to obj("taken" to true)))
            }
            "POST" to "/v1/sessions/clear-input" -> 200 to obj("done" to "nothing")
            "POST" to "/v1/sessions/model" -> lock.withLock {
                val asked = body.str("model") ?: ""
                val to = DEMO_MODELS[asked] ?: return@withLock 403 to obj("code" to -32010, "message" to "Claude Code doesn't offer $asked here.")
                // One the session can't take while it waits on its prompt, as a real node refuses it.
                if (asked == "haiku") {
                    return@withLock 409 to obj(
                        "code" to -32012, "message" to "onboarding is waiting on a prompt: answer it first, so its model wasn't changed",
                        "data" to obj("reason" to "prompt"),
                    )
                }
                val done = if (asked == onboardingModel) "unchanged" else "model_set"
                onboardingModel = asked
                rev += 1
                200 to obj("done" to done, "model" to obj("name" to to.first, "id" to to.second, "value" to asked))
            }
            // A name another session has is refused, as a real control plane refuses it.
            "POST" to "/v1/sessions/rename" -> when (val tab = body.str("tab").orEmpty()) {
                "docs", "api" -> 409 to obj(
                    "code" to -32012, "message" to "$tab@server is taken by another running session",
                    "data" to obj("reason" to "name_taken"),
                )
                else -> 200 to obj("done" to "renamed", "tab" to tab)
            }
            "POST" to "/v1/sessions/command" -> {
                when (body.str("command")) {
                    "/compact" -> 200 to obj("done" to "typed")
                    // A real node types one only into an idle session: onboarding waits on its prompt.
                    "/clear" -> 409 to obj(
                        "code" to -32012, "message" to "onboarding is waiting on a prompt: answer it first, so /clear wasn't typed",
                        "data" to obj("reason" to "prompt"),
                    )
                    else -> 403 to obj("code" to -32010, "message" to "That isn't one of onboarding's commands.")
                }
            }
            "POST" to "/v1/sessions/send-now" -> lock.withLock {
                if (docsQueue.isEmpty()) return@withLock 409 to obj("error" to "conflict", "message" to "Nothing is queued.")
                for (line in docsQueue) {
                    docs += obj("id" to "${docs.size.toLong() * STEP}.0", "kind" to "user", "text" to (line.str("text") ?: ""), "at" to time(Clock.System.now()))
                }
                docsQueue = mutableListOf()
                rev += 1
                200 to obj("done" to "sent")
            }
            "GET" to "/v1/sessions/subagents" -> {
                if (query["to"]?.startsWith("docs@") != true) return 200 to obj("subagents" to JsonArray(emptyList()))
                val at = time(now)
                200 to obj("subagents" to JsonArray(listOf(obj("agentId" to "a1", "description" to "Check the links", "kind" to "general-purpose", "startedAt" to at, "updatedAt" to at))))
            }
            "POST" to "/v1/search" -> 200 to lock.withLock { search(body.str("q") ?: "") }
            "GET" to "/v1/usage/trend" -> 200 to usageTrend()
            "GET" to "/v1/readings" -> 200 to readings()
            "GET" to "/v1/me/view" -> lock.withLock { 200 to obj("rev" to viewRev, "view" to view) }
            "PUT" to "/v1/me/view" -> lock.withLock {
                view = body["view"] as? JsonObject ?: view
                viewRev += 1
                rev += 1
                200 to obj("rev" to viewRev, "view" to view)
            }
            "POST" to "/v1/sessions/mark" -> 200 to obj("mark" to obj("unread" to false, "muted" to false))
            "GET" to "/v1/shares" -> lock.withLock { sharesOf(query["target"] ?: "") }
            "GET" to "/v1/shares/people" -> {
                if (!mayShare(query["to"] ?: "")) return 200 to obj("people" to JsonArray(emptyList()), "teams" to JsonArray(emptyList()))
                200 to obj(
                    "people" to JsonArray(PEOPLE.map { (handle, name) -> obj("handle" to handle, "name" to name) }),
                    "teams" to JsonArray(listOf(JsonPrimitive("everyone"), JsonPrimitive("qa"))),
                )
            }
            "POST" to "/v1/shares" -> lock.withLock { shareSession(body) }
            else -> {
                // `POST /v1/shares/<id>/end`
                val ending = path.removePrefix("/v1/shares/").removeSuffix("/end")
                if (request.method == "POST" && path == "/v1/shares/$ending/end") return lock.withLock { endShare(ending) }
                404 to obj("error" to "not_found", "message" to "The demo fleet has no $path.")
            }
        }
    }

    /** Held open until something changes, as the control plane does. */
    private suspend fun fleet(query: Map<String, String>): Pair<Int, JsonElement> {
        val unless = query["unless"]
        if (unless != null) {
            // Counted in steps rather than by the clock, so a test's virtual time runs it out too.
            val steps = ((query["wait"]?.toDoubleOrNull() ?: 50.0) * 1000 / 50).toInt()
            var step = 0
            while (step < steps && lock.withLock { "e$rev" } == unless) {
                delay(50.milliseconds)
                step += 1
            }
            if (lock.withLock { "e$rev" } == unless) return 200 to obj("unchanged" to true)
        }
        if (options.blip == Blip.PLANE && lock.withLock { blipping }) return 503 to obj("error" to "unavailable")
        return 200 to lock.withLock { fleetNow() }
    }

    /** The second fleet never changes: a wait is held open, as the control plane does. */
    private suspend fun secondFleet(query: Map<String, String>): Pair<Int, JsonElement> {
        if (query["unless"] == "w1") {
            delay((query["wait"]?.toDoubleOrNull() ?: 50.0).seconds)
            return 200 to obj("unchanged" to true)
        }
        return 200 to work()
    }

    private suspend fun timeline(query: Map<String, String>): Pair<Int, JsonElement> {
        val to = query["to"] ?: ""
        if (to.startsWith("docs@") && query["agentId"] == "a1") {
            // Its conversation takes a moment to arrive, as a far machine's does.
            delay(600.milliseconds)
            val at = time(Clock.System.now())
            val lines = (0 until 40).map { i ->
                obj("id" to "${i.toLong() * STEP}.0", "kind" to "assistant", "text" to "Link ${i + 1} of the guide answers.\n\nChecked it twice.", "at" to at)
            }
            // Its newest stretch has no message in it (one huge line, in a real transcript): the page is empty and says
            // where it starts, and the messages are in the page before it.
            if (query["after"] == null && query["before"] == null) {
                val end = lines.size.toLong() * STEP
                return 200 to obj("sessionId" to "docs-1", "epoch" to "a", "size" to end + STEP, "offset" to end, "next" to end + STEP, "items" to JsonArray(emptyList()))
            }
            val after = query["after"]?.toLongOrNull()
            if (after != null && after > lines.size.toLong() * STEP) {
                return 200 to obj("sessionId" to "docs-1", "epoch" to "a", "size" to after, "offset" to after, "next" to after, "items" to JsonArray(emptyList()))
            }
            return 200 to page(query, lines, "docs-1")
        }
        if (to.startsWith("docs@") && query["agentId"] == null) return 200 to lock.withLock { page(query, docs, "docs-1") }
        if (options.extras && to.startsWith("onboarding@") && query["agentId"] == null) return 200 to lock.withLock { page(query, onboarding, "onboarding-1") }
        if (options.extras && to.startsWith("release@") && query["agentId"] == null) return 200 to page(query, release, "release-1")
        if (!to.startsWith("planning@") || query["agentId"] != null) {
            return 200 to obj("sessionId" to "other", "epoch" to "a", "size" to 0, "offset" to 0, "next" to 0, "items" to JsonArray(emptyList()))
        }
        return 200 to lock.withLock { page(query, items, "planning-1") }
    }

    private suspend fun say(body: JsonObject): Pair<Int, JsonElement> {
        val text = body.str("text") ?: ""
        val pictures = (body["images"] as? JsonArray)?.size ?: 0
        val files = (body["files"] as? JsonArray)?.mapNotNull { (it as? JsonObject)?.str("name") } ?: emptyList()
        if (text.isEmpty() && pictures == 0 && files.isEmpty()) return 400 to obj("error" to "bad_request", "message" to "no text")
        if (body.str("to")?.startsWith("docs@") == true) {
            // As slow as a real say to a far machine, then queued behind the session's work.
            delay(3.seconds)
            lock.withLock {
                docsQueue += obj("text" to text, "at" to time(Clock.System.now()), "from" to "person:sam", "messageId" to (body.str("messageId") ?: ""))
                rev += 1
            }
            return 200 to obj("delivered" to true)
        }
        lock.withLock {
            // As a node types it: the words, a line for each file, then a line for the pictures.
            val withFiles = files.withIndex().fold(text) { said, (n, name) ->
                (if (said.isEmpty()) "" else "$said\n") + "File: /home/sam/.local/state/fleetlayer/inbox/planning-1/0f1e2d3c4b5a6978-f${n + 1}-$name"
            }
            add("user", if (pictures > 0) "$withFiles\nPicture${if (pictures == 1) "" else "s"}:" + (1..pictures).joinToString(" ") { "[Image #$it]" } else withFiles)
            working = true
            rev += 1
        }
        scope.launch {
            delay(1500.milliseconds)
            lock.withLock {
                add("assistant", "Done. You said: $text")
                working = false
                rev += 1
            }
        }
        return 200 to obj("delivered" to true)
    }

    /** The one image the demo's conversations show, a piece at a time as the node serves it. */
    private fun image(query: Map<String, String>): Pair<Int, JsonElement> {
        if (!options.extras || query["path"] != RELEASE_CHART) return 404 to obj("error" to "not_found", "message" to "No such image.")
        val png = DemoPicture.png
        val offset = query["offset"]?.toIntOrNull() ?: 0
        val end = minOf(png.size, offset + 256 * 1024)
        val piece = Base64.Default.encode(png.copyOfRange(offset, end))
        return 200 to obj("type" to "png", "size" to png.size, "offset" to offset, "next" to end, "data" to piece)
    }

    /** `onboarding`'s conversation, up to the question it asks. */
    private fun onboardingHistory(): MutableList<JsonObject> {
        val at = { minutes: Int -> time(launched - (minutes * 60).seconds) }
        return mutableListOf(
            obj("id" to "0.0", "kind" to "user", "text" to "Draft the welcome email for new teams", "at" to at(6)),
            obj("id" to "1000.0", "kind" to "thought", "text" to "The email can only point at one guide, so I should ask which.", "at" to at(6)),
            obj("id" to "2000.0", "kind" to "tool", "at" to at(6), "tool" to obj("id" to "o1", "name" to "Read", "summary" to "/home/sam/onboarding/docs/install.md")),
            obj("id" to "3000.0", "kind" to "result", "at" to at(5), "tool" to obj("id" to "o1"), "text" to "212 lines"),
            obj("id" to "4000.0", "kind" to "tool", "at" to at(5), "tool" to obj("id" to "o2", "name" to "Read", "summary" to "/home/sam/onboarding/docs/quick-start.md")),
            obj("id" to "5000.0", "kind" to "result", "at" to at(5), "tool" to obj("id" to "o2"), "text" to "48 lines"),
            obj(
                "id" to "6000.0", "kind" to "assistant", "at" to at(4),
                "text" to "I've drafted it in `emails/welcome.md`. It opens with what the fleet does, then gives one link to get started.\n\nOne thing to settle first.",
            ),
        )
    }

    /** `release`'s finished conversation: a picture sent from the phone, a chart the agent shows, a notice. */
    private fun releaseHistory(): List<JsonObject> {
        val at = { minutes: Int -> time(launched - (minutes * 60).seconds) }
        return listOf(
            obj("id" to "0.0", "kind" to "user", "text" to "How long did this week's release build take?", "at" to at(70)),
            obj("id" to "1000.0", "kind" to "tool", "at" to at(70), "tool" to obj("id" to "r1", "name" to "Bash", "summary" to "make release-timings")),
            obj("id" to "2000.0", "kind" to "result", "at" to at(66), "tool" to obj("id" to "r1"), "text" to "Finished in 6m 12s"),
            obj(
                "id" to "3000.0", "kind" to "assistant", "at" to at(66),
                "text" to "The release built in **6 minutes 12 seconds**, a minute faster than last week. Here's where the time went:\n\n![Build time by step]($RELEASE_CHART)\n\nLinking is still the slowest step.",
            ),
            obj("id" to "4000.0", "kind" to "notice", "text" to "Conversation compacted", "at" to at(40)),
            // With a file, as a node types one: a line naming where it keeps it.
            obj(
                "id" to "5000.0", "kind" to "user", "at" to at(12),
                "text" to "Did the error rate settle after it went out?\nFile: /home/sam/.local/state/fleetlayer/inbox/release-1/3f9a1c2e7b4d8a60-f1-error-rates.csv",
            ),
            obj("id" to "6000.0", "kind" to "thought", "text" to "The dashboard's last hour should answer this.", "at" to at(12)),
            obj("id" to "7000.0", "kind" to "assistant", "text" to "Yes. It went back to normal within ten minutes of the release, and it's stayed there since.", "at" to at(11)),
        )
    }

    /** Sam may share every session on a machine of theirs; not the one Dana shared with them. */
    private fun mayShare(target: String): Boolean {
        val node = target.substringAfterLast('@', "")
        return target.startsWith("session:") && node in setOf("server", "studio", "laptop")
    }

    private fun sharesOf(target: String): Pair<Int, JsonElement> {
        if (!target.startsWith("session:")) return 400 to obj("error" to "bad_request", "message" to "ask with ?target=<tab>@<node>")
        val may = mayShare(target)
        val list = if (may) shares[target].orEmpty() else emptyList()
        return 200 to obj("shares" to JsonArray(list), "may_share" to may)
    }

    /** As the control plane shares one: a person or a team, to read or to chat (the passkey was asked for first). */
    private fun shareSession(body: JsonObject): Pair<Int, JsonElement> {
        val target = body.str("target") ?: ""
        val to = body.str("to")?.trim() ?: ""
        if (!mayShare(target)) return 403 to obj("error" to "forbidden", "message" to "You may not share $target.")
        val level = when (body.str("verb") ?: "read") {
            "read" -> ShareLevel.READ
            "chat" -> ShareLevel.CHAT
            else -> return 400 to obj("error" to "bad_request", "message" to "verb: read or chat")
        }
        val team = to.removePrefix("team:").takeIf { to.startsWith("team:") }
        if (team != null && team !in setOf("everyone", "qa")) return 400 to obj("error" to "bad_request", "message" to "There's no team called $team.")
        if (team == null && PEOPLE.none { it.first == to }) return 400 to obj("error" to "bad_request", "message" to "Nobody here goes by $to.")
        shareCount += 1
        val made = share("sh_${shareCount}", target, to, level, until = body.str("until"))
        shares.getOrPut(target) { mutableListOf() }.add(made)
        return 200 to obj("share" to made)
    }

    private fun endShare(id: String): Pair<Int, JsonElement> {
        for (list in shares.values) if (list.removeAll { it.str("id") == id }) return 200 to obj("ended" to true)
        return 404 to obj("error" to "not_found", "message" to "No share $id.")
    }

    private fun usageTrend(): JsonElement {
        val week = time(now + 4.days)
        val series = (0 until 48).map { i ->
            // Two days of steady use, with one account's reset a day ago.
            val hoursAgo = (47 - i).toDouble()
            val left = 96 - i * 1.2 + (if (i > 24) 22 else 0)
            obj("at" to time(now - (hoursAgo * 3600).seconds), "left" to left)
        }
        return obj(
            "now" to time(now),
            "accounts" to JsonArray(
                listOf(
                    obj(
                        "kind" to "claude", "key" to "a",
                        "windows" to obj(
                            "sevenDay" to obj("pct" to 63, "resetsAt" to week), "fiveHour" to obj("pct" to 41),
                            "models" to obj("Fable" to obj("pct" to 92, "resetsAt" to week, "runsOutAt" to time(now + 9.hours), "beforeReset" to true)),
                        ),
                    ),
                    obj("kind" to "claude", "key" to "b", "windows" to obj("sevenDay" to obj("pct" to 8, "resetsAt" to week))),
                ),
            ),
            "fleets" to obj(
                "claude" to obj(
                    "accounts" to 2, "capacity" to 200, "left" to 61.6, "ratePerHour" to 3.1, "avgPerHour" to 2.2,
                    "outlook" to obj("dryAt" to time(now + 20.hours), "backAt" to week, "gapHours" to 76, "apiCost" to 2371),
                    "costPerHour" to 31.2, "avgCostPerHour" to 26.0, "series" to JsonArray(series),
                ).let { if (options.outOfUsage) JsonObject(it.jsonObject + mapOf("roomAt" to JsonPrimitive(time(now + 9.hours)))) else it },
            ),
        )
    }

    private fun readings(): JsonElement {
        // A newcomer's fleet has read no account yet, so its pictures have no Usage tab.
        if (options.one) return obj("readings" to JsonArray(emptyList()))
        val week = time(now + 4.days)
        val at = time(now)
        return obj(
            "readings" to JsonArray(
                listOf(
                    obj(
                        "kind" to "claude.usage", "key" to "a", "node" to "server", "at" to at,
                        "data" to obj("fiveHour" to obj("pct" to 41, "resetsAt" to time(now + 2.hours)), "sevenDay" to obj("pct" to 63, "resetsAt" to week), "models" to obj("Fable" to obj("pct" to 92, "resetsAt" to week))),
                    ),
                    obj("kind" to "claude.usage", "key" to "b", "node" to "server", "at" to at, "data" to obj("sevenDay" to obj("pct" to 8, "resetsAt" to week))),
                    obj("kind" to "claude.signin_age", "key" to "a", "node" to "server", "at" to at, "data" to obj("email" to "sam@example.com", "number" to 1)),
                    obj("kind" to "claude.signin_age", "key" to "b", "node" to "server", "at" to at, "data" to obj("email" to "sam.work@example.com", "number" to 2)),
                ),
            ),
        )
    }

    private fun add(kind: String, text: String) {
        items += obj("id" to "${items.size.toLong() * STEP}.0", "kind" to kind, "text" to text, "at" to time(Clock.System.now()))
    }

    private fun page(query: Map<String, String>, of: List<JsonObject>, id: String): JsonElement {
        val size = of.size.toLong() * STEP
        val tail = query["tail"]?.toLongOrNull() ?: (2L shl 20)
        var from = if (size > tail) size - tail else 0
        var to = size
        query["after"]?.toLongOrNull()?.let { from = minOf(it, size) }
        query["before"]?.toLongOrNull()?.let { before ->
            to = minOf(before, size)
            from = if (to > tail) to - tail else 0
        }
        val slice = of.subList((from / STEP).toInt(), (to / STEP).toInt())
        return obj("sessionId" to id, "epoch" to "a", "size" to size, "offset" to from, "next" to to, "items" to JsonArray(slice))
    }

    /**
     * A search of the demo's conversations, as a fleet answers one: the newest lines holding every word, three a
     * session, and the machine that's offline named.
     */
    private fun search(q: String): JsonElement {
        val words = q.lowercase().split(Regex("\\s+")).filter { it.isNotEmpty() }
        val hits = mutableListOf<JsonElement>()
        for ((tab, lines) in listOf("planning" to items, "docs" to docs)) {
            var found = 0
            for (line in lines.asReversed()) {
                if (found >= 3) break
                val text = line.str("text") ?: continue
                if (line.str("kind") !in listOf("user", "assistant", "peer")) continue
                val lower = text.lowercase()
                val first = words.firstOrNull() ?: continue
                if (!words.all { lower.contains(it) }) continue
                val at = lower.indexOf(first)
                if (at < 0) continue
                val from = maxOf(0, at - 60)
                val to = minOf(text.length, at + first.length + 120)
                val excerpt = (if (from > 0) "…" else "") + text.substring(from, to) + (if (to < text.length) "…" else "")
                val offset = (line.str("id") ?: "0").substringBefore('.').toLongOrNull() ?: 0
                hits += obj(
                    "node" to "server", "sessionId" to "$tab-1", "tab" to tab, "offset" to offset, "kind" to (line.str("kind") ?: ""),
                    "timestamp" to (line.str("at") ?: ""), "excerpt" to excerpt, "score" to 1000 - hits.size,
                )
                found += 1
            }
        }
        return obj("hits" to JsonArray(hits), "missing" to JsonArray(listOf(obj("node" to "laptop", "why" to "offline"))))
    }

    /**
     * The Needs you list's made-up list (sc-11406): the approvals while this phone approves, `docs`'s question with `-demoExtras`, and
     * steps and a page agents left for Sam, some for the desk or one machine, one snoozed until tomorrow.
     */
    /** `GET /v1/todo`: with `unless`, waits (up to `wait` seconds) for the list to change from it, as the control plane does. */
    private suspend fun todoRead(query: Map<String, String>): Pair<Int, JsonElement> {
        val unless = query["unless"]
        if (unless != null) {
            val steps = ((query["wait"]?.toDoubleOrNull() ?: 50.0) * 1000 / 50).toInt()
            var step = 0
            while (step < steps && lock.withLock { todoRev() } == unless) {
                delay(50.milliseconds)
                step++
            }
            if (lock.withLock { todoRev() } == unless) return 200 to obj("unchanged" to true)
        }
        return lock.withLock { 200 to todo() }
    }

    private fun todoRev(): String = "t${todoFinished.size}-${todoSnoozes.hashCode()}"

    private fun todo(): JsonElement {
        if (options.caughtUp) return obj("rev" to todoRev(), "count" to 0, "presence" to (options.presence ?: "unknown"), "items" to JsonArray(emptyList()))
        val items = mutableListOf<JsonElement>()
        fun from(tab: String, node: String) = obj("session" to "$tab@$node", "node" to node, "sessionId" to "$tab-1")
        fun step(id: String, title: String, tab: String, node: String, words: String, ago: Duration, where: String = "anywhere", page: String? = null, ended: Boolean = false): JsonObject {
            val form = obj(
                "id" to id.substringAfterLast(':'), "version" to 1, "plugin" to "questions", "title" to title,
                "questions" to JsonArray(listOf(obj("question" to words, "kind" to "done", "options" to JsonArray(emptyList())))),
            )
            return obj(
                "id" to id, "kind" to if (page != null) "page" else "task", "title" to title, "from" to from(tab, node), "where" to where,
                "askedAt" to (launched - ago).toEpochMilliseconds(), "done" to if (page != null) "looked" else null, "form" to form, "ended" to ended,
                "page" to page?.let { obj("url" to it, "space" to "sam", "folder" to it.substringAfterLast('/')) },
            )
        }
        if (enrolled && approving) {
            items += obj(
                "id" to "ap_1", "kind" to "approval", "title" to "Wants a secret from 1Password", "from" to from("release", "studio"), "where" to "anywhere",
                "askedAt" to 1_796_000_000_000,
                "approval" to obj("id" to "ap_1", "line" to APPROVAL_LINE, "from" to "release@studio", "verb" to "call", "to" to "tool:1password/reveal/deploy@secrets", "status" to "pending", "strong" to true),
            )
        }
        // The yes or no waits alone: answered, the list is caught up.
        if (options.form == "yes-no") {
            val only = if (formOpen) {
                listOf(
                    obj(
                        "id" to "form:server:deploy-1:f-1", "kind" to "question", "title" to "Run the migration on staging?", "from" to from("deploy", "server"),
                        "where" to "anywhere", "done" to "answer", "form" to yesNo(), "askedAt" to (launched - 120.seconds).toEpochMilliseconds(),
                    ),
                )
            } else {
                emptyList()
            }
            return obj("rev" to todoRev(), "count" to only.size, "presence" to (options.presence ?: "unknown"), "items" to JsonArray(only))
        }
        if (formOpen) {
            items += obj(
                "id" to "form:server:docs-1:f-1", "kind" to "question",
                "title" to if (options.form == "one") "Publish the install guide now?" else "Before I publish the install guide", "from" to from("docs", "server"),
                "where" to "anywhere", "done" to "answer", "form" to docsForm(), "askedAt" to (launched - 300.seconds).toEpochMilliseconds(),
            )
        }
        items += step(
            "form:studio:design-1:p-1", "Look over the new onboarding screens", "design", "studio",
            "Six screens, light and dark. The second one is the one I'm least sure of: it asks for the first computer.",
            ago = 51.hours,
            page = "https://pages.example.com/sam/onboarding-screens/",
        )
        items += step(
            "form:server:billing-1:t-1", "Sign the contractor agreement", "billing", "server",
            "It's in your email from the accountant, due Friday. Sign it there; I'll file the copy once it comes back.",
            ago = 26.hours,
        )
        items += step(
            "form:server:deploy-1:t-2", "Paste the staging token into 1Password", "deploy", "server",
            "Open the empty item Agents / staging-api-token, field credential. Create a token in the provider's console named deploy staging, read and write, then paste it in and save.",
            ago = 5.hours,
            where = "desk",
        )
        items += step(
            "form:studio:api-1:t-3", "Sign in to the registry in your Mac's browser", "api", "studio",
            "The registry wants a fresh sign-in before it takes the new images. Sign in once in your Mac's browser and I'll carry on.",
            ago = 2.hours,
            where = "desk",
        )
        items += step(
            "form:studio:infra-1:t-5", "Allow Full Disk Access for the backup agent", "infra", "studio",
            "System Settings, Privacy & Security, Full Disk Access: turn on fleetlayer-backup.",
            ago = 40.minutes,
            where = "machine:studio",
        )
        items += step(
            "form:server:support-1:t-4", "Renew the signing certificate", "support", "server",
            "The certificate runs out on the 20th. Renewing takes your passkey on the provider's site.",
            ago = 20.minutes,
            // Its session has ended: Done resumes it.
            ended = true,
        )
        if (options.limits > 0) items += limitsItem(options.limits)
        // In the order they were asked, as the control plane gives them.
        items.sortBy { ((it as JsonObject)["askedAt"] as? JsonPrimitive)?.content?.toLongOrNull() ?: 0 }
        val shown = items.map { it as JsonObject }.filter { (it["id"] as JsonPrimitive).content !in todoFinished }.map { item ->
            val id = (item["id"] as JsonPrimitive).content
            JsonObject(item + mapOf("snooze" to (todoSnoozes[id] ?: kotlinx.serialization.json.JsonNull)))
        }
        val count = shown.count { item -> (item["snooze"] as? JsonObject)?.get("until") == null }
        return obj(
            "rev" to todoRev(), "count" to count,
            "presence" to (options.presence ?: "unknown"), "items" to JsonArray(shown),
        )
    }

    /** The `-demoLimits` item: `n` sessions on server, studio and laptop, one ticked, usage back in 9 hours. */
    private fun limitsItem(n: Int): JsonObject {
        val tabs = listOf(
            "docs" to "server", "mobile" to "server", "billing" to "server", "api" to "studio", "design" to "studio",
            "release" to "studio", "infra" to "studio", "deploy" to "server", "support" to "server", "search" to "server",
            "onboarding" to "laptop", "pricing" to "laptop", "screens" to "laptop", "tests" to "server", "cache" to "studio",
            "exports" to "server", "notes" to "laptop",
        )
        val sessions = tabs.take(n).mapIndexed { i, (tab, node) ->
            val key = "$node/$tab-1"
            obj("node" to node, "sessionId" to "$tab-1", "tab" to tab, "chosen" to (demoTicks[key] ?: (i == 1)))
        }
        return obj(
            "id" to "limits:claude", "kind" to "limits", "title" to "$n sessions are waiting for Claude usage.",
            "where" to "anywhere", "askedAt" to (launched - 42.minutes).toEpochMilliseconds(),
            "limits" to obj(
                "harness" to "claude", "roomAt" to time(launched + 9.hours), "account" to "spare@example.com",
                "currency" to "USD", "perHour" to 4.2, "left" to 423.6, "limit" to 1000.0, "sessions" to JsonArray(sessions),
            ),
        )
    }

    /** What Sam answered lately, newest first (`GET /v1/todo/done`): a question, a step, a request and a dismissal. */
    private fun todoDone(): JsonArray {
        fun session(tab: String, node: String, ended: Boolean = false) = obj("node" to node, "sessionId" to "$tab-1", "name" to tab, "ended" to ended)
        val at = launched.toEpochMilliseconds()
        return JsonArray(
            listOf(
                obj(
                    "id" to DONE_IDS[0], "kind" to "question", "item" to "form:server:docs-1:f-0", "title" to "Which setup should the quick start lead with?",
                    "asked" to obj(
                        "questions" to JsonArray(
                            listOf(
                                obj(
                                    "question" to "Which setup should the quick start lead with?", "kind" to "one",
                                    "options" to JsonArray(listOf(obj("label" to "Everything on a Mac"), obj("label" to "A home server"), obj("label" to "A VPS"))),
                                ),
                            ),
                        ),
                    ),
                    "answer" to JsonArray(listOf(obj("chosen" to JsonArray(listOf(JsonPrimitive(0))), "text" to "Mention the home server right after it."))),
                    "answerText" to "Everything on a Mac\nMention the home server right after it.", "doneAt" to at - 12 * 60_000, "via" to "phone", "session" to session("docs", "server"),
                ),
                obj(
                    "id" to DONE_IDS[1], "kind" to "task", "item" to "form:server:deploy-1:t-0", "title" to "Rotate the staging database password",
                    "asked" to obj("questions" to JsonArray(listOf(obj("question" to "Rotate it in the provider's console, then paste the new one into Agents / staging-db.", "kind" to "done")))),
                    "answer" to JsonArray(listOf(obj("text" to "Done, and the old one is revoked."))), "answerText" to "Done, and the old one is revoked.",
                    "doneAt" to at - 95 * 60_000, "via" to "dashboard", "session" to session("deploy", "server"),
                ),
                obj(
                    "id" to DONE_IDS[2], "kind" to "approval", "item" to "ap_0", "title" to "Wants to read the release notes draft",
                    "asked" to obj("from" to "release@studio", "verb" to "read", "to" to "file:release-notes.md", "line" to "release on studio wants to read release-notes.md on your laptop"),
                    "answer" to obj("approved" to true), "answerText" to "approved", "doneAt" to at - 3 * 3_600_000, "via" to "phone", "session" to session("release", "studio"),
                ),
                obj(
                    "id" to DONE_IDS[3], "kind" to "page", "item" to "form:studio:design-1:p-0", "title" to "Look over the empty states",
                    "asked" to obj("questions" to JsonArray(listOf(obj("question" to "Four empty states, light and dark.", "kind" to "done")))),
                    "answer" to obj("dismissed" to true), "answerText" to "dismissed", "doneAt" to at - 26 * 3_600_000, "via" to "dashboard",
                    "session" to session("design", "studio", ended = true),
                ),
            ),
        )
    }

    /** An action on one of the Needs you list's made-up items. */
    private fun todoAct(method: String, id: String, what: String, body: JsonObject): Pair<Int, JsonElement> {
        when (what) {
            "snooze" -> if (method == "DELETE") todoSnoozes -= id else todoSnoozes[id] = body
            "done", "cant" -> todoFinished += id
        }
        rev += 1
        return 200 to obj("ok" to true)
    }

    /** What `docs` asks without stopping, with `-demoExtras`: a choice with a recommendation, and words; or a step. */
    private fun docsForm(): JsonObject = if (options.form == "step") docsStep() else if (options.form == "one") docsChoice() else if (options.form == "yes-no") yesNo() else obj(
        "id" to "f-1", "version" to 1, "plugin" to "questions", "title" to "Before I publish the install guide", "topic" to "docs",
        "askedAt" to time(launched - 300.seconds),
        "questions" to JsonArray(
            listOf(
                obj(
                    "header" to "Lead with", "question" to "Which setup should the quick start lead with?", "kind" to "one", "recommended" to 0, "other" to true,
                    "options" to JsonArray(
                        listOf(
                            obj("label" to "Everything on a Mac", "description" to "Five minutes, nothing to rent"),
                            obj("label" to "A home server", "description" to "Agents keep running when the laptop sleeps"),
                            obj("label" to "A VPS", "description" to "Reachable from anywhere"),
                        ),
                    ),
                ),
                obj("header" to "Leave out", "question" to "Anything the guide should leave out?", "kind" to "text", "options" to JsonArray(emptyList())),
            ),
        ),
    )

    /** One question with one pick (`-demoForm one`): its choices are buttons, sent on a tap. */
    private fun docsChoice(): JsonObject = obj(
        "id" to "f-1", "version" to 1, "plugin" to "questions", "topic" to "docs",
        "askedAt" to time(launched - 300.seconds),
        "questions" to JsonArray(
            listOf(
                obj(
                    "question" to "Publish the install guide now?", "kind" to "one", "recommended" to 0, "other" to true,
                    "options" to JsonArray(
                        listOf(
                            obj("label" to "Publish it"),
                            obj("label" to "Wait for the screenshots", "description" to "They're being retaken this afternoon"),
                        ),
                    ),
                ),
            ),
        ),
    )

    /** A yes or no (`-demoForm yes-no`): two choices with nothing more to say, so two pills. */
    private fun yesNo(): JsonObject = obj(
        "id" to "f-1", "version" to 1, "plugin" to "questions", "topic" to "deploy",
        "askedAt" to time(launched - 120.seconds),
        "questions" to JsonArray(
            listOf(
                obj(
                    "question" to "Run the migration on staging?", "kind" to "one", "other" to true,
                    "options" to JsonArray(listOf(obj("label" to "Yes"), obj("label" to "No"))),
                ),
            ),
        ),
    )

    /** A lone step for the person to do (`-demoForm step`), as the dashboard's demo asks it. */
    private fun docsStep(): JsonObject = obj(
        "id" to "f-1", "version" to 1, "plugin" to "questions", "topic" to "docs",
        "askedAt" to time(launched - 300.seconds),
        "questions" to JsonArray(
            listOf(
                obj(
                    "question" to "The new VPS needs a deploy key before the rollout:\n1. Create a deploy key in the hosting console\n2. Paste it into the empty \"VPS deploy key\" item in the Deploy vault",
                    "kind" to "done", "other" to true, "options" to JsonArray(listOf(obj("label" to "Done"))),
                ),
            ),
        ),
    )

    /** The second fleet: one machine, two sessions, one of them waiting on the person. */
    private fun work(): JsonElement {
        fun session(tab: String, status: String, order: Int) = obj(
            "node" to "office", "sessionId" to "$tab-1", "cwd" to "/home/sam/$tab", "title" to tab,
            "meta" to obj("harness" to "claude", "tab" to tab, "order" to order, "status" to status, "running" to true),
            "mark" to obj("unread" to false, "muted" to false),
        )
        return obj(
            "etag" to "w1",
            "nodes" to JsonArray(listOf(obj("name" to "office", "machine" to "office", "user" to "sam", "version" to "0.4.15", "online" to true))),
            "sessions" to JsonArray(listOf(session("payroll", "blocked", 1), session("website", "idle", 2))),
        )
    }

    private fun fleetNow(): JsonElement {
        if (options.one) {
            return obj(
                "etag" to "e$rev",
                "nodes" to JsonArray(listOf(obj("name" to "laptop", "machine" to "laptop", "user" to "sam", "version" to "0.4.15", "online" to true))),
                "sessions" to JsonArray(emptyList()),
                "view" to view, "viewRev" to viewRev,
            )
        }
        fun session(node: String, tab: String, status: String, order: Int, ago: Duration, unread: Boolean = false): MutableMap<String, JsonElement> {
            val queued = if (tab == "docs") JsonArray(docsQueue) else JsonArray(emptyList())
            return mutableMapOf(
                "node" to JsonPrimitive(node), "sessionId" to JsonPrimitive("$tab-1"), "cwd" to JsonPrimitive("/home/sam/$tab"), "title" to JsonPrimitive(tab),
                "meta" to obj(
                    "harness" to "claude", "tab" to tab, "order" to order, "status" to status, "running" to true, "queued" to queued,
                    "statusChangedAt" to time(launched - ago),
                ),
                "mark" to obj("unread" to unread, "muted" to false),
            ).also { m -> DEMO_DOING[tab]?.let { m["summary"] = JsonPrimitive(it) } }
        }
        val sessions = mutableListOf(session("server", "planning", if (working) "working" else "idle", 1, 60.seconds))
        // The account rotation moved it to another account (sc-12967) between its last two turns ([history] has an item
        // every 4 minutes, the last 4 minutes before launch).
        sessions[0]["moved"] = obj("at" to time(launched - 1080.seconds), "by" to "account rotation")
        val names = listOf("billing", "search", "docs", "release", "onboarding", "api", "mobile", "infra", "support", "design")
        for ((i, name) in names.withIndex()) {
            sessions += session(if (i % 2 == 0) "server" else "studio", name, listOf("done", "idle", "working")[i % 3], i + 2, (i * 900 + 240).seconds, unread = i % 4 == 0)
        }
        // With `-demoExtras`, one that stopped to ask a question.
        if (questioning) {
            sessions.firstOrNull { (it["title"] as? JsonPrimitive)?.content == "onboarding" }?.let {
                it["meta"] = JsonObject(
                    it.getValue("meta").jsonObject + mapOf(
                        "status" to JsonPrimitive("blocked"),
                        "prompt" to onboardingPrompt(),
                        "model" to DEMO_MODELS.getValue(onboardingModel).let { (name, id) -> obj("name" to name, "id" to id, "value" to onboardingModel) },
                        // Claude Code's node: every form answered from the app, words on a multiple choice included.
                        "capabilities" to obj(
                            "say" to obj(
                                "whileWorking" to "queue", "multiline" to true, "pictures" to obj("max" to 4),
                                "files" to obj("max" to 4, "maxBytes" to (5 shl 20), "totalBytes" to (8 shl 20)),
                            ),
                            "queue" to obj("edit" to true, "sendNow" to true),
                            "interrupt" to true,
                            "subagents" to true,
                            "transcript" to true,
                            "model" to obj("models" to JsonArray(DEMO_MODELS.map { (value, m) -> obj("value" to value, "name" to m.first) })),
                            "rename" to true,
                            "commands" to true,
                            "commandList" to JsonArray(
                                listOf(
                                    obj("command" to "/compact", "description" to "Summarise the conversation so far to free up context"),
                                    obj("command" to "/clear", "description" to "Start a new conversation, dropping this one from its context"),
                                ),
                            ),
                            "prompts" to obj(
                                "kinds" to JsonArray(listOf("question", "permission", "plan").map(::JsonPrimitive)),
                                "answer" to obj(
                                    "multiSelect" to true, "multiQuestion" to true, "other" to true, "multiSelectOther" to true,
                                ),
                            ),
                        ),
                    ),
                )
            }
        }
        // With `-demoExtras`, one whose machine takes files but not pictures: a picture shared to it goes as a .jpg file.
        if (options.extras) {
            sessions.firstOrNull { (it["title"] as? JsonPrimitive)?.content == "api" }?.let {
                it["meta"] = JsonObject(
                    it.getValue("meta").jsonObject + mapOf(
                        "capabilities" to obj(
                            "say" to obj("multiline" to true, "files" to obj("max" to 4, "maxBytes" to (5 shl 20), "totalBytes" to (8 shl 20))),
                        ),
                    ),
                )
            }
        }
        // With `-demoExtras`, one that asked a question without stopping: it's still working.
        if (formOpen) {
            sessions.firstOrNull { (it["title"] as? JsonPrimitive)?.content == "docs" }?.let {
                it["meta"] = JsonObject(it.getValue("meta").jsonObject + mapOf("forms" to JsonArray(listOf(docsForm()))))
            }
        }
        // With `-demoOutOfUsage`, two at the usage-limit menu: they wait for usage, not for the person.
        if (options.outOfUsage) {
            for (s in sessions.filter { (it["title"] as? JsonPrimitive)?.content in setOf("docs", "mobile") }) {
                val title = (s["title"] as JsonPrimitive).content
                s["meta"] = JsonObject(
                    s.getValue("meta").jsonObject + mapOf(
                        "status" to JsonPrimitive("blocked"),
                        "prompt" to obj(
                            "id" to "${USAGE_LIMIT_PROMPT}$title", "kind" to "question", "source" to "screen",
                            "questions" to JsonArray(
                                listOf(
                                    obj(
                                        "header" to "Usage limit", "question" to "What do you want to do?", "multiSelect" to false,
                                        "options" to JsonArray(listOf(obj("n" to 1, "label" to "Stop and wait for limit to reset"), obj("n" to 2, "label" to "Switch to extra usage"))),
                                    ),
                                ),
                            ),
                        ),
                    ),
                )
            }
        }
        // One the fleet paused while usage is low.
        sessions.firstOrNull { (it["title"] as? JsonPrimitive)?.content == "support" }?.let {
            it["usageTier"] = JsonPrimitive(1)
            it["pausedForUsage"] = obj("since" to time(now - 1800.seconds), "until" to time(now + 4.days), "why" to "30% of the week is left")
        }
        // One that stopped to ask whether it may run a command.
        val deploy = session("server", "deploy", if (asking) "blocked" else "working", names.size + 2, 30.seconds)
        if (asking) {
            deploy["meta"] = JsonObject(
                deploy.getValue("meta").jsonObject + mapOf(
                    "prompt" to obj(
                        "id" to "ask-1", "kind" to "permission", "source" to "hook", "optionsFrom" to "screen",
                        "tool" to obj(
                            "name" to "Bash",
                            "input" to obj(
                                "command" to "cd site/content && python3 - <<'EOF'\np = 'guide.md'\ns = open(p).read()\nopen(p, 'w').write(s.replace('\$HOME', '\$\$HOME'))\nEOF\ngrep -n HOME guide.md | head",
                                "description" to "Make the guide's example read its variables at run time",
                            ),
                        ),
                        "options" to JsonArray(listOf(obj("n" to 1, "label" to "Yes"), obj("n" to 2, "label" to "No"))),
                    ),
                ),
            )
        }
        sessions += deploy
        // One on a harness the node can read and stop but not type into.
        val review = session("server", "review", "working", names.size + 3, 45.seconds)
        review["meta"] = JsonObject(
            review.getValue("meta").jsonObject + mapOf(
                "harness" to JsonPrimitive("pi"),
                "capabilities" to obj("interrupt" to true, "prompts" to obj("kinds" to JsonArray(listOf(JsonPrimitive("question")))), "transcript" to true),
            ),
        )
        sessions += review
        sessions += started
        val nodes = mutableListOf(
            obj("name" to "server", "machine" to "server", "user" to "sam", "version" to "0.4.15", "online" to true),
            obj("name" to "studio", "machine" to "studio", "user" to "sam", "version" to "0.4.13", "online" to true),
            obj("name" to "laptop", "machine" to "laptop", "user" to "sam", "version" to "0.4.12", "online" to false, "lastSeenAt" to (launched - 2.hours).toEpochMilliseconds()),
        )
        // With `-demoExtras`, one on Dana's laptop that Dana shared with Sam: of the node, its name is all that's said.
        if (options.extras) {
            sessions += mutableMapOf(
                "node" to JsonPrimitive("dana-laptop"), "sessionId" to JsonPrimitive("pairing-1"), "cwd" to JsonPrimitive("/home/dana/checkout"),
                "title" to JsonPrimitive("pairing"),
                "meta" to obj("harness" to "claude", "tab" to "pairing", "order" to 1, "status" to "idle", "running" to true, "statusChangedAt" to time(launched - 1500.seconds)),
                "mark" to obj("unread" to false, "muted" to false),
                "sharedBy" to JsonPrimitive("dana"),
            )
            nodes += obj("name" to "dana-laptop", "shared" to true)
        }
        if (blipping) {
            val at = sessions.indexOfFirst { (it["title"] as? JsonPrimitive)?.content == "onboarding" }
            if (at >= 0) {
                val it = sessions[at]
                when (options.blip) {
                    Blip.MISSING -> sessions.removeAt(at)
                    Blip.ENDED -> it["meta"] = JsonObject(it.getValue("meta").jsonObject + mapOf("running" to JsonPrimitive(false), "status" to JsonPrimitive("done")))
                    Blip.MOVED -> it["sessionId"] = JsonPrimitive("onboarding-2")
                    Blip.PLANE, null -> {}
                }
            }
        }
        return obj(
            "etag" to "e$rev",
            "nodes" to JsonArray(nodes),
            "sessions" to JsonArray(sessions.map { JsonObject(it) }),
            "view" to view, "viewRev" to viewRev,
        )
    }

    /** A long conversation with the kinds of rows a real one has: short asks, long answers, lists, code, tools. */
    private fun history(): MutableList<JsonObject> {
        val asks = listOf("Can you check why the build is slow?", "Ship it.", "What changed in the last release?", "Try again with the cache off", "Why do some rows show twice?")
        val answers = listOf(
            "The build spends most of its time linking. I moved the link step to the fast linker and it now takes **41 seconds**, down from 3 minutes.",
            "Three things changed:\n\n- The list keeps its place when older messages load.\n- Images are shown in the conversation.\n- A queued message can be sent now.\n\nNothing else is different.",
            "Here's the command I ran:\n\n```sh\ncargo build --release --timings\n```\n\nThe report is in `target/cargo-timings`. The slowest crate is the parser, which rebuilds whenever the grammar file changes, and that happens on every run because a build script touches it. I've stopped the script touching the file when nothing in it changed, and the second build is now a no-op as it should be.",
            "Done.",
            "I looked at four places this could come from and ruled out three. The remaining one is the retry loop: when the first request times out it starts a second while the first is still open, and both answers are applied. That explains the doubled rows you saw.\n\nI've made the second request wait for the first to end. A test now covers it.",
        )
        val out = mutableListOf<JsonObject>()
        val start = launched - (600 * 240).seconds
        for (i in 0 until 600) {
            val at = time(start + (i * 240).seconds)
            val id = "${i.toLong() * STEP}.0"
            out += when (i % 4) {
                0 -> obj("id" to id, "kind" to "user", "text" to asks[(i / 4) % asks.size] + (if (options.numbered) " (${i / 4 + 1})" else ""), "at" to at)
                1 -> obj("id" to id, "kind" to "tool", "at" to at, "tool" to obj("id" to "t$i", "name" to "Bash", "summary" to "cargo build --release"))
                2 -> obj("id" to id, "kind" to "result", "at" to at, "tool" to obj("id" to "t${i - 1}"), "text" to "Finished in 41.2s")
                else -> obj("id" to id, "kind" to "assistant", "text" to answers[(i / 4) % answers.size] + (if (options.numbered) "\n\nAnswer ${i / 4 + 1}." else ""), "at" to at)
            }
        }
        return out
    }

    companion object {
        private const val STEP = 1000L

        /** Where the made-up release's chart is, as the agent's message names it. */
        private const val RELEASE_CHART = "/home/sam/release/build-times.png"

        /**
         * The fleet an approver key decides for (sc-8761), as the control plane gives it with enrolment and every request:
         * a v2 decision is bound to it, so without it the phone signs nothing.
         */
        private val APPROVER_FLEET = obj("id" to "t1", "name" to "Sam's fleet")
        private const val APPROVAL_LINE = "release on studio wants a secret from 1Password"
        private const val PROPOSAL_LINE = "docs on server proposes new fleet instructions for everyone"
        private const val SENSITIVE_LINE = "ci on studio wants to use laptop's browser"
        // The same lines in pieces, as the control plane sends them with each request.
        private val APPROVAL_PARTS = parts(
            "name" to "release", "text" to " on ", "machine" to "studio", "text" to " wants a secret from 1Password",
        )
        private val PROPOSAL_PARTS =
            parts("name" to "docs", "text" to " on ", "machine" to "server", "text" to " proposes new fleet instructions for everyone")
        private val SENSITIVE_PARTS = parts(
            "name" to "ci", "text" to " on ", "machine" to "studio", "text" to " wants to use ", "machine" to "laptop", "text" to "'s ",
            "name" to "browser",
        )

        private fun parts(vararg p: Pair<String, String>) = p.map { obj("t" to it.first, "s" to it.second) }

        /** A sensitive tool's request, as the control plane writes its detail: in Fleetlayer's words only. */
        private const val SENSITIVE = "FROM FLEETLAYER: ci on studio asks to use_tool tool:browser@laptop, a sensitive tool, and isn't its owner's agent.\n\n" +
            "⚠ browser@laptop acts as sam: their signed-in sites and files. Only give it to agents you'd trust with that.\n\n" +
            "Approving lets it for 30 minutes, and its connections end then.\n"

        /** What the agent wrote with that request: kept apart, as its own words. */
        private const val SENSITIVE_WHY = "To check the invoice page still renders after today's change to how totals are rounded."

        /** The people Sam may share a session with. */
        private val PEOPLE = listOf("dana" to "Dana Reyes", "lee" to "Lee Chen", "priya" to "Priya Shah")

        /** A session share as the control plane lists it. */
        private fun share(id: String, target: String, to: String, level: ShareLevel, until: String?): JsonObject {
            val team = to.removePrefix("team:").takeIf { to.startsWith("team:") }
            val with = if (team != null) {
                obj("team" to team)
            } else {
                obj("id" to "p-$to", "handle" to to, "name" to (PEOPLE.firstOrNull { it.first == to }?.second ?: ""))
            }
            return obj(
                "id" to id, "to" to target, "with" to with, "by" to "person:sam", "at" to "2026-12-01T09:00:00Z", "until" to until,
                "session" to target.removePrefix("session:").substringBefore('@').removeSuffix("-1") + "@" + target.substringAfterLast('@'),
                "level" to level.raw, "agents" to false,
            )
        }

        /** A proposed change to the fleet's instructions, as the control plane writes its detail. */
        private val PROPOSAL = """
            FROM FLEETLAYER: docs on server proposes new fleet instructions for `everyone`, read by every agent on every machine in every session. Based on version 4 of that part.

            THE AGENT'S REASON (its own words, one line, not checked):
            Three sessions this week wrote dates as 12/03, which reads differently in different countries.

            THE CHANGE (built by Fleetlayer from the stored texts):
            --- everyone (version 4)
            +++ everyone (proposed)
            @@ -2,3 +2,4 @@
             Run the tests before you push.
            -Write dates however you like.
            +Write dates as 3 Dec 2026, never 12/03.
            +Times carry their zone.
             Ask before deleting anything.

            THE NEW TEXT IN FULL (139 bytes, about 35 tokens):
            Keep commits small.
            Run the tests before you push.
            Write dates as 3 Dec 2026, never 12/03.
            Times carry their zone.
            Ask before deleting anything.

        """.trimIndent() + "\n"

        /** A time as the control plane writes it, to the second. */
        internal fun time(instant: Instant): String = Instant.fromEpochSeconds(instant.epochSeconds).toString()
    }
}

/** An object from pairs, in order; a null value leaves its key out. */
/** The models the made-up fleet's Claude Code offers: value to name and ID. */
private val DEMO_MODELS = linkedMapOf(
    "opus" to ("Opus 5.5" to "claude-opus-5-5"),
    "fable" to ("Fable 5.2" to "claude-fable-5-2"),
    "sonnet" to ("Sonnet 5.5" to "claude-sonnet-5-5"),
    "haiku" to ("Haiku 5.5" to "claude-haiku-5-5"),
)

internal fun obj(vararg pairs: Pair<String, Any?>): JsonObject = JsonObject(
    buildMap { for ((key, value) in pairs) if (value != null) put(key, element(value)) },
)

private fun element(value: Any): JsonElement = when (value) {
    is JsonElement -> value
    is String -> JsonPrimitive(value)
    is Number -> JsonPrimitive(value)
    is Boolean -> JsonPrimitive(value)
    is List<*> -> JsonArray(value.map { it?.let(::element) ?: JsonNull })
    else -> error("not JSON: $value")
}

private fun JsonObject.str(key: String): String? = (this[key] as? JsonPrimitive)?.takeIf { it.isString }?.contentOrNull

private fun JsonObject.bool(key: String): Boolean? = (this[key] as? JsonPrimitive)?.booleanOrNull

/** Where the made-up fleet lets Sam start a session: Sam's server with room, and the studio, full and the design team's. */
/** What a computer where Claude Code has never run answers a start (sc-12519), for New Session's picture. */
private const val SETUP_REFUSAL = "Claude Code is showing its first-run setup for sam here (its theme picker), so it waits for a person: " +
    "run claude once as sam and finish it, or set \"hasCompletedOnboarding\": true in sam's ~/.claude.json. " +
    "The tmux window stays open, so someone at the computer can finish setup there"

/**
 * A fresh computer's New Session (`-demoFleet one`, sc-12517): one harness, no folders yet, so nothing to type.
 */
private val FIRST_START_OPTIONS = obj(
    "suggested" to "laptop",
    "nodes" to JsonArray(
        listOf(
            obj(
                "node" to "laptop", "harnesses" to JsonArray(listOf(JsonPrimitive("claude"))),
                "managers" to JsonArray(listOf(JsonPrimitive("tmux"))), "folders" to JsonArray(emptyList()),
                "full" to null, "room" to "0 of 8 sessions", "sessions" to 0, "maxSessions" to 8,
                "memAvailable" to 11_811_160_064L, "memTotal" to 17_179_869_184L, "ask" to false, "owner" to "yours",
                "models" to obj("claude" to JsonArray(listOf("opus", "sonnet", "haiku").map(::JsonPrimitive))),
                "defaultTabs" to obj("claude" to "claude-1"), "defaultFolder" to "~/fleetlayer/claude-1", "folderRoot" to "~/fleetlayer",
            ),
        ),
    ),
)

private val START_OPTIONS = obj(
    "suggested" to "server",
    "nodes" to JsonArray(
        listOf(
            obj(
                "node" to "server", "harnesses" to JsonArray(listOf("claude", "codex", "pi").map(::JsonPrimitive)),
                "managers" to JsonArray(listOf("herdr", "tmux").map(::JsonPrimitive)),
                "folders" to JsonArray(listOf("/home/sam/app", "/home/sam/docs", "/home/sam/site").map(::JsonPrimitive)),
                "full" to null, "room" to "4 of 12 sessions", "sessions" to 4, "maxSessions" to 12,
                "memAvailable" to 44_023_414_784L, "memTotal" to 68_719_476_736L, "ask" to false,
                "models" to obj("claude" to JsonArray(listOf("opus", "sonnet", "haiku").map(::JsonPrimitive))),
                "presets" to JsonArray(listOf(obj("name" to "Long review", "harness" to "claude", "model" to "opus", "effort" to "high"))),
                "owner" to "yours",
                // What a start with no name or folder gets (sc-12518).
                "defaultTabs" to obj("claude" to "claude-3", "codex" to "codex-1", "pi" to "pi-1"),
                "defaultFolder" to "~/fleetlayer/claude-3", "folderRoot" to "~/fleetlayer",
            ),
            obj(
                "node" to "studio", "harnesses" to JsonArray(listOf("claude", "codex").map(::JsonPrimitive)),
                "managers" to JsonArray(listOf("herdr").map(::JsonPrimitive)),
                "folders" to JsonArray(listOf("/Users/sam/code/app").map(::JsonPrimitive)),
                "full" to "6 of its 6 sessions are open (capacity.max_sessions)", "room" to "6 of 6 sessions", "sessions" to 6, "maxSessions" to 6,
                "memAvailable" to 3_221_225_472L, "memTotal" to 34_359_738_368L, "ask" to false,
                "owner" to "team:design",
                "defaultTabs" to obj("claude" to "claude-1", "codex" to "codex-2"),
                "defaultFolder" to "~/fleetlayer/claude-1", "folderRoot" to "~/fleetlayer",
            ),
        ),
    ),
)

/** Icons for server's sessions with `-demoIcons`: a letter on a colour each. */
private val DEMO_ICONS = JsonObject(
    listOf("planning" to "#3B82F6", "billing" to "#22A06B", "docs" to "#D9467E", "onboarding" to "#8B5CF6", "mobile" to "#E2832B")
        .associate { (tab, colour) -> "$tab@server" to SessionIcon(text = tab.take(1).uppercase(), colour = HexColour.parse(colour)).toJson() },
)

/** What each made-up session is doing, as the fleet's summary line says it. */
private val DEMO_DOING = mapOf(
    "planning" to "Timing the build with cargo --timings",
    "billing" to "Writing the invoice export",
    "search" to "Ranking results by how recent they are",
    "docs" to "Rewriting the install guide",
    "release" to "Done: the release notes for 0.4.15",
    "onboarding" to "Running the sign-up tests",
    "api" to "Adding paging to the sessions list",
    "mobile" to "Building the iPhone app",
    "infra" to "Moving the backups to the new bucket",
    "support" to "Answering the question about exports",
    "design" to "Drawing the settings icons",
    "deploy" to "Deploying the site",
    "review" to "Reviewing the paging change",
)
