package ai.fleetlayer.mobile.core

import kotlin.time.Duration
import kotlin.time.Duration.Companion.seconds
import kotlin.time.Instant
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

/** A time as the control plane writes it (RFC 3339, with or without fractions of a second). */
fun parseTime(text: String?): Instant? {
    // Read by hand: this runs for every session each time the list is sorted or drawn.
    if (text == null || text.length < 20) return null
    val year = digitsAt(text, 0, 4)
    val month = digitsAt(text, 5, 2)
    val day = digitsAt(text, 8, 2)
    val hour = digitsAt(text, 11, 2)
    val minute = digitsAt(text, 14, 2)
    val second = digitsAt(text, 17, 2)
    if (text[4] != '-' || text[7] != '-' || text[10] != 'T' || text[13] != ':' || text[16] != ':') return null
    if (year < 0 || month !in 1..12 || day < 1 || day > daysIn(year, month) || hour !in 0..23 || minute !in 0..59 ||
        second !in 0..59
    ) {
        return null
    }
    var i = 19
    var nanos = 0
    if (text[i] == '.') {
        val start = ++i
        while (i < text.length && text[i] in '0'..'9') {
            if (i - start < 9) nanos = nanos * 10 + (text[i] - '0')
            i++
        }
        if (i == start) return null
        repeat(9 - minOf(i - start, 9)) { nanos *= 10 }
    }
    if (i >= text.length) return null
    val offset: Int
    if (text[i] == 'Z') {
        if (i + 1 != text.length) return null
        offset = 0
    } else {
        val sign = when (text[i]) {
            '+' -> 1
            '-' -> -1
            else -> return null
        }
        val hours = if (i + 3 <= text.length) digitsAt(text, i + 1, 2) else -1
        i += 3
        if (i < text.length && text[i] == ':') i++
        val minutes = if (i + 2 == text.length) digitsAt(text, i, 2) else -1
        if (hours !in 0..23 || minutes !in 0..59) return null
        offset = sign * (hours * 3600 + minutes * 60)
    }
    val seconds = daysSinceEpoch(year, month, day) * 86_400L + hour * 3600 + minute * 60 + second - offset
    return Instant.fromEpochSeconds(seconds, nanos)
}

/** The number in `count` ASCII digits at `at`, or -1. */
private fun digitsAt(text: String, at: Int, count: Int): Int {
    var n = 0
    for (k in at until at + count) {
        val c = text[k]
        if (c !in '0'..'9') return -1
        n = n * 10 + (c - '0')
    }
    return n
}

private fun daysIn(year: Int, month: Int): Int = when (month) {
    2 -> if (year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)) 29 else 28
    4, 6, 9, 11 -> 30
    else -> 31
}

/** Days from 1970-01-01 to a date of the proleptic Gregorian calendar. */
private fun daysSinceEpoch(year: Int, month: Int, day: Int): Long {
    val y = (if (month <= 2) year - 1 else year).toLong()
    val era = (if (y >= 0) y else y - 399) / 400
    val yearOfEra = y - era * 400
    val dayOfYear = (153 * (month + if (month > 2) -3 else 9) + 2) / 5 + day - 1
    val dayOfEra = yearOfEra * 365 + yearOfEra / 4 - yearOfEra / 100 + dayOfYear
    return era * 146_097 + dayOfEra - 719_468
}

/** An integer as typed: ASCII digits, after an optional sign. */
internal fun parseInteger(text: String): Long? {
    if (text.isEmpty()) return null
    val start = if (text[0] == '+' || text[0] == '-') 1 else 0
    if (start == text.length || (start until text.length).any { text[it] !in '0'..'9' }) return null
    return text.toLongOrNull()
}

/** The first `count` characters a reader sees. */
internal fun String.prefixCharacters(count: Int): String {
    var end = 0
    repeat(count) { if (end < length) end = clusterEnd(end) }
    return substring(0, end)
}

/** An agent's status, as its session manager reports it. */
@Serializable(with = Status.Serializer::class)
enum class Status(val raw: String) {
    IDLE("idle"), DONE("done"), WORKING("working"), BLOCKED("blocked"), UNKNOWN("unknown");

    companion object {
        /** A word this version doesn't know is `UNKNOWN`. */
        fun fromJson(json: JsonElement): Status = json.asString().let { raw -> entries.firstOrNull { it.raw == raw } ?: UNKNOWN }
    }

    object Serializer : JsonShapeSerializer<Status>("ai.fleetlayer.mobile.core.Status", { Status.fromJson(it) }, { JsonPrimitive(it.raw) })
}

/** What this person has marked on a session, as the control plane works it out. */
@Serializable(with = SessionMark.Serializer::class)
data class SessionMark(val unread: Boolean = false, val muted: Boolean = false) {
    fun toJson(): JsonElement = jsonObjectOf("unread" to unread.json, "muted" to muted.json)

    companion object {
        /** Both must be there. */
        fun fromJson(json: JsonElement): SessionMark {
            val o = json.asObject()
            return SessionMark(unread = o.required("unread") { it.asBoolean() }, muted = o.required("muted") { it.asBoolean() })
        }
    }

    object Serializer : JsonShapeSerializer<SessionMark>("ai.fleetlayer.mobile.core.SessionMark", { SessionMark.fromJson(it) }, { it.toJson() })
}

