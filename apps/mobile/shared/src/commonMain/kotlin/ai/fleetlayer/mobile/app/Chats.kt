package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.AnswerDraft
import ai.fleetlayer.mobile.core.APIError
import ai.fleetlayer.mobile.core.Capabilities
import ai.fleetlayer.mobile.core.Backoff
import ai.fleetlayer.mobile.core.BlockedPrompt
import ai.fleetlayer.mobile.core.Client
import ai.fleetlayer.mobile.core.Fleet
import ai.fleetlayer.mobile.core.FormAnswer
import ai.fleetlayer.mobile.core.QueuedFormAnswer
import ai.fleetlayer.mobile.core.formKey
import ai.fleetlayer.mobile.core.Interrupted
import ai.fleetlayer.mobile.core.ItemID
import ai.fleetlayer.mobile.core.DraftFiles
import ai.fleetlayer.mobile.core.Outbox
import ai.fleetlayer.mobile.core.OutboxFile
import ai.fleetlayer.mobile.core.OutboxMessage
import ai.fleetlayer.mobile.core.PromptAnswer
import ai.fleetlayer.mobile.core.SayBackoff
import ai.fleetlayer.mobile.core.SentAnyway
import ai.fleetlayer.mobile.core.SayTry
import ai.fleetlayer.mobile.core.Sayable
import ai.fleetlayer.mobile.core.SaySealing
import ai.fleetlayer.mobile.core.Sender
import ai.fleetlayer.mobile.core.SentMessage
import ai.fleetlayer.mobile.core.Session
import ai.fleetlayer.mobile.core.SessionForm
import ai.fleetlayer.mobile.core.ShownImage
import ai.fleetlayer.mobile.core.Status
import ai.fleetlayer.mobile.core.needsYou
import ai.fleetlayer.mobile.core.Subagent
import ai.fleetlayer.mobile.core.Timeline
import ai.fleetlayer.mobile.core.TimelineRow
import ai.fleetlayer.mobile.core.Transport
import ai.fleetlayer.mobile.core.TurnEnd
import ai.fleetlayer.mobile.core.ViewSettings
import ai.fleetlayer.mobile.core.Withdrawn
import ai.fleetlayer.mobile.core.conversationRows
import ai.fleetlayer.mobile.core.pair
import ai.fleetlayer.mobile.core.sortedKeys
import ai.fleetlayer.mobile.core.spoken
import ai.fleetlayer.mobile.core.turnEnds
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlin.coroutines.cancellation.CancellationException
import kotlin.time.Clock
import kotlin.time.Duration
import kotlin.time.Duration.Companion.days
import kotlin.time.Duration.Companion.hours
import kotlin.time.Duration.Companion.milliseconds
import kotlin.time.Duration.Companion.minutes
import kotlin.time.Duration.Companion.seconds
import kotlin.time.Instant
import kotlin.time.TimeSource
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.async
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull
import kotlinx.serialization.ExperimentalSerializationApi
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

/**
 * What the phone holds of one session's conversation (or one of its subagents'). It outlives the screen that shows
 * it, so going back to a session shows what was there at once, and its newest page is kept in the fleet's
 * [PhoneStore], so the same is true after the app restarts.
 *
 * Its [timeline] is never changed in place: a change is made to a copy, which then takes its place, so whatever drew
 * the old one is drawn again.
 */
@Stable
class Conversation(val id: String) {
    /** When the control plane last answered for it, and how long that answer took. */
    var heardAt: Instant? by mutableStateOf(null)
    var took: Duration? by mutableStateOf(null)
    var timeline: Timeline by mutableStateOf(Timeline())
    /** Whether anything has been heard about it yet, from the phone's storage or the fleet. */
    var loaded: Boolean by mutableStateOf(false)
    var problem: String? by mutableStateOf(null)
    var loadingOlder: Boolean by mutableStateOf(false)
    /** The runs of tool calls the person opened. */
    var open: Set<String> by mutableStateOf(emptySet())
}

/** One thing in a conversation's list, by an ID that stays the same for as long as it's on screen. */
data class ChatEntry(val id: String, val kind: Kind) {
    sealed interface Kind {
        data class Row(val row: TimelineRow) : Kind

        /** A message sent from here that the session's timeline doesn't show yet, with where it is in the outbox (null: sent). */
        data class Mine(val message: SentMessage, val state: OutboxMessage.State?) : Kind

        /** A message waiting in the working session until the agent takes it in; `last` carries Send now. */
        data class Queued(val text: String, val last: Boolean, val images: List<String> = emptyList(), val files: List<OutboxFile> = emptyList()) : Kind

        data class Prompt(val prompt: BlockedPrompt) : Kind

        /** A question the agent asked without stopping, for this person to answer when they like. */
        data class Form(val form: SessionForm) : Kind

        /** What the fleet said about an answer just given here: its session had ended, and was resumed or couldn't be. */
        data class FormNote(val text: String) : Kind

        data object Working : Kind

        /** Under a finished turn: when it ended. */
        data class Done(val at: Instant) : Kind

        /** Where the session moved to another Claude account (sc-12967): by whom, as the control plane says, and when. */
        data class Moved(val by: String?, val at: Instant) : Kind

        data object Older : Kind
    }

    /** The ID of the message sent from this phone that this entry shows, if it's one. */
    val sentID: String? get() = if (id.startsWith("sent-")) id.removePrefix("sent-") else null
}

/** What a question shows while its answer waits for the control plane: it goes again by itself. */
/** Where a fleet's question drafts are kept ([Chats.answerDrafts]). */
internal const val ANSWER_DRAFTS_FILE = "answer-drafts"

/** How far back a session's newest page looks, in bytes of its transcript: small, so it draws fast on any link. */
internal const val NEWEST_TAIL = 96L * 1024

const val ANSWER_UNREACHED = "Not sent: your fleet couldn't be reached. Trying again."

/**
 * One fleet's conversations and what the person says in them: following a session's timeline, the outbox and its
 * sender, the messages waiting in a working session, prompts and their answers, stopping a turn, subagents. The port
 * of the iPhone app's `AppModel` (its Outbox and Conversations parts). [AppModel] makes one for the fleet it shows and
 * drops it when it shows another.
 *
 * Its state is Compose snapshot state, as [AppModel]'s is; its work runs in [scope].
 */
