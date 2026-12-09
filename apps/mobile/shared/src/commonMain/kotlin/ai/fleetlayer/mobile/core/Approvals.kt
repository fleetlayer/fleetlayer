package ai.fleetlayer.mobile.core

import kotlin.io.encoding.Base64
import kotlin.time.Instant
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject

// Approving what an agent asks for (a secret revealed, an action allowed) from a device that holds an approver key:
// two keys that never leave the device, one that signs decisions to approve (behind Face ID or a fingerprint) and one
// that signs reads and refusals. The one rule everything here keeps: a request is fetched from the control plane by
// its ID, shown from what came back, and signed from that same value. Text handed to the app by whoever opened it (an
// argument, a link, an event) is never shown or signed.

/** The platform's SHA-256 (the core has no cryptography of its own): CommonCrypto on iOS, MessageDigest elsewhere. */
expect fun sha256(data: ByteArray): ByteArray

private val PLATFORM_SHA256: (ByteArray) -> ByteArray = ::sha256

/** A request as the control plane holds it: what's shown, and what a decision signs. */
data class Approval(
    val id: String,
    /** Who asks: a session's address (`tab@node`). */
    val from: String,
    val verb: String,
    val to: String,
    /**
     * The asker's own words, or JSON of its own making. Never trusted, only shown. When `detailBy` is `"fleetlayer"`,
     * the control plane wrote it from what it stored (a proposed change to the fleet's instructions), but for one line:
     * see `FleetlayerDetail`.
     */
    val detail: String?,
    /** How long an approval holds, in milliseconds; 0 for this once. */
    val holdMs: Long,
    val createdAt: Long,
    /** `pending`, `approved` or `denied`. */
    val status: String,
    /** Who wrote `detail`: `"fleetlayer"` for the control plane; null for the asker. */
    val detailBy: String? = null,
    /**
     * For a sensitive tool's request: what the agent wrote (its tool call or reason), kept apart from `detail`, which
     * the control plane wrote. The asker's words, never trusted; not signed.
     */
    val agentDetail: String? = null,
) {
    /** The key a request would enrol, and whose. */
    data class Enrolment(val handle: String, val key: String)

    /** The control plane wrote the detail, so it isn't the asker's words (though one line in it may be). */
    val detailIsFleetlayers: Boolean get() = detailBy == "fleetlayer"

    val isPending: Boolean get() = status == "pending"

    /** The key a request asks to enrol, and whose: when it's an `enroll` on `approver:<handle>/<key>`. */
    val enrols: Enrolment?
        get() {
            if (verb != "enroll" || !to.startsWith("approver:")) return null
            val parts = splitOnce(to.substring("approver:".length), '/')
            if (parts.size != 2 || !parts[1].startsWith("apk_")) return null
            return Enrolment(parts[0], parts[1])
        }

    /** How long an approval would hold, in words. */
    val holds: String
        get() {
            if (holdMs <= 0) return "This once"
            val seconds = holdMs / 1000
            fun some(n: Long, unit: String) = "For $n $unit${if (n == 1L) "" else "s"}"
            if (seconds < 60) return some(maxOf(1, seconds), "second")
            if (seconds < 3600) return some(seconds / 60, "minute")
            if (seconds < 86400 * 2) return some(seconds / 3600, "hour")
            return some(seconds / 86400, "day")
        }

    companion object {
        /**
         * Whether `id` can be an approval's ID: letters, digits, `_` and `-`. Anything else (a path, a query) is refused
         * before it's put in an address.
         */
        fun isID(id: String): Boolean {
            val bytes = id.encodeToByteArray()
            return bytes.isNotEmpty() && bytes.size <= 128 && bytes.all { b ->
                b in 0x30..0x39 || b in 0x41..0x5A || b in 0x61..0x7A || b == 0x5F.toByte() || b == 0x2D.toByte()
            }
        }

        fun fromJson(json: JsonElement): Approval {
            val o = json.asObject()
            return Approval(
                id = o.required("id") { it.asString() },
                from = o.required("from") { it.asString() },
                verb = o.required("verb") { it.asString() },
                to = o.required("to") { it.asString() },
                detail = o.optional("detail") { it.asString() },
                holdMs = o.required("holdMs") { it.asLong() },
                createdAt = o.required("createdAt") { it.asLong() },
                status = o.required("status") { it.asString() },
                detailBy = o.optional("detailBy") { it.asString() },
                agentDetail = o.optional("agentDetail") { it.asString() },
            )
        }
    }
}

/**
 * The text split at the first `separator` that has something before it, and with empty pieces left out: the pieces
 * Swift's `split(separator:maxSplits: 1)` gives.
 */