/** One session in `GET /v1/fleet`, as this person may see it. */
data class Session(
    val node: String,
    val sessionId: String,
    val title: String? = null,
    val cwd: String? = null,
    val harness: String? = null,
    val tab: String? = null,
    /** Its place in its session manager's own list, when the manager gives one. */
    val order: Int? = null,
    val status: Status = Status.UNKNOWN,
    val statusChangedAt: String? = null,
    val running: Boolean = true,
    /**
     * The session has ended (the plane set `ended`): it's still listed while it has questions waiting, which outlive it.
     * Answering one resumes it.
     */
    val ended: Boolean = false,
    /** What it is waiting for the person to answer, when it's blocked on a prompt. */
    val prompt: BlockedPrompt? = null,
    /** The latest summary line, when the fleet makes them. */
    val summary: String? = null,
    /** The latest summary's sealed envelope, when the fleet seals them (docs/envelopes.md): opened on this device if it's a reader. */
    val sealedSummary: JsonElement? = null,
    /**
     * Its names (tab, title, folder) sealed to its owner's devices, when its node seals them (sc-10459): opened on this
     * device if it's a reader. Its clear names aren't shown then.
     */
    val sealedDirectory: JsonElement? = null,
    val mark: SessionMark = SessionMark(),
    /** What's typed ahead in it and not yet taken in, oldest first; null when its harness doesn't say. */
    val queued: List<QueuedMessage>? = null,
    /** Why it should be restarted to pick up a change (a newer Claude Code, Fleetlayer's tools), in words (sc-10469). */
    val restartNeeded: List<String> = emptyList(),
    /** What its node would carry out for it; null from a node that doesn't say yet (before 0.4.22). */
    val capabilities: Capabilities? = null,
    /** The model it's on, as its node reports it (sc-10673); null while the node doesn't know. Never guessed. */
    val model: SessionModel? = null,
    /** Its usage tier (1 pauses first), when the person gave it one. */
    val usageTier: Int? = null,
    /** Set while it's paused because usage ran low. */
    val pausedForUsage: UsagePause? = null,
    /**
     * Who shared it with the person, when it's on a node they can't see (sc-9065): a handle, or for an agent's share
     * its node's owner (a handle or `team:<name>`).
     */
    val sharedBy: String? = null,
    /**
     * The plane is keeping its row while its node or the plane reconnects: what it says is as last heard, and it may well
     * be back. Null from a plane that drops such rows instead.
     */
    val reconnecting: Boolean? = null,
    /** The person's messages held in its input box now, by ID (sc-10153): Send anyway can enter them. */
    val leftSays: List<String>? = null,
    /** Held messages resolved in the last 10 minutes, by ID: `sent`, or `gone` (cleared there without being sent). */
    val resolvedSays: Map<String, String>? = null,
    /** Questions the agent asked without stopping, oldest first (sc-10149): it keeps working while they wait. */
    val forms: List<SessionForm>? = null,
    /** Its latest move to another Claude account (sc-12967), kept while the control plane keeps the event (7 days). */
    val moved: Move? = null,
) {
    val hasPrompt: Boolean get() = prompt != null

    val id: String get() = "$sessionId@$node"

    /** The name a person knows it by: its tab, its title, or the start of its ID. */
    val name: String get() = tab ?: title ?: sessionId.prefixCharacters(8)

    /** How to address it: `<tab or ID>@<node>`. */
    val address: String get() = "${tab ?: sessionId}@$node"

    val changedAt: Instant? get() = parseTime(statusChangedAt)

    /** A move to another Claude account: when, and by whom (`account rotation`, as the control plane's event says). */
    data class Move(val at: String, val by: String? = null) {
        val date: Instant? get() = parseTime(at)

        companion object {
            fun fromJson(json: JsonElement): Move {
                val o = json.asObject()
                return Move(at = o.required("at") { it.asString() }, by = o.optional("by") { it.asString() }?.takeIf { it.isNotBlank() })
            }
        }
    }

    data class UsagePause(
        val since: String? = null,
        /** When it's expected to carry on, when the control plane can tell. */
        val until: String? = null,
        val why: String? = null,
    ) {
        val resumes: Instant? get() = parseTime(until)

        companion object {
            fun fromJson(json: JsonElement): UsagePause {
                val o = json.asObject()
                return UsagePause(
                    since = o.optional("since") { it.asString() },
                    until = o.optional("until") { it.asString() },
                    why = o.optional("why") { it.asString() },
                )
            }
        }
    }

    // With no capabilities at all (an older node) each of these answers as the app always behaved.

    /** Whether a message can be said to it from here. */
    val takesMessages: Boolean get() = capabilities?.let { it.say != null } ?: true

    /** Whether pictures can go with a message; null when its node doesn't say, and its version decides. */
    val takesPictures: Boolean? get() = capabilities?.let { it.say?.pictures != null }

    /** Whether files of any kind can go with a message: only when its node says so (an older one would drop them). */
    val takesFiles: Boolean get() = capabilities?.say?.files != null

    val canBeStopped: Boolean get() = capabilities?.let { it.interrupt == true } ?: true
    val queueCanBeEdited: Boolean get() = capabilities?.let { it.queue?.edit == true } ?: true
    val queueCanBeSentNow: Boolean get() = capabilities?.let { it.queue?.sendNow == true } ?: true

    /** Whether its prompts can be answered from here, or only read. */
    val promptsCanBeAnswered: Boolean get() = capabilities?.let { it.prompts?.answer != null } ?: true

    /** Whether this prompt can be answered from here: its session answers prompts, and of this kind. */
    fun canAnswer(prompt: BlockedPrompt): Boolean {
        if (!promptsCanBeAnswered) return false
        val only = capabilities?.prompts?.answer?.only
        if (only.isNullOrEmpty()) return true
        return prompt.kind.raw in only
    }

    /** Whether its node takes one answer per question for a form of several (an older node says nothing: it does). */
    val answersSeveralQuestions: Boolean get() = capabilities?.prompts?.answer?.let { it.multiQuestion == true } ?: true

    /** Whether it takes several picks for one question. */
    val answersMultipleChoice: Boolean get() = capabilities?.prompts?.answer?.let { it.multiSelect == true } ?: true

    /** Whether it takes free text where a question offers it ("Type something"). */
    val answersOther: Boolean get() = capabilities?.prompts?.answer?.let { it.other == true } ?: true

    /** Whether it takes free text on a multiple choice too: only when its node says so (an older one refuses it). */
    val answersOtherOnMultipleChoice: Boolean get() = capabilities?.prompts?.answer?.multiSelectOther == true

    /** Whether every question of this prompt can be answered from here, as asked. */
    fun canAnswerAll(prompt: BlockedPrompt): Boolean = canAnswer(prompt) &&
        (prompt.questions.size <= 1 || answersSeveralQuestions) &&
        (prompt.questions.none { it.multiSelect == true } || answersMultipleChoice)

    val listsSubagents: Boolean get() = capabilities?.let { it.subagents == true } ?: true
    val hasTranscript: Boolean get() = capabilities?.let { it.transcript == true } ?: true

    /** Why its transcript, messages and approvals can't reach Fleetlayer: its machine has no plugin for its harness. */
    val missingPlugin: String? get() = capabilities?.missingPlugin

    /**
     * Whether a message said while it works waits in its queue (drawn as waiting). One that takes it into its running
     * turn at once ("steer") has it drawn as sent; a node that doesn't say queues.
     */
    val queuesWhileWorking: Boolean
        get() = (capabilities?.say?.whileWorking ?: Capabilities.Say.WhileWorking.QUEUE) == Capabilities.Say.WhileWorking.QUEUE

    /** The most pictures one message to it may carry. */
    val mostPictures: Int get() = maxOf(1, capabilities?.say?.pictures?.max ?: SayImage.MOST)

    /** The most bytes one picture may be, so that as many as it takes always fit in one message. */
    val pictureBytes: Int
        get() {
            val pictures = capabilities?.say?.pictures
            return maxOf(1, minOf(pictures?.maxBytes ?: SayImage.MAX_BYTES, (pictures?.totalBytes ?: SayImage.MAX_TOTAL) / mostPictures))
        }

    /** The most files one message to it may carry: none when it takes no files. */
    val mostFiles: Int get() = capabilities?.say?.files?.let { maxOf(1, it.max ?: SayFile.MOST) } ?: 0

    /** The most bytes one file may be. */
    val fileBytes: Int get() = maxOf(1, capabilities?.say?.files?.maxBytes ?: SayFile.MAX_BYTES)

    /** The most bytes a message's pictures and files may come to together. */
    val attachedBytes: Int get() = maxOf(1, capabilities?.say?.files?.totalBytes ?: SayImage.MAX_TOTAL)

    companion object {
        fun fromJson(json: JsonElement): Session {
            val c = json.asObject()
            val node = c.required("node") { it.asString() }
            val sessionId = c.required("sessionId") { it.asString() }
            val title = c.optional("title") { it.asString() }
            val cwd = c.optional("cwd") { it.asString() }
            val mark = c.optional("mark") { SessionMark.fromJson(it) } ?: SessionMark()
            val usageTier = lenient { c.optional("usageTier") { it.asInt() } }
            val pausedForUsage = lenient { c.optional("pausedForUsage") { UsagePause.fromJson(it) } }
            val sharedBy = lenient { c.optional("sharedBy") { it.asString() } }?.takeIf { it.isNotEmpty() }
            // A summary is a line of text, or an object holding one (the control plane's: `sentence`). A sealed one says
            // only "Sealed" outside its envelope: no line until this device opens it.
            val summaryValue = c["summary"]
            val sealedSummary = (summaryValue as? JsonObject)?.get("sealed")?.takeIf { it is JsonObject }
            val summary = lenient { c.optional("summary") { it.asString() } }
                ?: (summaryValue as? JsonObject)?.takeIf { sealedSummary == null }?.let { s ->
                    listOf("text", "line", "summary", "sentence").firstNotNullOfOrNull { key -> lenient { s.required(key) { it.asString() } } }
                }
            val sealedDirectory = c["directory"]?.takeIf { it !is JsonNull }
            val ended = c["ended"].let { it != null && it !is JsonNull }
            val reconnecting = lenient { c.optional("reconnecting") { it.asBoolean() } }
            // Set by the control plane, beside `sharedBy`; one this version can't read is left out.
            val moved = lenient { c.optional("moved") { Move.fromJson(it) } }?.takeIf { it.date != null }
            val m = c["meta"] as? JsonObject
                ?: return Session(
                    node = node, sessionId = sessionId, title = title, cwd = cwd, running = !ended, ended = ended, summary = summary,
                    sealedSummary = sealedSummary, sealedDirectory = sealedDirectory, mark = mark, usageTier = usageTier, pausedForUsage = pausedForUsage, sharedBy = sharedBy, reconnecting = reconnecting,
                    moved = moved,
                )
            return Session(
                node = node,
                sessionId = sessionId,
                title = title,
                cwd = cwd,
                harness = m.optional("harness") { it.asString() },
                tab = m.optional("tab") { it.asString() },
                order = m.optional("order") { it.asInt() },
                status = m.optional("status") { Status.fromJson(it) } ?: Status.UNKNOWN,
                statusChangedAt = m.optional("statusChangedAt") { it.asString() },
                running = (m.optional("running") { it.asBoolean() } ?: true) && !ended,
                ended = ended,
                prompt = lenient { m.optional("prompt") { BlockedPrompt.fromJson(it) } },
                summary = summary,
                sealedSummary = sealedSummary,
                sealedDirectory = sealedDirectory,
                mark = mark,
                queued = lenient { m.optional("queued") { q -> q.asList { QueuedMessage.fromJson(it) } } },
                restartNeeded = lenient { m.optional("restartNeeded") { l -> l.asList { it.asString() } } }.orEmpty(),
                capabilities = lenient { m.optional("capabilities") { Capabilities.fromJson(it) } },
                model = lenient { m.optional("model") { SessionModel.fromJson(it) } },
                usageTier = usageTier,
                pausedForUsage = pausedForUsage,
                sharedBy = sharedBy,
                reconnecting = reconnecting,
                leftSays = lenient { m.optional("leftSays") { list -> list.asList { held -> held.asObject().required("messageId") { it.asString() } } } },
                resolvedSays = lenient {
                    m.optional("resolvedSays") { list ->
                        list.asList { r -> r.asObject().let { o -> o.required("messageId") { it.asString() } to o.required("how") { it.asString() } } }.toMap()
                    }
                },
                // Each read on its own: one this version can't read doesn't hide the others.
                forms = (m["forms"] as? JsonArray)?.mapNotNull { f -> lenient { SessionForm.fromJson(f) } }?.ifEmpty { null },
                moved = moved,
            )
        }
    }
}