@Stable
class Chats(
    private val scope: CoroutineScope,
    private val client: Client<Transport>,
    private val store: PhoneStore,
    /** The pictures and files picked for messages. */
    val pictures: PictureStore,
    private val fleet: () -> Fleet,
    private val settings: () -> ViewSettings,
    private val jitter: () -> Double,
    private val clock: () -> Instant = { Clock.System.now() },
    /** The signed-in person's handle: a question addressed to someone else isn't theirs to answer. */
    private val me: String? = null,
) {
    /** What waits to be delivered, as the sender last had it. */
    var outbox: Outbox by mutableStateOf(Outbox())
        private set

    /** Messages sent from this phone that the sessions' timelines haven't all shown yet. */
    var sent: List<SentMessage> by mutableStateOf(emptyList())
        private set

    /** Each session's subagents, as last heard, by the session's ID. */
    var subagents: Map<String, List<Subagent>> by mutableStateOf(emptyMap())
        private set

    /**
     * What's typed and not yet sent in each session, by its address: kept on the phone, so it's there after leaving
     * the session or restarting the app.
     */
    var drafts: Map<String, String> by mutableStateOf(emptyMap())
        private set

    /**
     * The pictures and files picked for each session's message and not sent yet, by its address: kept with the draft,
     * so they're still there after leaving the session or restarting the app, and go with it to another session.
     */
    var draftFiles: Map<String, DraftFiles> by mutableStateOf(emptyMap())
        private set

    /**
     * What's typed and chosen in each question in Needs you, by its item's ID (sc-12201): kept on the phone as the
     * person goes, so a question withdrawn or replaced under them never takes their words with it.
     */
    var answerDrafts: Map<String, AnswerDraft> by mutableStateOf(emptyMap())
        private set

    /** A message taken back to be changed, by its session's address: the message box takes it and clears this. */
    var edits: Map<String, String> by mutableStateOf(emptyMap())

    private val conversations = HashMap<String, Conversation>()
    private val sender: Sender<Transport>
    private var sending: Job? = null
    /** Cuts the sender's wait short: something changed that may let a waiting message go now. */
    private val wake = Channel<Unit>(Channel.CONFLATED)
    private var prefetching: Job? = null
    private var savingDrafts: Job? = null

    /**
     * Answers to questions kept on the phone until their session takes them: each is written here before it's sent, so
     * one the app couldn't finish sending (no connection, the control plane restarting, the app suspended) goes again.
     */
    var queuedFormAnswers: List<QueuedFormAnswer> by mutableStateOf(emptyList())
        private set

    /** Why answers weren't taken, by their form's key ([formKey]): the question stays, with why. */
    private var formProblems: Map<String, String> by mutableStateOf(emptyMap())

    /** Kept answers whose last try couldn't reach the control plane, by key: they're sent again after a wait. */
    private var unreachedForms: Set<String> by mutableStateOf(emptySet())

    /** Questions this phone's answer was taken for, by key: they leave the lists before their session stops carrying them. */
    private var answeredForms: Set<String> by mutableStateOf(emptySet())

    /** What the fleet said about answers taken lately, by their session's address: shown in its chat for a while. */
    private var formNotes: Map<String, FormNoted> by mutableStateOf(emptyMap())
    private var sendingForms: Job? = null

    /** Messages said to a session while it was working. */
    private val saidWhileWorking = HashSet<String>()

    /** Seals each message for its session's node (sc-10486), when this phone can: [SaySealer]. */
    var sealing: SaySealing?
        get() = sender.sealing
        set(value) {
            sender.sealing = value
        }

    init {
        val saved = store.read(OUTBOX)?.let { runCatching { Outbox.fromJson(Json.parseToJsonElement(it)) }.getOrNull() } ?: Outbox()
        sender = Sender(client, saved) { store.write(OUTBOX, it.toJson().toString()) }
        outbox = sender.outbox
        sent = store.read(SENT)?.let { text ->
            runCatching { (Json.parseToJsonElement(text) as JsonArray).map { SentMessage.fromJson(it) } }.getOrNull()
        } ?: emptyList()
        drafts = store.read(DRAFTS)?.let { text ->
            runCatching { (Json.parseToJsonElement(text) as JsonObject).mapValues { (it.value as JsonPrimitive).content } }.getOrNull()
        } ?: emptyMap()
        draftFiles = store.read(DRAFT_FILES)?.let { text ->
            runCatching { (Json.parseToJsonElement(text) as JsonObject).mapValues { DraftFiles.fromJson(it.value) } }.getOrNull()
        } ?: emptyMap()
        // Old ones go: a question unanswered for a fortnight has had its chance.
        answerDrafts = store.read(ANSWER_DRAFTS)?.let { text ->
            runCatching { AnswerDraft.mapFromJson(Json.parseToJsonElement(text)) }.getOrNull()
        }.orEmpty().filterValues { clock().toEpochMilliseconds() - it.at < ANSWER_DRAFT_KEPT_MS }
        queuedFormAnswers = store.read(FORM_ANSWERS)?.let { text ->
            runCatching { (Json.parseToJsonElement(text) as JsonArray).map { QueuedFormAnswer.fromJson(it) } }.getOrNull()
        } ?: emptyList()
        // Kept from before the app last stopped: shown as not reached until a try gets through.
        unreachedForms = queuedFormAnswers.map { it.key }.toSet()
        if (queuedFormAnswers.isNotEmpty()) sendQueuedForms()
        scope.launch {
            // What each try at sending was answered, kept on the phone for finding a delivery problem.
            sender.report { tries -> store.write(TRIES, JsonArray(tries.map(SayTry::toJson)).toString()) }
            sender.pictures { pictures.read(it) }
            send()
        }
    }

    /** Stops its work; what's typed is saved now, not after the pause. */
    fun close() {
        sending?.cancel()
        sendingForms?.cancel()
        prefetching?.cancel()
        savingDrafts?.cancel()
        saveDrafts()
    }

    private fun session(id: String): Session? = fleet().sessions.firstOrNull { it.id == id }

    /**
     * A message the share sheet sent to one of this fleet's sessions, kept as if it were sent from here: the
     * conversation shows its pictures over the session's copy. Its place is found by its words. One the session
     * couldn't take yet ([SharedMessage.queued]) goes into the outbox under the same ID, to be sent as this phone's own
     * waiting messages are, with the share sheet's reason shown under it until then.
     */
    suspend fun adopt(message: SharedMessage, pictures: List<ByteArray>) {
        if (message.draft) {
            // What the share sheet couldn't send: after anything already typed there, once.
            val there = drafts[message.to].orEmpty()
            if (message.text !in there) draft(message.to, if (there.isBlank()) message.text else "$there\n\n${message.text}")
            return
        }
        if (sent.any { it.id == message.id } || outbox.messages.any { it.id == message.id }) return
        val names = pictures.mapNotNull { this.pictures.keep(it, ai.fleetlayer.mobile.core.SayImage.MAX_BYTES) }
        val images = names.ifEmpty { null }
        // A sent one's files are only named under it; a waiting one's are kept until they go. One whose bytes didn't
        // come through can't go: it's refused as one no longer on the phone, never sent without it.
        val kept = message.files.map { file ->
            val stored = if (message.queued) file.bytes?.let { this.pictures.keepFile(it) } ?: "" else ""
            OutboxFile(file.name, stored, file.size)
        }.ifEmpty { null }
        keepSent(sent + SentMessage(message.id, message.to, message.text, after = null, at = message.at, images = images, files = kept))
        if (!message.queued) return
        val waiting = OutboxMessage(
            id = message.id, to = message.to, text = message.text, createdAt = message.at, ifStatusChangedAt = null, images = images,
            unanswered = message.unanswered, waiting = message.waiting, left = message.left.takeIf { it }, files = kept,
        )
        change { it.enqueue(waiting) }
    }

    private fun keepSent(value: List<SentMessage>) {
        if (value == sent) return
        sent = value
        store.write(SENT, JsonArray(value.map { it.toJson() }).toString())
    }

    /** What's typed in a session, kept once typing pauses. */
    fun draft(address: String, text: String) {
        val next = if (text.isEmpty()) drafts - address else drafts + (address to text)
        if (next == drafts) return
        drafts = next
        savingDrafts?.cancel()
        savingDrafts = scope.launch {
            delay(400.milliseconds)
            saveDrafts()
        }
    }

    /** The pictures and files going with a session's next message; written at once, as each is picked or removed. */
    fun draftFiles(address: String, files: DraftFiles) {
        val next = if (files.isEmpty) draftFiles - address else draftFiles + (address to files)
        if (next == draftFiles) return
        draftFiles = next
        store.write(DRAFT_FILES, if (next.isEmpty()) null else JsonObject(next.mapValues { it.value.toJson() }).toString())
    }

    /** Moves what's typed for one session to another, after anything already typed there, with its pictures and files. */
    fun moveDraft(from: String, to: String) {
        if (from == to) return
        draftFiles[from]?.let { files ->
            draftFiles(to, (draftFiles[to] ?: DraftFiles()) + files)
            draftFiles(from, DraftFiles())
        }
        val text = drafts[from]?.takeIf { it.isNotEmpty() } ?: return
        val there = drafts[to].orEmpty()
        draft(to, if (there.isEmpty()) text else "$there\n\n$text")
        draft(from, "")
    }

    /**
     * What's typed and chosen in a question, kept once typing pauses; one with no words in it goes (as the dashboard
     * keeps only drafts with words). Stamped now, so old ones can go.
     */
    fun answerDraft(draft: AnswerDraft) {
        val next = if (draft.hasWords) answerDrafts + (draft.id to draft.copy(at = clock().toEpochMilliseconds())) else answerDrafts - draft.id
        if (next.keys == answerDrafts.keys && next.all { (k, v) -> answerDrafts[k]?.questions == v.questions }) return
        answerDrafts = next
        savingDrafts?.cancel()
        savingDrafts = scope.launch {
            delay(400.milliseconds)
            saveDrafts()
        }
    }

    /** A question's draft is done with: its answer was taken, it was dismissed, or the person let it go. Written at once. */
    fun dropAnswerDraft(id: String) {
        if (id !in answerDrafts) return
        answerDrafts = answerDrafts - id
        store.write(ANSWER_DRAFTS, if (answerDrafts.isEmpty()) null else AnswerDraft.mapToJson(answerDrafts).toString())
    }

    /** What's typed is written now: the app is going to the background, where it may be ended without a word. */
    fun keepDrafts() {
        savingDrafts?.cancel()
        saveDrafts()
    }

    private fun saveDrafts() {
        store.write(DRAFTS, JsonObject(drafts.mapValues { JsonPrimitive(it.value) }).toString())
        store.write(ANSWER_DRAFTS, if (answerDrafts.isEmpty()) null else AnswerDraft.mapToJson(answerDrafts).toString())
    }

    // Conversations

    private fun key(session: Session, agent: String?): String = agent?.let { "${session.id}#$it" } ?: session.id

    /** The name a conversation's newest page is kept under: the session ID's letters and digits, and a checksum of all of it. */
    private fun file(session: Session, agent: String?): String {
        val id = key(session, agent)
        var sum = 0xcbf29ce484222325uL
        for (byte in id.encodeToByteArray()) sum = (sum xor byte.toUByte().toULong()) * 0x100000001b3uL
        val safe = id.filter { it.isLetterOrDigit() && it.code < 128 }.take(40)
        return "t-$safe-${sum.toString(16)}"
    }

    fun conversation(session: Session, agent: String? = null): Conversation {
        val id = key(session, agent)
        conversations[id]?.let { return it }
        val conversation = Conversation(id)
        store.read(file(session, agent))?.let { text ->
            runCatching { Timeline.fromJson(Json.parseToJsonElement(text)) }.getOrNull()?.let {
                conversation.timeline = it
                conversation.loaded = true
            }
        }
        conversations[id] = conversation
        return conversation
    }

    private suspend fun timeline(session: Session, request: Timeline.Request, agent: String?) =
        // A small first page draws fast on any link; older pages come in bigger pieces as the reader scrolls up.
        client.timeline(
            session.address, request,
            tail = when (request) {
                Timeline.Request.Newest -> NEWEST_TAIL
                is Timeline.Request.Before -> 384L * 1024
                is Timeline.Request.After -> null
            },
            agentId = agent,
        )

    /**
     * Asks for what's new in a session's conversation (or its newest page, the first time) and keeps it. `newest`
     * asks for the newest page even when something is held, as on opening a session: a reader coming back after
     * hours elsewhere lands on the latest messages at once, not after every page in between (Nathan, 22 Dec 2026,
     * sc-13389). The held messages stay when the newest page joins them; otherwise they're dropped, and load again on
     * scrolling up. `jump` (on unless the reader has scrolled up) does the same when an answer shows the phone has
     * fallen further behind than the newest page covers.
     */
    suspend fun refresh(session: Session, agent: String? = null, newest: Boolean = false, jump: Boolean = true) {
        val conversation = conversation(session, agent)
        var fromNewest = newest
        for (attempt in 0 until 2) {
            val request = conversation.timeline.next?.takeUnless { fromNewest }?.let { Timeline.Request.After(it) } ?: Timeline.Request.Newest
            val began = TimeSource.Monotonic.markNow()
            val page = timeline(session, request, agent)
            val timeline = conversation.timeline.copy()
            val change = timeline.apply(page, request)
            if (timeline != conversation.timeline) conversation.timeline = timeline
            conversation.loaded = true
            conversation.problem = null
            conversation.heardAt = clock()
            conversation.took = began.elapsedNow()
            // The transcript was replaced: what was held is gone, so ask for its newest page.
            if (change == Timeline.Change.Reset && request != Timeline.Request.Newest) continue
            // More is waiting after this page than the newest page holds: skip to the newest rather than read on.
            if (jump && request is Timeline.Request.After && page.size - page.next > NEWEST_TAIL) {
                fromNewest = true
                continue
            }
            if (change != Timeline.Change.Unchanged && change != Timeline.Change.Stale) keep(session, agent, conversation)
            return
        }
    }

    /** Older history, a page at a time, as the reader nears the top. */
    suspend fun older(session: Session, agent: String? = null) {
        val conversation = conversation(session, agent)
        val oldest = conversation.timeline.oldest
        if (conversation.loadingOlder || !conversation.timeline.hasOlder || oldest == null) return
        conversation.loadingOlder = true
        try {
            val page = try {
                timeline(session, Timeline.Request.Before(oldest), agent)
            } catch (e: CancellationException) {
                throw e
            } catch (_: APIError) {
                return
            }
            val timeline = conversation.timeline.copy()
            timeline.apply(page, Timeline.Request.Before(oldest))
            conversation.timeline = timeline
        } finally {
            conversation.loadingOlder = false
        }
    }

    private fun keep(session: Session, agent: String?, conversation: Conversation) {
        store.write(file(session, agent), conversation.timeline.newest(250).toJson().toString())
    }

    /**
     * Keeps a conversation up to date while it's on screen: quickly while the session works, slowly otherwise. Runs
     * until it's cancelled (the screen goes) or the session is gone. `away`: the reader has scrolled up, so nothing
     * held is let go.
     */
    suspend fun follow(id: String, agent: String?, away: () -> Boolean) {
        tidySent()
        val backoff = Backoff()
        var round = 0
        while (true) {
            val session = session(id) ?: return
            val conversation = conversation(session, agent)
            // Which subagents there are changes slowly: asked on opening and every few rounds after.
            if (round % 5 == 0) scope.launch { loadSubagents(session) }
            round += 1
            try {
                // On opening, straight to the newest; after that, what's new since.
                refresh(session, agent, newest = round == 1 && !away(), jump = !away())
                // Reading the newest: what's far above isn't held on to. Scrolled up, everything stays.
                if (!away()) {
                    val trimmed = conversation.timeline.copy()
                    trimmed.trim(over = 600, to = 300)
                    if (trimmed != conversation.timeline) conversation.timeline = trimmed
                }
                backoff.succeeded()
                delay(if (session(id)?.status == Status.WORKING) 1500.milliseconds else 4.seconds)
            } catch (e: CancellationException) {
                throw e
            } catch (e: APIError) {
                conversation.problem = when (e) {
                    APIError.NodeOffline -> "Its machine is offline"
                    // Its machine has no plugin for it: the screen says so, and how to fix it
                    is APIError.Refused, APIError.NotFound -> if (session(id)?.missingPlugin == null) "Its transcript can't be read" else null
                    else -> null
                }
                delay(backoff.next(jitter()))
            }
        }
    }

    /**
     * The newest page of the sessions most likely to be opened, fetched before they are: the ones waiting on the
     * person, then the most recently changed.
     */
    fun prefetch() {
        if (prefetching != null) return
        val wanted = fleet().sessions.filter { it.running }
            .sortedWith(compareByDescending<Session> { if (it.needsYou) 1 else 0 }.thenByDescending { it.changedAt ?: Instant.DISTANT_PAST })
            .take(12)
            .filter { !conversation(it).loaded }
        if (wanted.isEmpty()) return
        prefetching = scope.launch {
            for (session in wanted) {
                try {
                    refresh(session)
                } catch (e: CancellationException) {
                    throw e
                } catch (_: APIError) {
                }
            }
            prefetching = null
        }
    }

    /** An image a message shows: tried again after a wait when there were too many at once or no connection. */
    suspend fun image(session: Session, image: ShownImage, item: ItemID, agent: String? = null): ByteArray? {
        for (wait in listOf(0, 5, 20, 60)) {
            if (wait > 0) delay(wait.seconds)
            try {
                return client.image(session.address, image, item, agent).data
            } catch (e: CancellationException) {
                throw e
            } catch (e: APIError) {
                if (e != APIError.TooManyRequests && e != APIError.Unreachable) return null
            }
        }
        return null
    }

    /** A transcript's record of one item in full, laid out to read. */
    suspend fun record(session: Session, of: ItemID, agent: String? = null): String? {
        val data = try {
            client.record(session.address, of, agent)
        } catch (e: CancellationException) {
            throw e
        } catch (_: APIError) {
            return null
        }
        val text = data.decodeToString()
        return runCatching { PRETTY.encodeToString(JsonElement.serializer(), Json.parseToJsonElement(text).sortedKeys()) }.getOrDefault(text)
    }

    /** Answers a blocked session's prompt; what went wrong, or null. */
    suspend fun answer(session: Session, prompt: BlockedPrompt, answers: List<PromptAnswer>): String? = try {
        client.answer(session.address, prompt.id, answers)
        null
    } catch (e: CancellationException) {
        throw e
    } catch (e: APIError) {
        if (e is APIError.Conflict) "That prompt is gone." else if (e.isTemporary) "Couldn't reach the session. Try again." else "Not allowed."
    }

    /** The questions on a session this person may answer, oldest first: one addressed to someone else is left out. */
    fun forms(session: Session): List<SessionForm> =
        session.forms.orEmpty().filter { it.forPerson(me) && formKey(session.address, it.id, it.version) !in answeredForms }

    /** Every question waiting for this person across these sessions: high priority first, then the oldest. */
    fun waitingForms(sessions: List<Session>): List<Pair<Session, SessionForm>> =
        sessions.flatMap { session -> forms(session).map { session to it } }.sortedWith(
            compareBy(
                { it.second.priority != "high" },
                { it.second.askedAt?.let { at -> runCatching { Instant.parse(at) }.getOrNull() } ?: Instant.DISTANT_FUTURE },
            ),
        )

    /**
     * Answers a question the agent asked without stopping: null once its session took it (the question leaves the
     * lists then, and only then), else what went wrong: refused (someone answered first, the agent changed or withdrew
     * it), or the control plane couldn't be reached, when the answer stays kept and goes again by itself.
     *
     * The answer is written to the phone before it's sent, and sent from this model's own scope: a screen that closes,
     * or a card that scrolls away, can't cancel it half-sent (sc-11445).
     */
    suspend fun answerForm(session: Session, form: SessionForm, answers: List<FormAnswer>): String? =
        actOnForm(QueuedFormAnswer(session.address, form.id, form.version, answers))

    /**
     * Dismisses a question: it ends without an answer, leaves every screen, and its asker is told. Null once it's taken or
     * kept to send (no connection), else why not (someone answered first, the agent withdrew it).
     */
    suspend fun dismissForm(session: Session, form: SessionForm): String? =
        actOnForm(QueuedFormAnswer(session.address, form.id, form.version, emptyList(), dismiss = true))

    private suspend fun actOnForm(answer: QueuedFormAnswer): String? {
        formProblems = formProblems - answer.key
        unreachedForms = unreachedForms - answer.key
        keepQueuedForms(queuedFormAnswers.filter { it.key != answer.key } + answer)
        return scope.async { settle(answer, sendForm(answer)) }.await()
    }

    /** What the fleet said about the answer last taken on this session, for ten minutes after: it was resumed, or not. */
    fun formNote(session: Session): String? =
        formNotes[session.address]?.takeIf { clock() - it.at < FORM_NOTE_SHOWN }?.text

    /** The notes about answers taken lately across these sessions, with their session: the newest first. */
    fun formNotes(sessions: List<Session>): List<Pair<Session, String>> =
        sessions.mapNotNull { s -> formNotes[s.address]?.takeIf { clock() - it.at < FORM_NOTE_SHOWN }?.let { s to it } }
            .sortedByDescending { it.second.at }
            .map { it.first to it.second.text }

    /** What happened to an answer, recorded; null once taken, else what the question shows. */
    private fun settle(answer: QueuedFormAnswer, sent: FormSent): String? = when (sent) {
        FormSent.Taken -> {
            keepQueuedForms(queuedFormAnswers.filter { it.key != answer.key })
            unreachedForms = unreachedForms - answer.key
            answeredForms = answeredForms + answer.key
            null
        }
        is FormSent.Refused -> {
            keepQueuedForms(queuedFormAnswers.filter { it.key != answer.key })
            unreachedForms = unreachedForms - answer.key
            formProblems = formProblems + (answer.key to sent.why)
            sent.why
        }
        FormSent.NoConnection -> {
            unreachedForms = unreachedForms + answer.key
            sendQueuedForms()
            ANSWER_UNREACHED
        }
    }

    /** Where this person's answer to a question stands on this phone. */
    fun formState(session: Session, form: SessionForm): FormState {
        val key = formKey(session.address, form.id, form.version)
        formProblems[key]?.let { return FormState.Refused(it) }
        if (queuedFormAnswers.none { it.key == key }) return FormState.Open
        return if (key in unreachedForms) FormState.Unreached else FormState.Sending
    }

    /** Stops trying to send a kept answer, so the question can be answered differently. */
    fun dropQueuedForm(session: Session, form: SessionForm) {
        val key = formKey(session.address, form.id, form.version)
        keepQueuedForms(queuedFormAnswers.filter { it.key != key })
        unreachedForms = unreachedForms - key
    }

    /** Where an answer stands: not sent, going now, kept after the control plane couldn't be reached, or refused. */
    sealed interface FormState {
        data object Open : FormState
        data object Sending : FormState
        data object Unreached : FormState
        data class Refused(val why: String) : FormState
    }

    private class FormNoted(val text: String, val at: Instant)

    private sealed interface FormSent {
        data object Taken : FormSent
        data class Refused(val why: String) : FormSent
        data object NoConnection : FormSent
    }

    private suspend fun sendForm(answer: QueuedFormAnswer): FormSent = try {
        val acted = client.answerForm(answer.to, answer.formId, answer.version, answer.answers, answer.dismiss)
        val from = acted.answeredFrom?.let { " from $it" } ?: ""
        when {
            acted.taken -> {
                acted.note?.let { formNotes = formNotes + (answer.to to FormNoted(it, clock())) }
                FormSent.Taken
            }
            // Its own answer or dismissal, sent again after the first try's reply was lost.
            acted.answeredBy != null && acted.answeredBy == me -> FormSent.Taken
            acted.reason == "dismissed" && acted.answeredBy != null -> FormSent.Refused("Dismissed by ${acted.answeredBy}$from.")
            acted.answeredBy != null -> FormSent.Refused("Answered by ${acted.answeredBy}$from.")
            else -> FormSent.Refused(formRefusal(acted.reason))
        }
    } catch (e: CancellationException) {
        throw e
    } catch (e: APIError) {
        when {
            e is APIError.Conflict -> FormSent.Refused("The question changed. Look again and answer.")
            e is APIError.NotFound -> FormSent.Refused("That question is gone.")
            e.isTemporary -> FormSent.NoConnection
            // Not theirs to answer (403), or an answer that doesn't fit (400): the plane says which.
            e is APIError.Refused && e.reason.isNotBlank() && e.reason.length < 200 -> FormSent.Refused(e.reason)
            else -> FormSent.Refused("That answer wasn't taken.")
        }
    }

    private fun keepQueuedForms(answers: List<QueuedFormAnswer>) {
        queuedFormAnswers = answers
        store.write(FORM_ANSWERS, if (answers.isEmpty()) null else JsonArray(answers.map { it.toJson() }).toString())
    }

    /** Sends the kept answers, trying again after a wait (2, 5, 10, 30, then every 60 seconds) while any is left. */
    private fun sendQueuedForms() {
        if (sendingForms != null) return
        sendingForms = scope.launch {
            val backoff = SayBackoff()
            while (queuedFormAnswers.isNotEmpty()) {
                delay(backoff.next())
                for (answer in queuedFormAnswers.toList()) {
                    val sent = sendForm(answer)
                    // Taken or refused meanwhile from the screen: nothing more to record.
                    if (queuedFormAnswers.none { it.key == answer.key }) continue
                    if (sent == FormSent.NoConnection) unreachedForms = unreachedForms + answer.key else settle(answer, sent)
                }
            }
            sendingForms = null
        }
    }

    /** Stops a working session's turn, as Esc does. What was waiting to be said goes the moment it's idle. */
    suspend fun stop(session: Session): String? = try {
        if (client.interrupt(session.address) == Interrupted.STOPPED) {
            wake.trySend(Unit)
            send()
        }
        null
    } catch (e: CancellationException) {
        throw e
    } catch (e: APIError) {
        refusal(e, "It can't be stopped right now.")
    }

    /**
     * Whether a message to this session waits because its input line holds text Fleetlayer didn't type there: the chat
     * offers to clear it.
     */
    fun inputLineBlocks(session: Session): Boolean =
        outbox.pending(session.address).any { it.inputLine == true && it.state == OutboxMessage.State.Queued }

    /**
     * The person's messages the session's input box holds (`leftSays`) that this phone's outbox doesn't (sc-10460):
     * one it counted as sent before the harness put it back unanswered, or one sent from another device. Oldest first.
     * Later messages wait behind them until one is sent anyway or the box is cleared.
     */
    fun heldElsewhere(session: Session): List<String> =
        session.leftSays.orEmpty().filter { id -> outbox.messages.none { it.id == id } }

    /** Send anyway for a message the outbox doesn't hold: presses Enter on the box. Null when done, else why not. */
    suspend fun sendHeld(session: Session, id: String): String? = try {
        when (val done = client.sendAnyway(session.address, id)) {
            is SentAnyway.Sent -> {
                wake.trySend(Unit)
                null
            }
            SentAnyway.Gone, SentAnyway.Nothing -> "It's no longer in the input box."
            is SentAnyway.NotYet -> done.why ?: "It can't be sent right now. Try again in a moment."
        }
    } catch (e: CancellationException) {
        throw e
    } catch (_: APIError) {
        "Couldn't reach the fleet. Try again."
    }

    /** Empties the session's input line, for the person who chose to throw away what's there, and sends what waited. */
    suspend fun clearInput(session: Session): String? = try {
        client.clearInput(session.address)
        change { o -> o.pending(session.address).forEach { o.clearInputLine(it.id) } }
        wake.trySend(Unit)
        null
    } catch (e: CancellationException) {
        throw e
    } catch (e: APIError) {
        refusal(e, "It can't be cleared right now.")
    }

    /**
     * Moves the session to another model for the person (sc-10673), which takes a few seconds: what to say after, the
     * model it's on now or why it stayed where it was.
     */
    suspend fun setModel(session: Session, choice: Capabilities.Models.Choice): ModelSet = try {
        ModelSet("Now on ${client.setModel(session.address, choice.value)?.name ?: choice.name}", changed = true)
    } catch (e: CancellationException) {
        throw e
    } catch (e: APIError) {
        ModelSet(modelRefusal(e), changed = false)
    }

    /** Renames the session's tab for the person (sc-12754): null once it's renamed, else why not. */
    suspend fun rename(session: Session, tab: String): String? = try {
        client.rename(session.address, tab)
        null
    } catch (e: CancellationException) {
        throw e
    } catch (e: APIError) {
        renameRefusal(e)
    }

    /** Types one of the session's slash commands for the person (sc-10689): what to say after, done or why not. */
    suspend fun runCommand(session: Session, command: Capabilities.Command): ModelSet = try {
        client.sessionCommand(session.address, command.command)
        ModelSet("Sent ${command.command}", changed = true)
    } catch (e: CancellationException) {
        throw e
    } catch (e: APIError) {
        ModelSet(commandRefusal(e, command.command), changed = false)
    }

    /**
     * What a refused Stop or Clear says: the node's own why when it gave one (sc-10409: "… is waiting on a prompt:
     * answer it first, so nothing was cleared"), else `otherwise`.
     */
    private fun refusal(e: APIError, otherwise: String): String = when {
        // Only a short line of words: a proxy's page in a 409 says nothing to show.
        e is APIError.Conflict -> e.reason.trim().takeIf { it.isNotEmpty() && it.length <= 200 && '\n' !in it && '<' !in it }?.let { why ->
            why.replaceFirstChar { it.uppercaseChar() }.let { if (it.endsWith('.')) it else "$it." }
        } ?: otherwise
        e.isTemporary -> "Couldn't reach the session. Try again."
        else -> "Not allowed."
    }

    /** Has a working session read what's queued in it now. */
    suspend fun sendNow(session: Session): String? {
        // Pressed before the message has reached the session: wait for it to get there first.
        for (i in 0 until 50) {
            if (outbox.pending(session.address).isEmpty()) break
            delay(200.milliseconds)
        }
        return try {
            client.sendNow(session.address)
            null
        } catch (e: CancellationException) {
            throw e
        } catch (e: APIError) {
            if (e is APIError.Conflict) "It can't take it right now." else if (e.isTemporary) "Couldn't reach the session. Try again." else "Not allowed."
        }
    }

    /** Asks which agents a session started; keeps the last answer when this one fails. */
    suspend fun loadSubagents(session: Session) {
        if (!session.listsSubagents) return
        val list = try {
            client.subagents(session.address)
        } catch (e: CancellationException) {
            throw e
        } catch (_: APIError) {
            return
        }
        if (subagents[session.id] != list) subagents = subagents + (session.id to list)
    }

    /**
     * Where a search's hit is in a session's conversation, once it's held: older pages are asked for until the hit's
     * line is, for up to 20 seconds. The ID of the entry it's in, or null.
     */
    suspend fun reach(session: Session, place: Reach): String? {
        val conversation = conversation(session, place.agent)
        val give = TimeSource.Monotonic.markNow() + 20.seconds
        while (!conversation.loaded && conversation.problem == null && give.hasNotPassedNow()) delay(100.milliseconds)
        while (conversation.timeline.hasOlder && (conversation.timeline.oldest ?: 0) > place.offset && give.hasNotPassedNow()) {
            val before = conversation.timeline.oldest
            older(session, place.agent)
            // Another load was under way: wait for it rather than asking again at once.
            if (conversation.timeline.oldest == before) delay(150.milliseconds)
        }
        var target: String? = null
        for (entry in entries(session, place.agent)) {
            val row = (entry.kind as? ChatEntry.Kind.Row)?.row ?: continue
            if (row.start <= place.offset) target = entry.id else break
        }
        return target
    }

    // Entries

    private class EntriesFor(
        val session: Session,
        val agent: String?,
        val timeline: Timeline,
        val open: Set<String>,
        val all: Boolean,
        val mine: List<SentMessage>,
        val pending: List<OutboxMessage>,
        // The questions still shown: one answered here leaves before the session stops carrying it.
        val forms: List<SessionForm>,
    ) {
        fun same(other: EntriesFor): Boolean =
            other.timeline === timeline && other.session == session && other.agent == agent && other.open == open && other.all == all &&
                other.mine == mine && other.pending == pending && other.forms == forms
    }

    private var lastEntries: Pair<EntriesFor, List<ChatEntry>>? = null

    /**
     * Everything a session's conversation shows, top to bottom. The last answer is kept with what it was made from: a
     * screen drawn again with nothing changed (a keystroke, another session's status) costs a comparison.
     */
    fun entries(session: Session, agent: String? = null): List<ChatEntry> {
        val conversation = conversation(session, agent)
        val made = EntriesFor(
            session, agent, conversation.timeline, conversation.open, settings().expandTools, sent.filter { it.to == session.address },
            outbox.pending(session.address), forms(session),
        )
        lastEntries?.let { (from, entries) -> if (from.same(made)) return entries }
        val entries = makeEntries(session, agent, conversation)
        lastEntries = made to entries
        return entries
    }

    private fun done(end: TurnEnd) = ChatEntry("done-${end.answer}", ChatEntry.Kind.Done(end.at))

    private fun makeEntries(session: Session, agent: String?, conversation: Conversation): List<ChatEntry> {
        val items = conversation.timeline.items
        val open = conversation.open
        val all = settings().expandTools
        val out = mutableListOf<ChatEntry>()
        val ends = turnEnds(items)
        if (conversation.timeline.hasOlder && items.isNotEmpty()) out += ChatEntry("older", ChatEntry.Kind.Older)
        if (agent != null) {
            // A subagent's conversation is only read: nothing is said in it from here.
            for (row in conversationRows(items, open, all)) {
                (row as? TimelineRow.Item)?.let { ends.before[it.item.id] }?.let { out += done(it) }
                out += ChatEntry(row.id, ChatEntry.Kind.Row(row))
            }
            return out
        }
        val now = clock()
        val mine = sent.filter { it.to == session.address }
        val pairs = pair(mine, items)
        // A move goes before the first thing that came after it. One older than everything loaded waits for older pages.
        val move = session.moved?.let { m -> m.date?.let { ChatEntry("moved-${m.at}", ChatEntry.Kind.Moved(m.by, it)) } }
        val firstAt = items.firstNotNullOfOrNull { it.date }
        var moving = move?.takeIf { m -> !conversation.timeline.hasOlder || (firstAt != null && firstAt <= (m.kind as ChatEntry.Kind.Moved).at) }
        fun before(at: Instant?) {
            val m = moving ?: return
            if (at != null && at > (m.kind as ChatEntry.Kind.Moved).at) {
                out += m
                moving = null
            }
        }
        for (row in conversationRows(items, open, all)) {
            // A turn that finished before this message gets its time, as Claude Code's "done 12:25 PM".
            (row as? TimelineRow.Item)?.let { ends.before[it.item.id] }?.let {
                before(it.at)
                out += done(it)
            }
            before(row.at)
            // The session's copy of a message sent from here keeps that message's place in the list.
            val id = (row as? TimelineRow.Item)?.let { pairs[it.item.id] }
            out += ChatEntry(if (id != null) "sent-$id" else row.id, ChatEntry.Kind.Row(row))
        }
        // The newest turn is done once the session has stopped.
        if (session.status == Status.IDLE || session.status == Status.DONE) ends.last?.let {
            before(it.at)
            out += done(it)
        }
        moving?.let { out += it }
        val shown = pairs.values.toSet()
        val pending = outbox.pending(session.address)
        val waiting = LinkedHashMap<String, OutboxMessage>()
        for (m in pending) if (m.id !in waiting) waiting[m.id] = m
        // What's queued in the session, in its order; one sent from here keeps its own row.
        // One the timeline already shows has been taken in (Send now), though the fleet may list it as queued a moment
        // longer: it stays in its place in the conversation, never drawn twice.
        val lines = (session.queued ?: emptyList()).filter { line -> line.messageId?.let { it in shown } != true }
        val ahead = mutableListOf<ChatEntry>()
        val queuedMine = HashSet<String>()
        for ((n, line) in lines.withIndex()) {
            val text = spoken(line.text)
            // By its ID when the fleet gives one, else by its words.
            val own = mine.firstOrNull { it.id == line.messageId && it.id !in queuedMine }
                ?: mine.firstOrNull { it.id !in shown && it.id !in queuedMine && waiting[it.id] == null && it.text == text }
            if (own != null) queuedMine += own.id
            ahead += ChatEntry(
                own?.let { "sent-${it.id}" } ?: "queued-$n-${line.at ?: ""}",
                ChatEntry.Kind.Queued(text, last = n == lines.size - 1, images = own?.images ?: emptyList(), files = own?.files ?: emptyList()),
            )
        }
        val early = mutableListOf<ChatEntry>()
        for (message in mine) {
            if (message.id in shown || message.id in queuedMine) continue
            // Sent and not in the timeline yet; one that never turns up there stops being shown after a while.
            if (waiting[message.id] == null && now - message.at > 10.minutes) continue
            // Said to a working session: it will wait in the session's queue, so it's drawn as waiting from the start,
            // not as delivered and then as waiting once the fleet says so.
            val state = waiting[message.id]?.state
            val onItsWay = state == null || state == OutboxMessage.State.Sending || state == OutboxMessage.State.Queued
            if (session.status == Status.WORKING && session.queuesWhileWorking && message.id in saidWhileWorking && onItsWay &&
                outbox.stoppedAhead(message.id) == 0 && now - message.at < 8.seconds
            ) {
                early += ChatEntry(
                    "sent-${message.id}",
                    ChatEntry.Kind.Queued(message.text, last = false, images = message.images ?: emptyList(), files = message.files ?: emptyList()),
                )
                continue
            }
            out += ChatEntry("sent-${message.id}", ChatEntry.Kind.Mine(message, state))
        }
        val known = mine.mapTo(HashSet()) { it.id }
        for (message in pending) {
            if (message.id in known) continue
            val stand = SentMessage(message.id, message.to, message.text, after = null, at = message.createdAt, images = message.images, files = message.files)
            out += ChatEntry("sent-${message.id}", ChatEntry.Kind.Mine(stand, message.state))
        }
        session.prompt?.let { out += ChatEntry("prompt-${it.id}", ChatEntry.Kind.Prompt(it)) }
        for (form in forms(session)) out += ChatEntry("form-${form.id}-${form.version}", ChatEntry.Kind.Form(form))
        formNote(session)?.let { out += ChatEntry("form-note", ChatEntry.Kind.FormNote(it)) }
        if (session.status == Status.WORKING) out += ChatEntry("working", ChatEntry.Kind.Working)
        // Send now sits under the last waiting message only, and is there as soon as the message is.
        if (early.isNotEmpty()) {
            for (i in ahead.indices) {
                val q = ahead[i].kind as? ChatEntry.Kind.Queued ?: continue
                ahead[i] = ahead[i].copy(kind = q.copy(last = false))
            }
            val last = early.last()
            early[early.lastIndex] = last.copy(kind = (last.kind as ChatEntry.Kind.Queued).copy(last = true))
        }
        return out + ahead + early
    }

    // Saying

    /** Says something to a session through the outbox; the message's ID, to follow it there. */
    fun say(text: String, to: Session, images: List<String> = emptyList(), files: List<OutboxFile> = emptyList()): String {
        val message = OutboxMessage(
            id = OutboxMessage.newID(), to = to.address, text = Sayable.normal(text), createdAt = clock(), ifStatusChangedAt = null,
            images = images.ifEmpty { null }, files = files.ifEmpty { null },
        )
        // Said while it was working, it will wait in the session's queue. Said while it was idle, it starts the
        // session's turn, and the session turning to working then says nothing about this message.
        if (to.status == Status.WORKING) saidWhileWorking += message.id
        // On screen at once, where it will stay.
        val after = conversation(to).timeline.items.lastOrNull()?.id
        keepSent(sent + SentMessage(message.id, message.to, message.text, after = after, at = message.createdAt, images = message.images, files = message.files))
        change { it.enqueue(message) }
        return message.id
    }

    /** A change to the outbox: on screen at once, then made by the sender, which saves it, and sending carries on. */
    fun change(change: (Outbox) -> Unit) {
        val shown = outbox.copy()
        change(shown)
        outbox = shown
        scope.launch {
            sender.change(change)
            send()
        }
    }

    /** Sends what can go, and tries again after a wait while something is left. */
    fun send() {
        if (sending != null) return
        sending = scope.launch {
            val backoff = SayBackoff()
            while (true) {
                val again = sender.drain()
                outbox = sender.outbox
                if (!again) break
                withTimeoutOrNull(backoff.next()) { wake.receive() }
            }
            sending = null
            // Something queued while the last pass was finishing.
            if (sender.outbox.ready.isNotEmpty()) send()
        }
    }

    /** Forgets sent messages the timelines have had for a while, and ones that were discarded. */
    fun tidySent() {
        val pending = outbox.messages.mapTo(HashSet()) { it.id }
        val now = clock()
        // One with pictures is kept as long as its session keeps them (30 days): the phone's copy is the only one the
        // conversation can show.
        val kept = sent.filter { it.id in pending || now - it.at < (if (it.images.isNullOrEmpty()) 1.hours else 30.days) }
        keepSent(kept)
        // Pictures no message holds any more go from the phone, and files once their message is delivered.
        // A draft's stay as long as the draft.
        val held = (kept.flatMap { it.images ?: emptyList() } + outbox.messages.flatMap { it.images ?: emptyList() } +
            outbox.messages.flatMap { m -> m.files?.map { it.stored } ?: emptyList() } + draftFiles.values.flatMap { it.stored }).toSet()
        pictures.tidy(held)
    }

    /**
     * Deletes a message that hasn't been delivered. One whose text may sit in the session's input line has it taken
     * back out first, so the next message can go.
     */
    fun discard(id: String) {
        val message = outbox.messages.firstOrNull { it.id == id }
        if (message == null || !outbox.mustWithdraw(id)) {
            forget(id)
            return
        }
        scope.launch {
            when (val done = withdraw(message.to, id)) {
                // Delivered after all: it's in the conversation, not here.
                Withdrawn.Clear, Withdrawn.Delivered, is Withdrawn.Unqueued -> forget(id)
                is Withdrawn.TookOut -> {
                    forget(id)
                    sayAgain(done.with, message.to)
                }
                is Withdrawn.NotYet -> change { it.note(id, done.why ?: "It's being sent right now. Try again in a moment.") }
                null -> change { it.note(id, "Couldn't reach the fleet to take it back. Try again.") }
            }
        }
    }

    private suspend fun withdraw(to: String, id: String): Withdrawn? = try {
        client.withdraw(to, id)
    } catch (e: CancellationException) {
        throw e
    } catch (_: APIError) {
        null
    }

    /**
     * Takes back a message that waits (in the outbox, or in a working session's queue) and hands its text to the
     * message box to be changed. Says why when it can't be taken back.
     */
    suspend fun edit(id: String, session: Session, shown: String): String? {
        val pending = outbox.messages.firstOrNull { it.id == id }
        if (pending != null && !outbox.mustWithdraw(id)) {
            forget(id)
            edits = edits + (session.address to pending.text)
            return null
        }
        return when (val done = withdraw(session.address, id)) {
            is Withdrawn.Unqueued -> {
                forget(id)
                edits = edits + (session.address to done.text.ifEmpty { shown })
                // The queue came out whole, and these weren't put back in it: they go again, as they were.
                for (other in done.others) say(other, session)
                null
            }
            Withdrawn.Clear -> if (pending != null) {
                forget(id)
                edits = edits + (session.address to pending.text)
                null
            } else {
                // A fleet from before queued messages could be taken back: it's with the session, and stays there.
                "The session already has it."
            }
            is Withdrawn.TookOut -> {
                forget(id)
                edits = edits + (session.address to (pending?.text ?: shown))
                sayAgain(done.with, session.address)
                null
            }
            Withdrawn.Delivered -> "The session already has it."
            is Withdrawn.NotYet -> done.why ?: "It can't be taken back right now."
            null -> "Couldn't reach the fleet."
        }
    }

    /** Messages that came out of a session's input line with another one are said again, as they were. */
    private fun sayAgain(ids: List<String>, address: String) {
        val session = fleet().session(address) ?: return
        for (id in ids) {
            val waiting = outbox.messages.firstOrNull { it.id == id }
            val was = sent.firstOrNull { it.id == id }
            val text = was?.text ?: waiting?.text ?: continue
            forget(id)
            // With what went with it: the sender refuses it, never sending the words alone, once the phone no longer
            // has a file's bytes.
            say(text, session, waiting?.images ?: was?.images ?: emptyList(), waiting?.files ?: was?.files ?: emptyList())
        }
    }

    private fun forget(id: String) {
        keepSent(sent.filter { it.id != id })
        change { it.discard(id) }
    }

    /**
     * Messages stopped because their text left in the input line was gone from there leave once their session has
     * moved on: the notice followed what the terminal said then, not what it says now.
     */
    fun settle(sessions: List<Session>) {
        val changed = sessions.mapNotNull { s -> s.changedAt?.let { s.address to it } }.toMap()
        val done = outbox.settled(changed)
        if (done.isNotEmpty()) {
            keepSent(sent.filter { it.id !in done })
            change { o -> done.forEach(o::discard) }
        }
        // Held in a session's input box: the fleet says when each was entered or cleared there (sc-10153). One entered
        // stays in the conversation as sent; the outbox lets it go.
        val before = outbox.copy()
        before.follow(sessions)
        if (before != outbox) change { it.follow(sessions) }
    }

    /**
     * Send anyway: presses Enter on the session's input box holding this stopped message, with whatever is beside it.
     * What was entered leaves the outbox as sent; a box already empty leaves it to be sent again or deleted.
     */
    fun sendAnyway(id: String) {
        val message = outbox.messages.firstOrNull { it.id == id } ?: return
        scope.launch {
            val done = try {
                client.sendAnyway(message.to, id)
            } catch (e: CancellationException) {
                throw e
            } catch (_: APIError) {
                change { it.note(id, "Couldn't reach the fleet. Try again.") }
                return@launch
            }
            when (done) {
                is SentAnyway.Sent -> change { o -> (done.with + id).toSet().forEach(o::discard) }
                SentAnyway.Gone, SentAnyway.Nothing -> change { it.gone(id) }
                is SentAnyway.NotYet -> change { it.note(id, done.why ?: "It can't be sent right now. Try again in a moment.") }
            }
        }
    }

    /** Retry: the same message again, under its own ID, so it's never typed twice. */
    fun retry(id: String) {
        change { it.retry(id) }
    }

    /** Sends a stopped message again: under a new ID when its old one is never typed again. */
    fun sendAgain(id: String) {
        val fresh = OutboxMessage.newID()
        change { it.sendAnyway(id, fresh) }
    }

    private companion object {
        const val OUTBOX = "outbox"
        const val SENT = "sent"
        const val DRAFTS = "drafts"
        const val ANSWER_DRAFTS = ANSWER_DRAFTS_FILE

        /** How long a question's draft is kept without being typed in: a week, as the dashboard keeps a withdrawn card. */
        const val ANSWER_DRAFT_KEPT_MS = 7L * 24 * 60 * 60 * 1000
        const val DRAFT_FILES = "draft-files"
        const val FORM_ANSWERS = "form-answers"
        const val TRIES = "say-tries"

        /** How long the fleet's note about a taken answer stays in its session's chat. */
        val FORM_NOTE_SHOWN = 10.minutes

        /** A record laid out as the iPhone app lays it out: two spaces, keys sorted, slashes as they are. */
        @OptIn(ExperimentalSerializationApi::class)
        val PRETTY = Json {
            prettyPrint = true
            prettyPrintIndent = "  "
        }
    }
}