private fun splitOnce(text: String, separator: Char): List<String> {
    val out = mutableListOf<String>()
    var start = 0
    var i = 0
    while (i < text.length) {
        if (text[i] == separator) {
            val appended = i > start
            if (appended) out.add(text.substring(start, i))
            start = i + 1
            if (appended && out.size == 1) break
        }
        i++
    }
    if (start != text.length) out.add(text.substring(start))
    return out
}

/**
 * The fleet an approver key decides for (sc-8761): the tenant's ID and name, and the issuer of its sign-in service
 * (null without one). A device saves it when it enrols, with its key, and binds every decision to that saved copy: a
 * request the control plane says is from another fleet is refused, never signed.
 */
@Serializable(with = ApproverFleet.Serializer::class)
data class ApproverFleet(val id: String, val name: String, val issuer: String?) {
    /** The issuer as decision bytes carry it: without trailing `/`s, `-` for none. */
    val issuerLine: String
        get() {
            val i = (issuer ?: "").trimCodePoints(::isSpaceOrTab).trimEnd('/')
            return i.ifEmpty { "-" }
        }

    /** The same fleet: the tenant and the sign-in service (the name is only shown). */
    fun isSame(other: ApproverFleet): Boolean = id == other.id && issuerLine == other.issuerLine

    fun toJson(): JsonElement = jsonObjectOf("id" to id.json, "name" to name.json, "issuer" to issuer.json)

    companion object {
        fun fromJson(json: JsonElement): ApproverFleet {
            val o = json.asObject()
            return ApproverFleet(
                id = o.required("id") { it.asString() },
                name = o.required("name") { it.asString() },
                issuer = o.optional("issuer") { it.asString() },
            )
        }
    }

    object Serializer : JsonShapeSerializer<ApproverFleet>("ai.fleetlayer.mobile.core.ApproverFleet", { ApproverFleet.fromJson(it) }, { it.toJson() })
}

/**
 * A piece of a sentence for people, as the control plane splits it (`fleetlayer_protocol::plain::Part`), so every app
 * shows it the same way: a name in the text's font, a computer in the secondary colour, code in mono, the rest as
 * text. Its words are already safe to show (an agent's name quoted where it must be, hidden characters written out).
 */
data class LinePart(val kind: Kind, val text: String) {
    enum class Kind { TEXT, NAME, MACHINE, CODE }

    companion object {
        fun fromJson(json: JsonElement): LinePart {
            val o = json.asObject()
            // A kind this app doesn't know yet shows as plain text.
            val kind = when (lenient { o.optional("t") { it.asString() } }) {
                "name" -> Kind.NAME
                "machine" -> Kind.MACHINE
                "code" -> Kind.CODE
                else -> Kind.TEXT
            }
            return LinePart(kind, o.required("s") { it.asString() })
        }

        /** A line's parts, or null when the control plane sent none or sent them in a shape this app can't read. */
        internal fun list(o: JsonObject): List<LinePart>? =
            lenient { o.optional("parts") { list -> list.asArray().map { fromJson(it) } } }
    }
}

/**
 * `GET /v1/approvals/<id>`: the request and the control plane's plain line about it (made from `from`, `verb` and
 * `to` alone).
 */
data class ApprovalAnswer(
    val request: Approval,
    val line: String,
    /** Who asks, in words ("The machine laptop"), from `from` alone (sc-11074); null from a control plane that doesn't say. */
    val askedBy: String? = null,
    /** The same line in pieces, for showing names, computers and code apart; null from an older control plane. */
    val parts: List<LinePart>? = null,
    /** The fleet the control plane says the request is in. Only compared with the device's own saved fleet, never signed from. */
    val fleet: ApproverFleet? = null,
    /** Whether this person may decide it: the fleet's admins and whoever it goes to. Others see their own, read-only. */
    val mayDecide: Boolean? = null,
    /**
     * Whether the plane takes decisions only from people's chain devices (hosted planes, sc-10981): approver keys are
     * gone there and a token only refuses. Said in `fleet`.
     */
    val chainApprovals: Boolean = false,
) {
    /** Whether to offer Approve and Refuse (a control plane that doesn't say: yes, as before). */
    val decides: Boolean get() = mayDecide ?: true

    /**
     * The line beside the Face ID prompt, from the fetched request alone: who wants what (the control plane's line,
     * which names the asker), and for a reveal how many secrets, for which command and why. Cut to `most` characters
     * (iOS shows about two lines).
     */
    /** Whether the line starts with who asks in the same words ("release on studio wants to …"), so a screen needn't say it again under it. */
    val askedByOpensLine: Boolean
        get() = !askedBy.isNullOrEmpty() && line.lowercase().startsWith(askedBy.lowercase() + " ")

    fun reason(most: Int = 140): String {
        var text = splitOnLineEnds(line).firstOrNull() ?: line
        val reveal = RevealDetail.parse(request.detail)
        if (reveal != null) {
            val count = reveal.refs.size
            text += ". $count secret${if (count == 1) "" else "s"}"
            if (!reveal.command.isNullOrEmpty()) text += " to run ${reveal.command}"
            if (!reveal.why.isNullOrEmpty()) text += ": ${reveal.why}"
        }
        // One line, whatever the asker wrote.
        text = splitOnLineEnds(text).joinToString(" ")
        return if (text.characterCount() > most) text.prefixCharacters(maxOf(1, most - 1)) + "…" else text
    }

    companion object {
        fun fromJson(json: JsonElement): ApprovalAnswer {
            val o = json.asObject()
            return ApprovalAnswer(
                request = o.required("request") { Approval.fromJson(it) },
                line = o.required("line") { it.asString() },
                askedBy = lenient { o.optional("askedBy") { it.asString() } },
                parts = LinePart.list(o),
                fleet = o.optional("fleet") { ApproverFleet.fromJson(it) },
                mayDecide = o.optional("mayDecide") { it.asBoolean() },
                chainApprovals = o.optional("fleet") { f -> f.asObject().optional("chainApprovals") { it.asBoolean() } } ?: false,
            )
        }
    }
}