/**
 * The model a session is on (sc-10673): `name` to show, `id` the harness's own ID when known, `value` the entry of
 * [Capabilities.Models] it is, when it's one of those on offer.
 */
data class SessionModel(val name: String, val id: String? = null, val value: String? = null) {
    companion object {
        fun fromJson(json: JsonElement): SessionModel {
            val o = json.asObject()
            return SessionModel(
                name = o.required("name") { it.asString() },
                id = o.optional("id") { it.asString() },
                value = o.optional("value") { it.asString() },
            )
        }
    }
}

/**
 * What a session's node would carry out for it, by its harness, its session manager and the node's settings. A member
 * that's missing, or false, isn't supported.
 */
data class Capabilities(
    val say: Say? = null,
    val queue: Queue? = null,
    val interrupt: Boolean? = null,
    val prompts: Prompts? = null,
    val commands: Boolean? = null,
    val subagents: Boolean? = null,
    val transcript: Boolean? = null,
    /** Its machine runs no plugin for its harness, though Fleetlayer has one: why, and how to fix it (sc-12591). */
    val missingPlugin: String? = null,
    /** The models its person can move it to from outside (sc-10673); null when its model can't be changed that way. */
    val model: Models? = null,
    /** The slash commands its person can type in from a menu (sc-10689); empty when there are none. */
    val commandList: List<Command> = emptyList(),
    /** Its tab can be renamed from here (sc-12754): its session manager renames tabs. */
    val rename: Boolean? = null,
) {
    /** A slash command as it's typed (`/compact`), and a few words on what it does. */
    data class Command(val command: String, val description: String? = null) {
        companion object {
            fun fromJson(json: JsonElement): Command = json.asObject().let { o ->
                Command(o.required("command") { it.asString() }, o.optional("description") { it.asString() }?.takeIf { it.isNotBlank() })
            }
        }
    }

    data class Models(val models: List<Choice>) {
        /** One model on offer: `value` is what's sent to choose it, `name` what's shown. */
        data class Choice(val value: String, val name: String)

        companion object {
            fun fromJson(json: JsonElement): Models = Models(
                json.asObject().required("models") { list ->
                    list.asList { c -> c.asObject().let { o -> Choice(o.required("value") { it.asString() }, o.required("name") { it.asString() }) } }
                },
            )
        }
    }

    data class Say(
        val whileWorking: WhileWorking? = null,
        val multiline: Boolean? = null,
        val pictures: Pictures? = null,
        val files: Files? = null,
    ) {
        /** What happens to a message said while it works: it waits its turn, it's taken in at once, or it's refused. */
        enum class WhileWorking(val raw: String) {
            QUEUE("queue"), STEER("steer"), WAIT("wait");

            companion object {
                /** A word this version doesn't know is `WAIT`. */
                fun fromJson(json: JsonElement): WhileWorking = json.asString().let { raw -> entries.firstOrNull { it.raw == raw } ?: WAIT }
            }
        }

        data class Pictures(val max: Int? = null, val maxBytes: Int? = null, val totalBytes: Int? = null, val types: List<String>? = null) {
            companion object {
                fun fromJson(json: JsonElement): Pictures {
                    val o = json.asObject()
                    return Pictures(
                        max = o.optional("max") { it.asInt() },
                        maxBytes = o.optional("maxBytes") { it.asInt() },
                        totalBytes = o.optional("totalBytes") { it.asInt() },
                        types = o.optional("types") { t -> t.asList { it.asString() } },
                    )
                }
            }
        }

        /** Files of any kind with a message: how many, how big each, and how big with the pictures together. */
        data class Files(val max: Int? = null, val maxBytes: Int? = null, val totalBytes: Int? = null) {
            companion object {
                fun fromJson(json: JsonElement): Files {
                    val o = json.asObject()
                    return Files(
                        max = o.optional("max") { it.asInt() },
                        maxBytes = o.optional("maxBytes") { it.asInt() },
                        totalBytes = o.optional("totalBytes") { it.asInt() },
                    )
                }
            }
        }

        companion object {
            fun fromJson(json: JsonElement): Say {
                val o = json.asObject()
                return Say(
                    whileWorking = o.optional("whileWorking") { WhileWorking.fromJson(it) },
                    multiline = o.optional("multiline") { it.asBoolean() },
                    pictures = o.optional("pictures") { Pictures.fromJson(it) },
                    files = o.optional("files") { Files.fromJson(it) },
                )
            }
        }
    }

    data class Queue(val edit: Boolean? = null, val sendNow: Boolean? = null) {
        companion object {
            fun fromJson(json: JsonElement): Queue {
                val o = json.asObject()
                return Queue(edit = o.optional("edit") { it.asBoolean() }, sendNow = o.optional("sendNow") { it.asBoolean() })
            }
        }
    }

    data class Prompts(
        val kinds: List<String>? = null,
        /** Missing: its prompts are shown, and answered in its terminal. */
        val answer: Answer? = null,
    ) {
        data class Answer(
            val multiSelect: Boolean? = null,
            val multiQuestion: Boolean? = null,
            val other: Boolean? = null,
            /** Free text on a multiple choice too, with or without its picks. */
            val multiSelectOther: Boolean? = null,
            /** The only kinds that can be answered from elsewhere; missing or empty, every kind it shows. */
            val only: List<String>? = null,
        ) {
            companion object {
                fun fromJson(json: JsonElement): Answer {
                    val o = json.asObject()
                    return Answer(
                        multiSelect = o.optional("multiSelect") { it.asBoolean() },
                        multiQuestion = o.optional("multiQuestion") { it.asBoolean() },
                        other = o.optional("other") { it.asBoolean() },
                        multiSelectOther = o.optional("multiSelectOther") { it.asBoolean() },
                        only = o.optional("only") { k -> k.asList { it.asString() } },
                    )
                }
            }
        }

        companion object {
            fun fromJson(json: JsonElement): Prompts {
                val o = json.asObject()
                return Prompts(kinds = o.optional("kinds") { k -> k.asList { it.asString() } }, answer = o.optional("answer") { Answer.fromJson(it) })
            }
        }
    }

    companion object {
        fun fromJson(json: JsonElement): Capabilities {
            val o = json.asObject()
            return Capabilities(
                say = o.optional("say") { Say.fromJson(it) },
                queue = o.optional("queue") { Queue.fromJson(it) },
                interrupt = o.optional("interrupt") { it.asBoolean() },
                prompts = o.optional("prompts") { Prompts.fromJson(it) },
                commands = o.optional("commands") { it.asBoolean() },
                subagents = o.optional("subagents") { it.asBoolean() },
                transcript = o.optional("transcript") { it.asBoolean() },
                missingPlugin = o.optional("missingPlugin") { it.asString() }?.takeIf { it.isNotBlank() },
                model = lenient { o.optional("model") { Models.fromJson(it) } }?.takeIf { it.models.isNotEmpty() },
                // One the phone can't read is left out, never the whole list; only commands as typed, with no arguments.
                commandList = lenient { o.optional("commandList") { it.asList { c -> lenient { Command.fromJson(c) } } } }.orEmpty()
                    .filterNotNull().filter { it.command.startsWith("/") && it.command.none(Char::isWhitespace) }.distinctBy { it.command },
                rename = o.optional("rename") { it.asBoolean() },
            )
        }
    }
}

