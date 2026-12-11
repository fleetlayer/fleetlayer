package ai.fleetlayer.mobile.core

import kotlin.concurrent.Volatile
import kotlin.time.Clock
import kotlin.time.Duration
import kotlin.time.DurationUnit
import kotlin.time.Instant
import kotlin.time.Duration.Companion.seconds
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonPrimitive

/**
 * Sends what's in the outbox: each session's messages in the order they were written, one at a time, saving the
 * outbox before a message goes out and after its answer, so closing the app at any point loses and repeats nothing.
 *
 * Its operations take turns: each change to the outbox, with its save, finishes before the next starts. Only the
 * sending itself (and reading a message's pictures and files) happens outside a turn, so a message can be added or changed while
 * another is on its way. `save`, `tried` and the picture reader must not call back into the sender: they run inside a
 * turn, and would wait for it forever.
 *
 * `outbox` is what was saved last time; `save` writes it to the phone's storage.
 */
class Sender<T : Transport>(private val client: Client<T>, outbox: Outbox, private val save: suspend (Outbox) -> Unit) {
    private val mutex = Mutex()

    /** Seals each message for its session's node before it's sent (sc-10486); null sends them in the clear. */
    var sealing: SaySealing? = null

    /** Messages that were on their way when the app closed go again under their own IDs. */
    private val box: Outbox = outbox.copy().also { it.recover() }

    @Volatile
    private var shown: Outbox = box.copy()

    /** The outbox as it is now. */
    val outbox: Outbox get() = shown.copy()

    @Volatile
    private var draining = false

    /**
     * The last tries, newest last: which message, when it went out, how long its answer took and what it was. For
     * finding out why a message didn't arrive or went out more than once; `tried` is told of each.
     */
    @Volatile
    var tries: List<SayTry> = emptyList()
        private set

    private var tried: (suspend (List<SayTry>) -> Unit)? = null

    private var picture: (suspend (String) -> ByteArray?)? = null

    /** How a message's pictures and files are read from the phone's storage, by the names the outbox holds. */
    suspend fun pictures(read: suspend (String) -> ByteArray?) {
        mutex.withLock { picture = read }
    }

    /** Has every try reported as it's answered (the app writes them to a file). */
    suspend fun report(tried: suspend (List<SayTry>) -> Unit) {
        mutex.withLock { this.tried = tried }
    }

    /** A message's pictures, or null when one can't be read or isn't a picture that can be sent. */
    private suspend fun read(names: List<String>, reader: (suspend (String) -> ByteArray?)?): List<SayImage>? {
        val out = mutableListOf<SayImage>()
        for (name in names) {
            val bytes = reader?.invoke(name) ?: return null
            out.add(SayImage.from(bytes) ?: return null)
        }
        return out
    }

    /** A message's files, or null when one can't be read, is over the size a file may be, or has no name that can go. */
    private suspend fun readFiles(files: List<OutboxFile>, reader: (suspend (String) -> ByteArray?)?): List<SayFile>? {
        val out = mutableListOf<SayFile>()
        for (file in files) {
            val bytes = reader?.invoke(file.stored) ?: return null
            out.add(SayFile.from(file.name, bytes) ?: return null)
        }
        return out
    }

    /** Saves the outbox as it is now. Only inside a turn. */
    private suspend fun saved() {
        shown = box.copy()
        save(box.copy())
    }

    suspend fun enqueue(message: OutboxMessage) {
        mutex.withLock {
            box.enqueue(message)
            saved()
        }
    }

    /** A change the person makes to a waiting message (edit, discard, send anyway). */
    suspend fun change(change: (Outbox) -> Unit) {
        mutex.withLock {
            change(box)
            saved()
        }
    }

    /**
     * Sends everything that can go now. True when something is left to try again later (the session was busy, its
     * node offline, or no answer came): the app calls this again after a wait.
     */
    suspend fun drain(): Boolean {
        // One pass at a time: a second caller's messages are picked up by the pass already running.
        val first = mutex.withLock {
            if (draining) false else true.also { draining = true }
        }
        if (!first) return false
        try {
            val later = HashSet<String>()
            while (true) {
                val (message, reader) = mutex.withLock {
                    val to = box.ready.firstOrNull { it !in later } ?: return@withLock null
                    val message = box.next(to) ?: return@withLock null
                    box.sending(message.id)
                    saved()
                    message to picture
                } ?: break
                val began = Clock.System.now()
                val pictures = read(message.images ?: emptyList(), reader)
                val files = if (pictures != null) readFiles(message.files ?: emptyList(), reader) else null
                // Never sent without them: the words alone would say something else.
                val outcome = when {
                    pictures == null -> SendOutcome.Refused("A picture of this message is no longer on the phone.")
                    files == null -> SendOutcome.Refused("A file of this message is no longer on the phone.")
                    else -> when (val sealing = sealing?.seal(message, pictures, files) ?: Sealing.Clear) {
                        is Sealing.Sealed -> client.say(message, sealed = sealing.sealed)
                        Sealing.Clear -> client.say(message, pictures, files)
                        is Sealing.Refused -> SendOutcome.Refused(sealing.why)
                        is Sealing.TryLater -> SendOutcome.TryLater(sealing.why)
                    }
                }
                mutex.withLock {
                    tries = (tries + SayTry(message.id, message.to, began, Clock.System.now() - began, outcome.description)).takeLast(60)
                    tried?.invoke(tries)
                    box.record(message.id, outcome)
                    saved()
                }
                if (outcome is SendOutcome.TryLater || outcome == SendOutcome.NoAnswer) later.add(message.to)
            }
            return later.isNotEmpty()
        } finally {
            draining = false
        }
    }
}

/** One try at sending a message, as the app saw it. */
@Serializable(with = SayTry.Serializer::class)
data class SayTry(val id: String, val to: String, val at: Instant, val took: Duration, val outcome: String) {
    fun toJson(): JsonElement = jsonObjectOf(
        "id" to id.json, "to" to to.json, "at" to at.toSavedJson(), "took" to JsonPrimitive(took.toDouble(DurationUnit.SECONDS)),
        "outcome" to outcome.json,
    )

    companion object {
        fun fromJson(json: JsonElement): SayTry {
            val o = json.asObject()
            return SayTry(
                id = o.required("id") { it.asString() },
                to = o.required("to") { it.asString() },
                at = o.required("at") { it.asSavedTime() },
                took = o.required("took") { it.asDouble() }.seconds,
                outcome = o.required("outcome") { it.asString() },
            )
        }
    }

    object Serializer : JsonShapeSerializer<SayTry>("ai.fleetlayer.mobile.core.SayTry", { SayTry.fromJson(it) }, { it.toJson() })
}
