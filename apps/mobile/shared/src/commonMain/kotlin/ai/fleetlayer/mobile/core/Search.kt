package ai.fleetlayer.mobile.core

import kotlin.time.Instant
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonArray

/**
 * A search of what every session the person may read said (`POST /v1/search`): the hits, best first, and the nodes
 * that weren't searched.
 */
data class TranscriptSearch(
    val hits: List<Hit>,
    /** Nodes that couldn't be searched, and why: always said, never left out quietly. */
    val missing: List<Missing> = emptyList(),
    /** There's more than came back: a narrower text finds it. */
    val partial: Boolean = false,
    /** Nodes whose index is still catching up: their hits come newest first, not ranked. */
    val indexing: List<String> = emptyList(),
) {
    data class Hit(
        val node: String,
        val sessionId: String,
        /** The subagent whose transcript it's in; null: the session's own. */
        val agentId: String? = null,
        val tab: String? = null,
        /** Where in the transcript the line starts, in bytes: the offset its timeline items have. */
        val offset: Long,
        /** Who said it: "user", "assistant", "peer", a tool's call; null when the node doesn't say. */
        val kind: String? = null,
        val timestamp: Instant? = null,
        /** The words around the match, as written by the agents and people: text, never markup. */
        val excerpt: String,
        val score: Int? = null,
    ) {
        val id: String get() = "$sessionId@$node#${agentId ?: ""}#$offset"

        /** The session's ID in the fleet (`Session.id`). */
        val session: String get() = "$sessionId@$node"

        companion object {
            fun fromJson(json: JsonElement): Hit {
                val o = json.asObject()
                return Hit(
                    node = o.required("node") { it.asString() },
                    sessionId = o.required("sessionId") { it.asString() },
                    agentId = o.optional("agentId") { it.asString() },
                    tab = o.optional("tab") { it.asString() },
                    offset = o.optional("offset") { it.asUnsigned() } ?: 0,
                    kind = o.optional("kind") { it.asString() },
                    timestamp = parseTime(o.optional("timestamp") { it.asString() }),
                    excerpt = o.optional("excerpt") { it.asString() } ?: "",
                    score = o.optional("score") { it.asInt() },
                )
            }
        }
    }

    data class Missing(val node: String, val why: String) {
        val id: String get() = node

        companion object {
            fun fromJson(json: JsonElement): Missing {
                val o = json.asObject()
                return Missing(node = o.required("node") { it.asString() }, why = o.required("why") { it.asString() })
            }
        }
    }

    companion object {
        fun fromJson(json: JsonElement): TranscriptSearch {
            val o = json.asObject()
            return TranscriptSearch(
                hits = o.optional("hits") { list -> list.asList { Hit.fromJson(it) } } ?: emptyList(),
                missing = o.optional("missing") { list -> list.asList { Missing.fromJson(it) } } ?: emptyList(),
                partial = o.optional("partial") { it.asBoolean() } ?: false,
                indexing = o.optional("indexing") { list -> list.asList { it.asString() } } ?: emptyList(),
            )
        }

        /**
         * Why the control plane would refuse this text, said before asking it; null when it would take it. A text is 3
         * to 512 characters and at most 32 words.
         */
        fun problem(text: String): String? {
            val q = text.trimSpacesAndLineEnds()
            val characters = q.characterCount()
            if (characters < 3) return "At least 3 characters."
            if (characters > 512) return "At most 512 characters."
            if (q.splitOnWhiteSpace().size > 32) return "At most 32 words."
            return null
        }

        /** The words and "quoted phrases" a text asks for, as the node reads them: each is in every hit. */
        fun terms(text: String): List<String> {
            val out = mutableListOf<String>()
            for ((i, part) in text.split('"').withIndex()) {
                if (i % 2 == 1) {
                    val phrase = part.trimSpacesAndLineEnds()
                    if (phrase.isNotEmpty()) out.add(phrase)
                } else {
                    out.addAll(part.splitOnWhiteSpace())
                }
            }
            return out
        }

        /**
         * Where each term is in `text` as a whole word, ignoring case and accents, for showing the matches (the node
         * matches whole words too): ranges that don't overlap, in order.
         */
        fun matches(terms: List<String>, text: String): List<IntRange> {
            val folded = fold(text)
            val found = mutableListOf<IntRange>()
            for (term in terms) {
                if (term.isEmpty()) continue
                val wanted = fold(term).text
                if (wanted.isEmpty()) continue
                var from = 0
                while (from < folded.text.length) {
                    val at = folded.text.indexOf(wanted, from)
                    if (at < 0) break
                    val range = folded.original(at, at + wanted.length)
                    val start = range.first
                    val end = range.last + 1
                    val before = if (start == 0) false else isLetterOrNumber(text.codePointAt(text.clusterStart(start)))
                    val after = if (end == text.length) false else isLetterOrNumber(text.codePointAt(end))
                    if (!before && !after) found.add(range)
                    from = at + wanted.length
                }
            }
            found.sortBy { it.first }
            val merged = mutableListOf<IntRange>()
            for (range in found) {
                val last = merged.lastOrNull()
                if (last != null && range.first <= last.last + 1) {
                    merged[merged.size - 1] = last.first..maxOf(last.last, range.last)
                } else {
                    merged.add(range)
                }
            }
            return merged
        }
    }
}

/**
 * The row a transcript line at `offset` is shown in: the last one starting at or before it (a folded run of commands
 * shows every line in it). Null when the rows held all start after it.
 */
fun List<TimelineRow>.row(at: Long): TimelineRow? = lastOrNull { it.start <= at }

/** Where in the transcript its first line is. */
val TimelineRow.start: Long
    get() = when (this) {
        is TimelineRow.Item -> item.id.offset
        is TimelineRow.Folded -> fold.first.offset
        is TimelineRow.Tool -> row.call.id.offset
    }

/** The text goes in the body, never the address, so no access log keeps it. */
fun APIRequest.Companion.search(text: String, limit: Int? = null, perSession: Int? = null, nonce: String? = null): APIRequest {
    val body = jsonObjectOf(
        "q" to text.trimSpacesAndLineEnds().json, "limit" to limit.json, "perSession" to perSession.json, "nonce" to nonce.json,
    )
    return APIRequest(method = "POST", path = "v1/search", body = requestBody(body))
}

/**
 * Searches every transcript the person may read. A control plane from before search answers `NotFound`; one asked
 * more than 10 times a minute, `TooManyRequests`.
 */
suspend fun <T : Transport> Client<T>.search(text: String, limit: Int? = null, perSession: Int? = null): TranscriptSearch {
    val opener = sealed ?: return get(APIRequest.search(text, limit, perSession)) { TranscriptSearch.fromJson(it) }
    // Each hit a node sealed is opened for this search's text and nonce; one that doesn't open is left out (sc-10392).
    val nonce = opener.nonce()
    val json = get(APIRequest.search(text, limit, perSession, nonce)) { it }
    val o = json as? JsonObject ?: throw APIError.Unreadable
    val hits = (o["hits"] as? JsonArray)?.mapNotNull { it as? JsonObject } ?: throw APIError.Unreadable
    val opened = opener.hits(text.trimSpacesAndLineEnds(), nonce, hits)
    return try {
        TranscriptSearch.fromJson(JsonObject(o + ("hits" to JsonArray(opened))))
    } catch (_: JsonShapeException) {
        throw APIError.Unreadable
    }
}