/** A message waiting in a working session until the agent takes it in. */
@Serializable(with = QueuedMessage.Serializer::class)
data class QueuedMessage(
    val text: String,
    val at: String? = null,
    /** `person:<handle>` when Fleetlayer typed it for someone; null when it was typed in the terminal. */
    val from: String? = null,
    /** The ID its sender gave it, when it was said through Fleetlayer (from 0.4.16). */
    val messageId: String? = null,
) {
    fun toJson(): JsonElement = jsonObjectOf("text" to text.json, "at" to at.json, "from" to from.json, "messageId" to messageId.json)

    companion object {
        fun fromJson(json: JsonElement): QueuedMessage {
            val o = json.asObject()
            return QueuedMessage(
                text = o.required("text") { it.asString() },
                at = o.optional("at") { it.asString() },
                from = o.optional("from") { it.asString() },
                messageId = o.optional("messageId") { it.asString() },
            )
        }
    }

    object Serializer : JsonShapeSerializer<QueuedMessage>("ai.fleetlayer.mobile.core.QueuedMessage", { QueuedMessage.fromJson(it) }, { it.toJson() })
}

/** The start of the ID the node gives Claude Code's usage-limit menu ([BlockedPrompt.isUsageLimit]). */
const val USAGE_LIMIT_PROMPT = "screen-limit-"