/** Where a row starts in its transcript: a search's hit is in the last row that starts at or before it. */
private val TimelineRow.start: Long
    get() = when (this) {
        is TimelineRow.Item -> item.id.offset
        is TimelineRow.Folded -> fold.first.offset
        is TimelineRow.Tool -> row.call.id.offset
    }

/**
 * Whether a node of this version takes pictures with a message: from 0.4.15. An older one is refused by the control
 * plane, so the message box doesn't offer them there. A version that can't be read counts as new.
 */
fun picturesOffered(version: String?): Boolean {
    if (version == null) return false
    val parts = version.split('-')[0].split('.').map { it.toIntOrNull() }
    if (parts.size != 3 || parts.any { it == null }) return true
    val (major, minor, patch) = parts.map { it!! }
    return compareValuesBy(Triple(major, minor, patch), Triple(0, 4, 15), { it.first }, { it.second }, { it.third }) >= 0
}

/**
 * Why the agent's side refused an answer, in a sentence. The questions plugin says `changed` for an answer to a
 * version the agent has since replaced (the dashboard words it the same).
 */
internal fun formRefusal(reason: String?): String = when {
    reason == null -> "That answer wasn't taken."
    reason.contains("version", ignoreCase = true) || reason.contains("changed", ignoreCase = true) ->
        "The question changed. Look again and answer."
    reason.contains("withdrawn", ignoreCase = true) -> "The agent took that question back."
    reason.contains("dismissed", ignoreCase = true) -> "That question was dismissed."
    reason.contains("gone", ignoreCase = true) || reason.contains("expired", ignoreCase = true) -> "That question is gone."
    else -> reason
}