/** The text's lines, without empty ones. Every line end counts, and a CR LF is one. */
private fun splitOnLineEnds(text: String): List<String> {
    val out = mutableListOf<String>()
    var start = 0
    text.forEachCodePoint { i, cp ->
        if (isLineEnd(cp)) {
            if (i > start) out.add(text.substring(start, i))
            start = i + 1
        }
    }
    if (start < text.length) out.add(text.substring(start))
    return out
}

/** One row of `GET /v1/approvals`. Enough for a list; a decision is always made on `GET /v1/approvals/<id>`. */
data class ListedApproval(
    val id: String,
    val line: String,
    /** The same line in pieces (see [LinePart]); null from an older control plane. */
    val parts: List<LinePart>? = null,
    val from: String,
    val verb: String,
    val to: String,
    /** Who asks, in words (see [ApprovalAnswer.askedBy]). */
    val askedBy: String? = null,
    val createdAt: Long? = null,
    val expiresAt: Long? = null,
    val once: Boolean? = null,
    /** Only the person's own passkey, Touch ID or Face ID answers it: a click in the dashboard doesn't. */
    val strong: Boolean? = null,
    /** `"fleetlayer"` when the control plane wrote the request's detail. */
    val detailBy: String? = null,
    /** Whether this person may decide it (the admins and whoever it goes to); null from a control plane that doesn't say. */
    val mayDecide: Boolean? = null,
    /** What the agent wrote on a sensitive tool's request, apart from Fleetlayer's words (see [Approval.agentDetail]). */
    val agentDetail: String? = null,
) {
    companion object {
        fun fromJson(json: JsonElement): ListedApproval {
            val o = json.asObject()
            return ListedApproval(
                id = o.required("id") { it.asString() },
                line = o.required("line") { it.asString() },
                parts = LinePart.list(o),
                from = o.required("from") { it.asString() },
                verb = o.required("verb") { it.asString() },
                to = o.required("to") { it.asString() },
                askedBy = lenient { o.optional("askedBy") { it.asString() } },
                createdAt = o.optional("createdAt") { it.asLong() },
                expiresAt = o.optional("expiresAt") { it.asLong() },
                once = o.optional("once") { it.asBoolean() },
                strong = o.optional("strong") { it.asBoolean() },
                detailBy = o.optional("detailBy") { it.asString() },
                mayDecide = o.optional("mayDecide") { it.asBoolean() },
                agentDetail = lenient { o.optional("agentDetail") { it.asString() } },
            )
        }
    }
}

/**
 * A detail the control plane wrote (a proposed change to the fleet's instructions: a diff and the whole new text),
 * read for showing: line for line, the diff's added and removed lines marked, and the one line that's the agent's.
 */