/** What a blocked session is waiting for: a question with options, a permission to run a tool, or a plan to approve. */
data class BlockedPrompt(
    val id: String,
    val kind: Kind = Kind.OTHER,
    val at: String? = null,
    /** `hook` (the harness said so) or `screen` (read off the terminal: less sure). */
    val source: String? = null,
    val questions: List<Question> = emptyList(),
    val tool: Tool? = null,
    val plan: String? = null,
    val options: List<Option> = emptyList(),
) {
    /**
     * Claude Code's usage-limit menu, read off the screen ("What do you want to do?" when every account is spent): it
     * waits on nobody, so it's never a Needs you (sc-12808). Read off the screen, a question, and the node's ID for it;
     * a permission prompt never counts, whatever its ID. The same rule as the control plane's `is_usage_limit_prompt`.
     */
    val isUsageLimit: Boolean get() = source == "screen" && kind == Kind.QUESTION && id.startsWith(USAGE_LIMIT_PROMPT)

    enum class Kind(val raw: String) {
        QUESTION("question"), PERMISSION("permission"), PLAN("plan"), OTHER("other");

        companion object {
            /** A word this version doesn't know is `OTHER`. */
            fun fromJson(json: JsonElement): Kind = json.asString().let { raw -> entries.firstOrNull { it.raw == raw } ?: OTHER }
        }
    }

    data class Option(
        val n: Int,
        val label: String,
        val description: String? = null,
        /** What it would look like (a mock-up, a snippet), in a fixed-width box, when the asker gave one. */
        val preview: String? = null,
    ) {
        val id: Int get() = n

        /** A plan's option that takes written feedback: "Tell Claude what to change". */
        val takesFeedback: Boolean get() = label.startsWith("Tell Claude")

        /** A permission prompt's "No, and tell Claude what to do differently": the words follow as a message. */
        val refusesWithWords: Boolean get() = label.startsWith("No, and tell")

        companion object {
            fun fromJson(json: JsonElement): Option {
                val o = json.asObject()
                return Option(
                    n = o.required("n") { it.asInt() },
                    label = o.required("label") { it.asString() },
                    description = o.optional("description") { it.asString() },
                    preview = o.optional("preview") { it.asString() }?.takeIf { it.isNotBlank() },
                )
            }
        }
    }

    data class Question(
        val header: String? = null,
        val question: String,
        val multiSelect: Boolean? = null,
        val options: List<Option>,
        /** The option that takes free text, when there is one. */
        val other: Int? = null,
    ) {
        companion object {
            fun fromJson(json: JsonElement): Question {
                val o = json.asObject()
                return Question(
                    header = o.optional("header") { it.asString() },
                    question = o.required("question") { it.asString() },
                    multiSelect = o.optional("multiSelect") { it.asBoolean() },
                    options = o.required("options") { list -> list.asList { Option.fromJson(it) } },
                    other = o.optional("other") { it.asInt() },
                )
            }
        }
    }

    /** The tool call a permission prompt asks about: its name, and what of its input a person reads to decide. */
    data class Tool(
        val name: String,
        /** What the call does, whatever its harness calls it. Null from a node that doesn't say yet. */
        val kind: ToolKind? = null,
        /** A shell command, whole, as the harness would run it. */
        val command: String? = null,
        /** The harness's own line about what the call is for. */
        val description: String? = null,
        /** The file a call reads or changes. */
        val file: String? = null,
        /** The page a call opens. */
        val url: String? = null,
        /** The MCP server's tool, when it is one. */
        val mcp: MCPTool? = null,
        /** The start of an input too long to send whole. */
        val preview: String? = null,
    ) {
        /**
         * What the call is, in a few words: "Bash command", "Shell command", "Change notes.md", "Read notes.md",
         * "Open example.com", "fleetlayer: me", else the tool's name. By the node's kind when it gives one, else by the
         * harness's name for the tool.
         */
        val title: String
            get() {
                val named = file?.let { f -> if (f.isEmpty()) null else f.split('/').lastOrNull { it.isNotEmpty() } ?: f }
                if (name == "Bash" || (name.isEmpty() && kind == null && command != null)) return "Bash command"
                when (kind) {
                    ToolKind.SHELL -> return "Shell command"
                    ToolKind.EDIT -> return named?.let { "Change $it" } ?: "File change"
                    ToolKind.READ -> return named?.let { "Read $it" } ?: "Read a file"
                    ToolKind.WEB -> {
                        if (url.isNullOrEmpty()) return "Web search"
                        return "Open ${urlHost(url) ?: url}"
                    }
                    ToolKind.SEARCH -> return "Search"
                    ToolKind.AGENT -> return "Start a subagent"
                    ToolKind.OTHER, null -> {}
                }
                if (mcp != null) return mcp.label
                if (runsShell(name)) return "Shell command"
                if (named != null) return "${if (name == "apply_patch") "Change" else name} $named"
                if (name == "apply_patch") return "File change"
                return name.ifEmpty { "Tool call" }
            }

        /** What it would run, change or open, to read before answering. */
        val detail: String? get() = listOf(command, file, url, preview).firstOrNull { !it.isNullOrEmpty() }

        companion object {
            fun fromJson(json: JsonElement): Tool {
                val c = json.asObject()
                val name = c.optional("name") { it.asString() } ?: ""
                fun said(key: String) = lenient { c.optional(key) { it.asString() } }
                var command = said("command")
                var description = said("description")
                var file = said("file")
                val url = said("url")
                val kind = lenient { c.optional("kind") { ToolKind.fromJson(it) } }
                val mcp = lenient { c.optional("mcp") { MCPTool.fromJson(it) } }
                // What the node didn't say itself (a node before kinds), read from the harness's input.
                val input = c["input"] as? JsonObject
                    ?: return Tool(name, kind, command, description, file, url, mcp)
                fun text(key: String) = lenient { input.optional(key) { it.asString() } }
                command = command ?: text("command")
                description = description ?: text("description")
                file = file ?: text("file_path") ?: text("path")
                return Tool(name, kind, command, description, file, url, mcp, preview = text("preview"))
            }
        }
    }

    companion object {
        fun fromJson(json: JsonElement): BlockedPrompt {
            val c = json.asObject()
            return BlockedPrompt(
                id = c.required("id") { it.asString() },
                kind = c.optional("kind") { Kind.fromJson(it) } ?: Kind.OTHER,
                at = c.optional("at") { it.asString() },
                source = c.optional("source") { it.asString() },
                questions = c.optional("questions") { list -> list.asList { Question.fromJson(it) } } ?: emptyList(),
                tool = c.optional("tool") { Tool.fromJson(it) },
                plan = c.optional("plan") { it.asString() },
                options = c.optional("options") { list -> list.asList { Option.fromJson(it) } } ?: emptyList(),
            )
        }
    }
}