/** What came of moving a session to another model: the words to show, and whether it's on the one asked for. */
data class ModelSet(val said: String, val changed: Boolean)

/**
 * Why a session's model stayed as it was (sc-10673): the fleet's own words when it gave a short line (it's waiting on
 * a prompt, there's unsent text in its input box, its harness doesn't offer that model), else what went wrong.
 */
internal fun modelRefusal(e: APIError): String =
    fleetRefusal(e, "Your fleet can't change models yet.", "Its machine is offline: the model wasn't changed.", "The model wasn't changed.")

/** What a refused rename says (sc-12754), the same way. */
internal fun renameRefusal(e: APIError): String =
    fleetRefusal(e, "Your fleet can't rename sessions yet.", "Its machine is offline: it wasn't renamed.", "It wasn't renamed.")

/** What a refused slash command says (sc-10689), the same way. */
internal fun commandRefusal(e: APIError, command: String): String =
    fleetRefusal(e, "Your fleet can't run commands from here yet.", "Its machine is offline: $command wasn't sent.", "$command wasn't sent.")

private fun fleetRefusal(e: APIError, notFound: String, offline: String, otherwise: String): String {
    val why = when (e) {
        is APIError.Conflict -> e.reason
        is APIError.Refused -> e.reason
        else -> null
    }?.trim()?.takeIf { it.isNotEmpty() && it.length <= 200 && '\n' !in it && '<' !in it }
    return when {
        // As the fleet wrote it: it starts with the session's own name, which keeps its case.
        why != null -> if (why.endsWith('.')) why else "$why."
        e is APIError.NotFound -> notFound
        e is APIError.NodeOffline -> offline
        e.isTemporary -> "Couldn't reach the session. Try again."
        else -> otherwise
    }
}