data class FleetlayerDetail(
    val lines: List<Line>,
    /** The agent's one line, when the detail has one. */
    val reason: String?,
    /** The detail in its parts, when every line of it is one the control plane writes; null shows [lines] as written. */
    val parts: Parts? = null,
) {
    enum class Mark { ADDED, REMOVED }

    data class Line(val id: Int, val text: String, val mark: Mark? = null)

    /**
     * A proposed change read in its parts, so it shows as words, a diff and a text rather than the control plane's
     * headings. Every line of the detail is in one of them except the headings, the diff's two file lines and the
     * repeat of the agent's line (shown on its own as [reason]).
     */
    data class Parts(
        /** The outside-data warning's words, when the agent reads outside data. */
        val outside: String?,
        /** Who proposes what, for whom: the control plane's first sentence, without "FROM FLEETLAYER: ". */
        val summary: String,
        /** The diff's hunks, marked. */
        val change: List<Line>,
        /** What the control plane says of the new text (its size), as "139 bytes, about 35 tokens". */
        val fullNote: String,
        /** The new text in full, line for line. */
        val full: List<String>,
    )

    companion object {
        /** The line after which one line is the agent's own, as the control plane writes it. */
        const val REASON_LABEL = "THE AGENT'S REASON (its own words, one line, not checked):"

        fun from(detail: String): FleetlayerDetail {
            val lines = mutableListOf<Line>()
            var inHunk = false
            var inChange = false
            var fullText = false
            var reason: String? = null
            var reasonLine: Int? = null
            val all = splitOnNewlines(detail)
            for ((n, text) in all.withIndex()) {
                // The agent's own line is shown as it is and decides nothing: no header or hunk in it counts.
                if (n == reasonLine) {
                    lines.add(Line(n, text, null))
                    continue
                }
                if (text == REASON_LABEL && reason == null && n + 1 < all.size) {
                    reason = all[n + 1]
                    reasonLine = n + 1
                }
                // A diff's lines are marked only inside a hunk (from an "@@" line to the next empty one) of the change
                // Fleetlayer built, so a list's "- item" elsewhere isn't shown as removed. The new text in full, after
                // the change, is plain text: from its header on, nothing is marked, whatever its lines start with.
                if (text.startsWithCharacters("THE CHANGE (built by Fleetlayer")) inChange = true
                if (inChange && text.startsWithCharacters("THE NEW TEXT IN FULL")) fullText = true
                if (fullText || !inChange) {
                    inHunk = false
                } else if (text.startsWithCharacters("@@")) {
                    inHunk = true
                } else if (text.isEmpty()) {
                    inHunk = false
                }
                val mark = when {
                    !inHunk -> null
                    text.startsWithCharacters("+") -> Mark.ADDED
                    text.startsWithCharacters("-") -> Mark.REMOVED
                    else -> null
                }
                lines.add(Line(n, text, mark))
            }
            // The text ends with a line break: no empty line after it.
            if (lines.lastOrNull()?.text?.isEmpty() == true) lines.removeAt(lines.lastIndex)
            return FleetlayerDetail(lines, reason, parts(lines, reasonLine))
        }

        private const val OUTSIDE = "⚠ OUTSIDE DATA ⚠"
        private const val FROM = "FROM FLEETLAYER: "
        private const val CHANGE = "THE CHANGE (built by Fleetlayer"
        private const val FULL = "THE NEW TEXT IN FULL ("

        /**
         * The parts, or null when any line isn't where the control plane writes it: then every line shows as written,
         * so nothing in a detail it didn't expect is ever left out.
         */
        private fun parts(lines: List<Line>, reasonLine: Int?): Parts? {
            val heading = { i: Int, prefix: String -> i != reasonLine && lines[i].text.startsWithCharacters(prefix) }
            var i = 0
            var outside: String? = null
            if (lines.isNotEmpty() && lines[0].text == OUTSIDE) {
                i = 1
                val words = mutableListOf<String>()
                while (i < lines.size && lines[i].text.isNotEmpty()) words.add(lines[i++].text)
                if (words.isEmpty()) return null
                outside = words.joinToString(" ")
                while (i < lines.size && lines[i].text.isEmpty()) i++
            }
            if (i >= lines.size || !heading(i, FROM)) return null
            val summary = lines[i++].text.removePrefix(FROM)
            while (i < lines.size && lines[i].text.isEmpty()) i++
            // The agent's line, under its label: shown on its own, so only its place is checked here.
            if (i < lines.size && lines[i].text == REASON_LABEL && i != reasonLine) {
                if (reasonLine != i + 1) return null
                i += 2
                while (i < lines.size && lines[i].text.isEmpty()) i++
            }
            if (i >= lines.size || !heading(i, CHANGE) || !lines[i].text.endsWith(":")) return null
            i++
            val full = (i until lines.size).firstOrNull { heading(it, FULL) } ?: return null
            // The diff: its two file lines, then hunks only.
            val diff = lines.subList(i, full).toMutableList()
            if (diff.size < 2 || !diff[0].text.startsWithCharacters("--- ") || !diff[1].text.startsWithCharacters("+++ ")) return null
            val change = diff.drop(2).dropLastWhile { it.text.isEmpty() }
            if (change.isEmpty() || !change[0].text.startsWithCharacters("@@")) return null
            val note = lines[full].text.removePrefix(FULL).removeSuffix("):").takeIf { lines[full].text.endsWith("):") } ?: return null
            return Parts(outside, summary, change, note, lines.drop(full + 1).map { it.text })
        }

        /** Split at each LF that isn't the end of a CR LF (which a reader sees as one character, not this one). */
        private fun splitOnNewlines(text: String): List<String> {
            val out = mutableListOf<String>()
            var start = 0
            for (i in text.indices) {
                if (text[i] == '\n' && (i == 0 || text[i - 1] != '\r')) {
                    out.add(text.substring(start, i))
                    start = i + 1
                }
            }
            out.add(text.substring(start))
            return out
        }
    }
}