/** The host of a URL (`https://example.com/docs` gives `example.com`), or null when it names none. */
internal fun urlHost(url: String): String? {
    val colon = url.indexOf(':')
    val hasScheme = colon > 0 && url[0].let { it in 'a'..'z' || it in 'A'..'Z' } &&
        (1 until colon).all { url[it].let { c -> c in 'a'..'z' || c in 'A'..'Z' || c in '0'..'9' || c == '+' || c == '-' || c == '.' } }
    val rest = if (hasScheme) url.substring(colon + 1) else url
    if (!rest.startsWith("//")) return null
    val authority = rest.substring(2).takeWhile { it != '/' && it != '?' && it != '#' }
    val hostAndPort = authority.substringAfterLast('@')
    val host = if (hostAndPort.startsWith("[")) {
        val close = hostAndPort.indexOf(']')
        if (close < 0) return null
        hostAndPort.substring(1, close)
    } else {
        hostAndPort.substringBefore(':')
    }
    return host.ifEmpty { null }
}

/** One question's answer: an option's number, several for a multiple choice, or free text. */
@Serializable(with = PromptAnswer.Serializer::class)
data class PromptAnswer(val pick: Int? = null, val picks: List<Int>? = null, val text: String? = null) {
    fun toJson(): JsonElement = jsonObjectOf("pick" to pick.json, "picks" to picks.jsonNumbers, "text" to text.json)

    companion object {
        fun fromJson(json: JsonElement): PromptAnswer {
            val o = json.asObject()
            return PromptAnswer(
                pick = o.optional("pick") { it.asInt() },
                picks = o.optional("picks") { p -> p.asList { it.asInt() } },
                text = o.optional("text") { it.asString() },
            )
        }
    }

    object Serializer : JsonShapeSerializer<PromptAnswer>("ai.fleetlayer.mobile.core.PromptAnswer", { PromptAnswer.fromJson(it) }, { it.toJson() })
}

/** One machine's node in `GET /v1/fleet`. */
@Serializable(with = Node.Serializer::class)
data class Node(
    val name: String,
    val machine: String? = null,
    val user: String? = null,
    val version: String? = null,
    val online: Boolean? = null,
    /**
     * Listed only because a session on it is shared with this person, who may not see the node itself: its name is all
     * the fleet says of it. Its sessions show as shared with them, and it's no machine of theirs.
     */
    val shared: Boolean? = null,
    /**
     * The capabilities its link to the control plane settled on (`link.capabilities`): null for a node linked before
     * the control plane started, or older than contracts, which is taken as having none.
     */
    val linkCapabilities: List<String>? = null,
    /** Its node's signing key (base64url Ed25519), which signs its sealed summaries. */
    val signKey: String? = null,
    /** Its sessions' rolling restart (Restart sessions), while it runs and a while after. */
    val restarting: NodeRestart? = null,
    /** When it last answered the control plane (`lastSeenAt`, milliseconds): how long it's been offline. */
    val lastSeenAt: Instant? = null,
) {
    val id: String get() = name

    /** It enters a message held in a session's input box when asked, and retries it (`send-left`: Send anyway, Retry). */
    val sendsLeft: Boolean get() = linkCapabilities?.contains("send-left") == true

    /**
     * When it counts as away, shown as offline (sc-10532); null while it's linked. The plane restarts for a deploy
     * every half hour or so and its nodes link again within seconds, so until then it's only reconnecting:
     * [OFFLINE_AFTER] after its link ended (`lastSeenAt`, which the plane writes when a link ends), or after this phone
     * first saw it unlinked (`offlineSince`) when the fleet doesn't say; with neither known, now. Never sooner than
     * [RELINK] after this phone first saw it unlinked: a plane from before it wrote `lastSeenAt` at a link's end
     * leaves it up to five minutes old.
     */
    fun awayAt(offlineSince: Instant? = null): Instant? {
        if (online != false) return null
        val ended = lastSeenAt ?: offlineSince
        return listOfNotNull(ended?.plus(OFFLINE_AFTER) ?: Instant.DISTANT_PAST, offlineSince?.plus(RELINK)).max()
    }

    /** Offline long enough to say so ([awayAt]). */
    fun away(now: Instant, offlineSince: Instant? = null): Boolean = awayAt(offlineSince)?.let { it <= now } == true

    fun toJson(): JsonElement = jsonObjectOf(
        "name" to name.json, "machine" to machine.json, "user" to user.json, "version" to version.json, "online" to online.json,
        "shared" to shared.json, "signKey" to signKey.json, "restarting" to restarting?.toJson(),
        "lastSeenAt" to lastSeenAt?.let { JsonPrimitive(it.toEpochMilliseconds()) },
        "link" to linkCapabilities?.let { jsonObjectOf("capabilities" to JsonArray(it.map(::JsonPrimitive))) },
    )

    companion object {
        val OFFLINE_AFTER: Duration = 30.seconds
        val RELINK: Duration = 10.seconds

        fun fromJson(json: JsonElement): Node {
            val o = json.asObject()
            return Node(
                name = o.required("name") { it.asString() },
                machine = o.optional("machine") { it.asString() },
                user = o.optional("user") { it.asString() },
                version = o.optional("version") { it.asString() },
                online = o.optional("online") { it.asBoolean() },
                shared = lenient { o.optional("shared") { it.asBoolean() } },
                signKey = lenient { o.optional("signKey") { it.asString() } },
                restarting = lenient { o.optional("restarting") { NodeRestart.fromJson(it) } },
                lastSeenAt = lenient { o.optional("lastSeenAt") { Instant.fromEpochMilliseconds(it.asLong()) } },
                linkCapabilities = lenient {
                    o.optional("link") { link -> link.asObject().optional("capabilities") { list -> list.asList { it.asString() } } }
                },
            )
        }
    }

    object Serializer : JsonShapeSerializer<Node>("ai.fleetlayer.mobile.core.Node", { Node.fromJson(it) }, { it.toJson() })
}

/** `GET /v1/fleet` for a device: what this person may read. */
data class Fleet(
    val nodes: List<Node> = emptyList(),
    val sessions: List<Session> = emptyList(),
    /** Names what this fleet shows; passed back as `unless` to wait for the next change. */
    val etag: String? = null,
    /** How the person likes it shown, the same on all their devices; null until they've saved one. */
    val view: FleetView? = null,
    val viewRev: Int? = null,
) {
    /**
     * The session a message to `to` (`<tab or ID>@<node>`) reaches, as its node picks it: the one with that ID, or else
     * the running one with that tab. An ended session keeps its tab in the list while a question waits on it, and the
     * node never sends a tab's messages there: a message sealed to it was refused (sc-13390).
     */
    fun session(to: String): Session? =
        sessions.firstOrNull { "${it.sessionId}@${it.node}" == to }
            ?: sessions.filter { it.address == to }.let { named -> named.firstOrNull { it.running && !it.ended } ?: named.firstOrNull() }

    companion object {
        fun fromJson(json: JsonElement): Fleet {
            val o = json.asObject()
            return Fleet(
                nodes = o.required("nodes") { list -> list.asList { Node.fromJson(it) } },
                sessions = o.required("sessions") { list -> list.asList { Session.fromJson(it) } },
                etag = o.optional("etag") { it.asString() },
                view = o.optional("view") { FleetView.fromJson(it) },
                viewRev = o.optional("viewRev") { it.asInt() },
            )
        }
    }
}

/**
 * A small square beside a session's or a group's name: one or two characters, or an icon from the set every client
 * has, on a colour.
 */
@Serializable(with = SessionIcon.Serializer::class)
data class SessionIcon(val text: String? = null, val icon: String? = null, val colour: HexColour? = null) {
    fun toJson(): JsonElement = jsonObjectOf("text" to text.json, "icon" to icon.json, "colour" to colour?.toJson())

    companion object {
        fun fromJson(json: JsonElement): SessionIcon {
            val o = json.asObject()
            return SessionIcon(
                text = o.optional("text") { it.asString() },
                icon = o.optional("icon") { it.asString() },
                colour = o.optional("colour") { HexColour.fromJson(it) },
            )
        }
    }

    object Serializer : JsonShapeSerializer<SessionIcon>("ai.fleetlayer.mobile.core.SessionIcon", { SessionIcon.fromJson(it) }, { it.toJson() })
}

/** One of the person's own groups of sessions. */
@Serializable(with = ViewGroup.Serializer::class)
data class ViewGroup(
    val id: String,
    val label: String,
    val icon: SessionIcon? = null,
    /** Sessions by address (`<tab or ID>@<node>`), so a session keeps its group across restarts. */
    val sessions: List<String> = emptyList(),
) {
    fun toJson(): JsonElement = jsonObjectOf("id" to id.json, "label" to label.json, "icon" to icon?.toJson(), "sessions" to sessions.json)

    companion object {
        /** Its sessions must be there, even when there are none. */
        fun fromJson(json: JsonElement): ViewGroup {
            val o = json.asObject()
            return ViewGroup(
                id = o.required("id") { it.asString() },
                label = o.required("label") { it.asString() },
                icon = o.optional("icon") { SessionIcon.fromJson(it) },
                sessions = o.required("sessions") { s -> s.asList { it.asString() } },
            )
        }
    }

    object Serializer : JsonShapeSerializer<ViewGroup>("ai.fleetlayer.mobile.core.ViewGroup", { ViewGroup.fromJson(it) }, { it.toJson() })
}

/** How one person likes their fleet shown: an icon for a session, their own groups. Kept on the control plane. */
@Serializable(with = FleetView.Serializer::class)
data class FleetView(val icons: Map<String, SessionIcon> = emptyMap(), val groups: List<ViewGroup> = emptyList()) {
    /** The view with a session put in a group (null: in none). It's in one group at most. */
    fun moved(session: String, to: String?): FleetView {
        val target = groups.indexOfFirst { it.id == to }
        return copy(
            groups = groups.mapIndexed { i, group ->
                val others = group.sessions.filter { it != session }
                group.copy(sessions = if (to != null && i == target) others + session else others)
            },
        )
    }

    /** The group a session is in. */
    fun group(of: String): ViewGroup? = groups.firstOrNull { of in it.sessions }

    fun toJson(): JsonElement = jsonObjectOf(
        "icons" to JsonObject(icons.mapValues { it.value.toJson() }),
        "groups" to JsonArray(groups.map { it.toJson() }),
    )

    companion object {
        /** Icons or groups that don't read are none, and the rest of the view still reads. */
        fun fromJson(json: JsonElement): FleetView {
            val o = json.asObject()
            return FleetView(
                icons = lenient { o.optional("icons") { i -> i.asMap { SessionIcon.fromJson(it) } } } ?: emptyMap(),
                groups = lenient { o.optional("groups") { g -> g.asList { ViewGroup.fromJson(it) } } } ?: emptyList(),
            )
        }
    }

    object Serializer : JsonShapeSerializer<FleetView>("ai.fleetlayer.mobile.core.FleetView", { FleetView.fromJson(it) }, { it.toJson() })
}

/** A timeline item's ID: `<byte offset of its record>.<its place in the record>`. Items sort by it. */
@Serializable(with = ItemID.Serializer::class)
data class ItemID(val offset: Long, val index: Int) : Comparable<ItemID> {
    override fun compareTo(other: ItemID): Int =
        if (offset != other.offset) offset.compareTo(other.offset) else index.compareTo(other.index)

    override fun toString(): String = "$offset.$index"

    fun toJson(): JsonElement = JsonPrimitive(toString())

    companion object {
        /** From `<offset>.<index>`; null for anything else. */
        fun parse(text: String): ItemID? {
            val parts = text.split('.')
            if (parts.size != 2) return null
            val offset = parseInteger(parts[0])?.takeIf { it >= 0 } ?: return null
            val index = parseInteger(parts[1])?.takeIf { it in 0..Int.MAX_VALUE } ?: return null
            return ItemID(offset, index.toInt())
        }

        fun fromJson(json: JsonElement): ItemID = json.asString().let { parse(it) ?: notShaped("not an item ID: $it") }
    }

    object Serializer : JsonShapeSerializer<ItemID>("ai.fleetlayer.mobile.core.ItemID", { ItemID.fromJson(it) }, { it.toJson() })
}

/** What a tool call does, as the node says it for every harness. */
@Serializable(with = ToolKind.Serializer::class)
enum class ToolKind(val raw: String) {
    SHELL("shell"), EDIT("edit"), READ("read"), SEARCH("search"), WEB("web"), AGENT("agent"), OTHER("other");

    companion object {
        /** A word this version doesn't know is `OTHER`. */
        fun fromJson(json: JsonElement): ToolKind = json.asString().let { raw -> entries.firstOrNull { it.raw == raw } ?: OTHER }
    }

    object Serializer : JsonShapeSerializer<ToolKind>("ai.fleetlayer.mobile.core.ToolKind", { ToolKind.fromJson(it) }, { JsonPrimitive(it.raw) })
}