/**
 * What a request to enrol an approver key says in its detail, which the control plane writes: the device's name,
 * where it enrolled from, and its two fingerprints.
 */
data class EnrolDetail(val name: String, val node: String, val signFingerprint: String, val readFingerprint: String) {
    companion object {
        private val WHO = Regex("""named "((?:[^"\\]|\\.)*)", from (.+?), for person:[^ ]+\. """)
        private val PRINTS = Regex("""fingerprints: sign ([0-9a-f]{4}(?: [0-9a-f]{4}){7}), read ([0-9a-f]{4}(?: [0-9a-f]{4}){7})\.""")

        /** Null when the detail doesn't read as one: the screen then shows the detail as it is. */
        fun parse(detail: String?): EnrolDetail? {
            if (detail == null) return null
            val who = WHO.find(detail) ?: return null
            val prints = PRINTS.find(detail) ?: return null
            return EnrolDetail(
                name = who.groupValues[1].replace("\\\"", "\"").replace("\\\\", "\\"),
                node = who.groupValues[2],
                signFingerprint = prints.groupValues[1],
                readFingerprint = prints.groupValues[2],
            )
        }
    }
}

/** One of the tenant's approver keys, from `GET /v1/approver_keys`. */
data class ApproverKey(
    val id: String,
    val handle: String,
    val name: String,
    val node: String? = null,
    /** `pending` or `active`. */
    val status: String,
    val signFingerprint: String? = null,
    val readFingerprint: String? = null,
    val createdAt: Long? = null,
    val lastUsedAt: Long? = null,
    /**
     * When the key starts approving (milliseconds since 1970); it may refuse sooner. Keys approve as soon as they're
     * enrolled now: only a key enrolled while a person's first key still waited ten minutes has one ahead.
     */
    val usableAt: Long? = null,
) {
    val isActive: Boolean get() = status == "active"

    /** When it starts approving, while that's still ahead of `now`. */
    fun approvesFrom(now: Instant = DisplayClock.now): Instant? {
        if (!isActive) return null
        val at = Instant.fromEpochMilliseconds(usableAt ?: return null)
        return if (at > now) at else null
    }

    companion object {
        fun fromJson(json: JsonElement): ApproverKey {
            val o = json.asObject()
            return ApproverKey(
                id = o.required("id") { it.asString() },
                handle = o.required("handle") { it.asString() },
                name = o.required("name") { it.asString() },
                node = o.optional("node") { it.asString() },
                status = o.required("status") { it.asString() },
                signFingerprint = o.optional("signFingerprint") { it.asString() },
                readFingerprint = o.optional("readFingerprint") { it.asString() },
                createdAt = o.optional("createdAt") { it.asLong() },
                lastUsedAt = o.optional("lastUsedAt") { it.asLong() },
                usableAt = o.optional("usableAt") { it.asLong() },
            )
        }
    }
}

/** What a request to reveal secrets says about itself in its detail. */
data class RevealDetail(val refs: List<String>, val command: String? = null, val cwd: String? = null, val why: String? = null) {
    companion object {
        /** Null when the detail isn't one of these. */
        fun parse(detail: String?): RevealDetail? {
            if (detail == null) return null
            val read = lenient { readJson(detail) { fromJson(it) } } ?: return null
            return if (read.refs.isEmpty()) null else read
        }

        fun fromJson(json: JsonElement): RevealDetail {
            val o = json.asObject()
            return RevealDetail(
                refs = o.required("refs") { list -> list.asList { it.asString() } },
                command = o.optional("command") { it.asString() },
                cwd = o.optional("cwd") { it.asString() },
                why = o.optional("why") { it.asString() },
            )
        }
    }
}

/** The exact bytes an approver key signs. */
object ApproverBytes {
    /**
     * A read of one request (`request` its ID) or of the list (`*`), at `at` (milliseconds since 1970, the same as the
     * `Fleetlayer-Approver-Time` header).
     */
    fun read(key: String, request: String, at: Long): ByteArray =
        "fleetlayer approver read v1\nkey $key\nrequest $request\nat $at\n".encodeToByteArray()