/** A tool an MCP server offers. */
@Serializable(with = MCPTool.Serializer::class)
data class MCPTool(val server: String, val tool: String) {
    val label: String get() = "$server: $tool"

    fun toJson(): JsonElement = jsonObjectOf("server" to server.json, "tool" to tool.json)

    companion object {
        fun fromJson(json: JsonElement): MCPTool {
            val o = json.asObject()
            return MCPTool(server = o.required("server") { it.asString() }, tool = o.required("tool") { it.asString() })
        }
    }

    object Serializer : JsonShapeSerializer<MCPTool>("ai.fleetlayer.mobile.core.MCPTool", { MCPTool.fromJson(it) }, { it.toJson() })
}

/** One item of a session's timeline (`GET /v1/sessions/timeline`). */
@Serializable(with = TimelineItem.Serializer::class)
data class TimelineItem(
    val id: ItemID,
    val kind: Kind,
    val at: String? = null,
    val text: String? = null,
    /** The text's whole length in bytes, when it was cut. */
    val cut: Long? = null,
    val from: String? = null,
    val tool: Tool? = null,
    val error: Boolean? = null,
    val images: Int? = null,
    val speaker: Speaker? = null,
) {
    enum class Kind(val raw: String) {
        USER("user"), PEER("peer"), ASSISTANT("assistant"), THOUGHT("thought"), TOOL("tool"), RESULT("result"),
        NOTICE("notice"), OTHER("other");

        companion object {
            /** A word this version doesn't know is `OTHER`. */
            fun fromJson(json: JsonElement): Kind = json.asString().let { raw -> entries.firstOrNull { it.raw == raw } ?: OTHER }
        }
    }

    data class Tool(
        val id: String? = null,
        val name: String? = null,
        val summary: String? = null,
        /** What the call does, whatever its harness calls it. Null from a node that doesn't say yet. */
        val kind: ToolKind? = null,
        val command: String? = null,
        val file: String? = null,
        val url: String? = null,
        val mcp: MCPTool? = null,
    ) {
        /** The tool's name as a row shows it: "fleetlayer: me" for an MCP server's tool. */
        val label: String? get() = mcp?.label ?: name

        /** Whether it runs a shell command: by kind, or by the harness's name on a node that gives no kind. */
        val isShell: Boolean get() = kind?.let { it == ToolKind.SHELL } ?: runsShell(name)

        fun toJson(): JsonElement = jsonObjectOf(
            "id" to id.json, "name" to name.json, "summary" to summary.json, "kind" to kind?.let { JsonPrimitive(it.raw) },
            "command" to command.json, "file" to file.json, "url" to url.json, "mcp" to mcp?.toJson(),
        )

        companion object {
            fun fromJson(json: JsonElement): Tool {
                val o = json.asObject()
                return Tool(
                    id = o.optional("id") { it.asString() },
                    name = o.optional("name") { it.asString() },
                    summary = o.optional("summary") { it.asString() },
                    kind = o.optional("kind") { ToolKind.fromJson(it) },
                    command = o.optional("command") { it.asString() },
                    file = o.optional("file") { it.asString() },
                    url = o.optional("url") { it.asString() },
                    mcp = o.optional("mcp") { MCPTool.fromJson(it) },
                )
            }
        }
    }

    /** Who said a `user` item, when the control plane named them (a say on a node that isn't the person's own). */
    data class Speaker(
        val person: String? = null,
        val name: String? = null,
        val via: String? = null,
        /** The line the control plane typed in front of their words: `From <name> (<where>):`. */
        val line: String? = null,
    ) {
        fun toJson(): JsonElement = jsonObjectOf("person" to person.json, "name" to name.json, "via" to via.json, "line" to line.json)

        companion object {
            fun fromJson(json: JsonElement): Speaker {
                val o = json.asObject()
                return Speaker(
                    person = o.optional("person") { it.asString() },
                    name = o.optional("name") { it.asString() },
                    via = o.optional("via") { it.asString() },
                    line = o.optional("line") { it.asString() },
                )
            }
        }
    }

    val date: Instant? get() = parseTime(at)

    /**
     * A person's words as a bubble shows them: without the line naming a speaker the control plane vouches for (their
     * name goes over the bubble instead), and without what `spoken` leaves out. A "From …:" with no `speaker` was
     * typed by someone, so it stays.
     */
    val said: String
        get() {
            var text = text ?: ""
            val line = speaker?.line
            if (!line.isNullOrEmpty() && text.startsWithCharacters(line)) {
                text = text.substring(line.length)
                if (text.startsWithCharacters(" ")) text = text.substring(1)
            }
            return spoken(text)
        }

    fun toJson(): JsonElement = jsonObjectOf(
        "id" to id.toJson(), "kind" to JsonPrimitive(kind.raw), "at" to at.json, "text" to text.json,
        "speaker" to speaker?.toJson(), "cut" to cut.json, "from" to from.json, "tool" to tool?.toJson(),
        "error" to error.json, "images" to images.json,
    )

    companion object {
        fun fromJson(json: JsonElement): TimelineItem {
            val o = json.asObject()
            return TimelineItem(
                id = o.required("id") { ItemID.fromJson(it) },
                kind = o.required("kind") { Kind.fromJson(it) },
                at = o.optional("at") { it.asString() },
                text = o.optional("text") { it.asString() },
                cut = o.optional("cut") { it.asUnsigned() },
                from = o.optional("from") { it.asString() },
                tool = o.optional("tool") { Tool.fromJson(it) },
                error = o.optional("error") { it.asBoolean() },
                images = o.optional("images") { it.asInt() },
                speaker = o.optional("speaker") { Speaker.fromJson(it) },
            )
        }
    }

    object Serializer : JsonShapeSerializer<TimelineItem>("ai.fleetlayer.mobile.core.TimelineItem", { TimelineItem.fromJson(it) }, { it.toJson() })
}

/** One answer of `GET /v1/sessions/timeline`. */
data class TimelinePage(
    val sessionId: String,
    val epoch: String?,
    val size: Long,
    val offset: Long,
    val next: Long,
    val items: List<TimelineItem>,
) {
    companion object {
        fun fromJson(json: JsonElement): TimelinePage {
            val o = json.asObject()
            return TimelinePage(
                sessionId = o.required("sessionId") { it.asString() },
                epoch = o.optional("epoch") { it.asString() },
                size = o.required("size") { it.asUnsigned() },
                offset = o.required("offset") { it.asUnsigned() },
                next = o.required("next") { it.asUnsigned() },
                items = o.required("items") { list -> list.asList { TimelineItem.fromJson(it) } },
            )
        }
    }
}