    /**
     * A decision on a request, from the fetched request alone (v1, without the fleet). `sha256` is the platform's (the
     * core has no cryptography of its own); the detail is hashed here so no caller can sign a hash of something else.
     * The apps sign v2 (the other `decision`); v1 stays for the shared test vector until the verifiers drop it.
     */
    fun decision(request: Approval, approve: Boolean, sha256: (ByteArray) -> ByteArray = PLATFORM_SHA256): ByteArray =
        lines(request, approve, fleet = null, sha256 = sha256)

    /**
     * A decision bound to the fleet this device paired with (v2, sc-8761): `pairedWith` is the device's own saved copy,
     * never the request's. Refused with `OtherFleet` (no bytes, nothing to sign) when the control plane says the
     * request is in another fleet, or doesn't say.
     */
    fun decision(
        fetched: ApprovalAnswer,
        approve: Boolean,
        pairedWith: ApproverFleet,
        sha256: (ByteArray) -> ByteArray = PLATFORM_SHA256,
    ): ByteArray {
        val said = fetched.fleet
        if (said == null || !said.isSame(pairedWith)) throw OtherFleet(paired = pairedWith, said = said)
        return lines(fetched.request, approve, fleet = pairedWith, sha256 = sha256)
    }

    /** Each value after its length in UTF-8 bytes, so a line break inside one can't pass for another line. */
    private fun lines(request: Approval, approve: Boolean, fleet: ApproverFleet?, sha256: (ByteArray) -> ByteArray): ByteArray {
        val detail = request.detail?.let { hex(sha256(it.encodeToByteArray())) } ?: "-"
        val lines = mutableListOf("id" to request.id)
        if (fleet != null) lines += listOf("tenant" to fleet.id, "issuer" to fleet.issuerLine)
        lines += listOf(
            "decision" to if (approve) "approve" else "refuse", "from" to request.from, "verb" to request.verb,
            "to" to request.to, "detail-sha256" to detail, "hold-ms" to request.holdMs.toString(),
            "created-at" to request.createdAt.toString(),
        )
        val header = if (fleet == null) "fleetlayer approval decision v1\n" else "fleetlayer approval decision v2\n"
        return (header + lines.joinToString("") { (name, value) -> "$name ${value.encodeToByteArray().size}:$value\n" }).encodeToByteArray()
    }

    /** A public key's fingerprint as the person compares it: the first 32 hex digits (128 bits) of its SHA-256, in fours. */
    fun fingerprint(publicKey: ByteArray, sha256: (ByteArray) -> ByteArray = PLATFORM_SHA256): String =
        hex(sha256(publicKey).copyOf(16)).chunked(4).joinToString(" ")

    internal fun hex(bytes: ByteArray): String = buildString {
        for (b in bytes) {
            val v = b.toInt() and 0xff
            append(HEX[v shr 4]).append(HEX[v and 15])
        }
    }

    private const val HEX = "0123456789abcdef"
}

/**
 * This device as a decision on its person's chain names it (sc-11243): the plane and root from the root it pinned, the
 * chain and key from its own chain record. Never from what the plane sends.
 */
data class ChainSigner(val plane: String, val root: String, val chain: String, val kid: String)

/**
 * A decision signed with this device's key on its person's chain, as fleetlayer-plane's `approval::bytes` builds it
 * (`docs/device-chains.md`, "Approve from a device on your chain"). The control plane checks it against the chain as
 * it stands. Tested against fleetlayer-plane's approval-vectors.json.
 */
object ChainDecision {
    const val DOMAIN = "fleetlayer chain approval decision v1"

    /** The longest signature taken: any ES256 signature in ASN.1 DER fits in 72 bytes. */
    const val MAX_SIGNATURE = 72

    /**
     * The bytes to sign: `signer` from this device's own records, `tenant` the fleet's ID from the fetched answer, and
     * the request as the plane stored it. Null when a field is empty where it can't be, or holds a line break (a
     * stored request never does): nothing to sign.
     */
    fun bytes(
        signer: ChainSigner,
        tenant: String,
        request: Approval,
        approve: Boolean,
        sha256: (ByteArray) -> ByteArray = PLATFORM_SHA256,
    ): ByteArray? {
        val required = listOf(signer.plane, signer.root, signer.chain, signer.kid, tenant, request.id, request.from, request.verb, request.to)
        if (required.any { it.isEmpty() }) return null
        val detail = request.detail?.let { ApproverBytes.hex(sha256(it.encodeToByteArray())) } ?: "-"
        val fields = listOf(
            "plane" to signer.plane, "root" to signer.root, "chain" to signer.chain, "key" to signer.kid, "tenant" to tenant,
            "id" to request.id, "decision" to if (approve) "approve" else "refuse", "from" to request.from,
            "verb" to request.verb, "to" to request.to, "detail-sha256" to detail, "hold-ms" to request.holdMs.toString(),
            "created-at" to request.createdAt.toString(),
        )
        if (fields.any { (_, v) -> '\n' in v || '\r' in v }) return null
        return ("$DOMAIN\n" + fields.joinToString("") { (k, v) -> "$k ${v.encodeToByteArray().size}:$v\n" }).encodeToByteArray()
    }
}

/** A decision signed by this device's chain key, as the headers of `POST /v1/approvals/<id>`. */
class ChainSignature(val kid: String, val signature: ByteArray) {
    internal val headers: Map<String, String>
        get() = mapOf("fleetlayer-chain-key" to kid, "fleetlayer-chain-signature" to PlaneRoot.base64url(signature))

    override fun equals(other: Any?): Boolean = other is ChainSignature && other.kid == kid && other.signature.contentEquals(signature)

    override fun hashCode(): Int = kid.hashCode() * 31 + signature.contentHashCode()
}

/** A signature by one of this device's approver keys, as the headers of a request. */
class ApproverSignature(
    /** The key's ID from enrolment (`apk_…`). */
    val key: String,
    /** ASN.1 DER, as the Secure Enclave makes it. */
    val signature: ByteArray,
    /** For a read: the time that was signed. */
    val at: Long? = null,
) {
    internal val headers: Map<String, String>
        get() = buildMap {
            put("Fleetlayer-Approver-Key", key)
            put("Fleetlayer-Approver-Signature", Base64.Default.encode(signature))
            if (at != null) put("Fleetlayer-Approver-Time", at.toString())
        }

    override fun equals(other: Any?): Boolean =
        other is ApproverSignature && other.key == key && other.signature.contentEquals(signature) && other.at == at

    override fun hashCode(): Int = (key.hashCode() * 31 + signature.contentHashCode()) * 31 + (at?.hashCode() ?: 0)
}

/** The pending requests. Signed by the read key over `ApproverBytes.read(key, "*", at)`, or unsigned with the device's token. */
fun APIRequest.Companion.approvals(signature: ApproverSignature? = null): APIRequest =
    APIRequest(path = "v1/approvals", headers = signature?.headers ?: emptyMap())

/** One request. Null when `id` can't be an approval's ID. */
fun APIRequest.Companion.approval(id: String, signature: ApproverSignature? = null): APIRequest? {
    if (!Approval.isID(id)) return null
    return APIRequest(path = "v1/approvals/$id", headers = signature?.headers ?: emptyMap())
}

/**
 * A decision, signed over `ApproverBytes.decision`. Never says for how long: a signed decision holds for what the
 * request asked.
 */
fun APIRequest.Companion.decide(id: String, approve: Boolean, signature: ApproverSignature): APIRequest? {
    if (!Approval.isID(id)) return null
    return APIRequest(
        method = "POST", path = "v1/approvals/$id", body = requestBody(jsonObjectOf("approve" to approve.json)), headers = signature.headers,
    )
}

/**
 * A decision signed with this device's chain key over [ChainDecision.bytes] (sc-11243). Null when `id` can't be an
 * approval's ID, or the signature is empty or longer than an ES256 one.
 */
fun APIRequest.Companion.decide(id: String, approve: Boolean, signature: ChainSignature): APIRequest? {
    if (!Approval.isID(id)) return null
    if (signature.signature.isEmpty() || signature.signature.size > ChainDecision.MAX_SIGNATURE) return null
    return APIRequest(
        method = "POST", path = "v1/approvals/$id", body = requestBody(jsonObjectOf("approve" to approve.json)), headers = signature.headers,
    )
}

/** Enrols this device's two public keys (X9.63, 65 bytes each), as the device with its token. */
fun APIRequest.Companion.enrolApprover(name: String, signKey: ByteArray, readKey: ByteArray): APIRequest {
    val body = jsonObjectOf(
        "name" to name.json, "signKey" to Base64.Default.encode(signKey).json, "readKey" to Base64.Default.encode(readKey).json,
    )
    return APIRequest(method = "POST", path = "v1/approver_keys", body = requestBody(body))
}

val APIRequest.Companion.approverKeys: APIRequest get() = APIRequest(path = "v1/approver_keys")

fun APIRequest.Companion.removeApproverKey(id: String): APIRequest? {
    if (!Approval.isID(id)) return null
    return APIRequest(method = "DELETE", path = "v1/approver_keys/$id")
}

/**
 * A request the control plane says is in another fleet than the one this device paired with (or doesn't say which):
 * nothing is signed.
 */
data class OtherFleet(val paired: ApproverFleet, val said: ApproverFleet?) : Exception() {
    val description: String
        get() = if (said == null) {
            "Fleetlayer didn't say which fleet this request is in, so it isn't signed. Update Fleetlayer on the server."
        } else {
            "This request is in ${said.name}, but this device approves for ${paired.name} only, so it isn't signed."
        }

    override val message: String get() = description
}

/** `POST /v1/approver_keys`: the key waits until its person approves request `request` with their passkey. */
data class EnrolledApprover(
    val id: String,
    val request: String,
    /** The fleet the key decides for: save it with the key (it's what every decision is bound to). */
    val fleet: ApproverFleet? = null,
    val signFingerprint: String? = null,
    val readFingerprint: String? = null,
    val message: String? = null,
) {
    companion object {
        fun fromJson(json: JsonElement): EnrolledApprover {
            val o = json.asObject()
            return EnrolledApprover(
                id = o.required("id") { it.asString() },
                request = o.required("request") { it.asString() },
                fleet = o.optional("fleet") { ApproverFleet.fromJson(it) },
                signFingerprint = o.optional("signFingerprint") { it.asString() },
                readFingerprint = o.optional("readFingerprint") { it.asString() },
                message = o.optional("message") { it.asString() },
            )
        }
    }
}

/** How a decision went. */
enum class Decided {
    DONE,

    /** An enrolment this device said yes to, which still waits for the new device's own passkey step. */
    VOUCHED,

    /** No pending request of that ID: someone answered first, or it ran out. Nothing to show. */
    ANSWERED_ELSEWHERE,
}

private class ApproverKeysAnswer(val keys: List<ApproverKey>, val fleet: ApproverFleet?) {
    companion object {
        fun fromJson(json: JsonElement): ApproverKeysAnswer {
            val o = json.asObject()
            return ApproverKeysAnswer(
                keys = o.required("keys") { list -> list.asList { ApproverKey.fromJson(it) } },
                fleet = o.optional("fleet") { ApproverFleet.fromJson(it) },
            )
        }
    }
}

suspend fun <T : Transport> Client<T>.approvals(signature: ApproverSignature? = null): List<ListedApproval> =
    get(APIRequest.approvals(signature)) { json -> json.asObject().required("approvals") { list -> list.asList { ListedApproval.fromJson(it) } } }

suspend fun <T : Transport> Client<T>.approval(id: String, signature: ApproverSignature? = null): ApprovalAnswer {
    val request = APIRequest.approval(id, signature) ?: throw APIError.NotFound
    return get(request) { ApprovalAnswer.fromJson(it) }
}

suspend fun <T : Transport> Client<T>.decide(id: String, approve: Boolean, signature: ApproverSignature): Decided =
    decided(APIRequest.decide(id, approve, signature) ?: throw APIError.NotFound)

/** A decision signed with this device's chain key (sc-11243). */
suspend fun <T : Transport> Client<T>.decide(id: String, approve: Boolean, signature: ChainSignature): Decided =
    decided(APIRequest.decide(id, approve, signature) ?: throw APIError.NotFound)

private suspend fun <T : Transport> Client<T>.decided(request: APIRequest): Decided {
    val body = try {
        raw(request)
    } catch (_: APIError.NotFound) {
        return Decided.ANSWERED_ELSEWHERE
    }
    val answer = lenient {
        readJson(body.decodeToString()) { json ->
            val o = json.asObject()
            o.optional("vouched") { it.asBoolean() } to o.optional("waiting") { it.asString() }
        }
    }
    return if (answer?.first == true && answer.second != null) Decided.VOUCHED else Decided.DONE
}

/** Takes an approver key off the person's account. One that's already gone is as good. */
suspend fun <T : Transport> Client<T>.removeApproverKey(id: String) {
    val request = APIRequest.removeApproverKey(id) ?: return
    try {
        raw(request)
    } catch (_: APIError.NotFound) {
    }
}

/** The tenant's approver keys, oldest first. */
suspend fun <T : Transport> Client<T>.approverKeys(): List<ApproverKey> = get(APIRequest.approverKeys) { ApproverKeysAnswer.fromJson(it) }.keys

/**
 * The fleet this control plane's approver keys decide for: what a device enrolled before sc-8761 saves once, as its
 * pairing's fleet (a key enrolled since has it from its enrolment).
 */
suspend fun <T : Transport> Client<T>.approverFleet(): ApproverFleet? = get(APIRequest.approverKeys) { ApproverKeysAnswer.fromJson(it) }.fleet

suspend fun <T : Transport> Client<T>.enrolApprover(name: String, signKey: ByteArray, readKey: ByteArray): EnrolledApprover =
    get(APIRequest.enrolApprover(name, signKey, readKey)) { EnrolledApprover.fromJson(it) }
