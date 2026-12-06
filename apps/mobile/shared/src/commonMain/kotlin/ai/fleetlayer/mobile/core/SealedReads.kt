package ai.fleetlayer.mobile.core

import kotlin.io.encoding.Base64
import kotlin.time.Instant
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.longOrNull

/**
 * The person's transcript reads as the control plane passes them to a node (`fleetlayer-control` devices.rs): the
 * TranscriptRange each route builds from the app's query, so a sealed page can be held to the request it answers, and
 * the answer each route makes of a chunk, so a page opened here reads as one that came in the clear.
 */
internal object SealedReads {
    /** How far back a timeline page looks when the app doesn't say, and the most it may (`TIMELINE_TAIL`, `_MAX`). */
    private const val TAIL: Long = 2L shl 20
    private const val TAIL_MAX: Long = 16L shl 20

    private fun range(vararg fields: Pair<String, JsonElement?>): JsonObject =
        JsonObject(fields.mapNotNull { (k, v) -> v?.let { k to it } }.toMap())

    fun timeline(request: Timeline.Request, tail: Long?, agentId: String?, nonce: String): JsonObject {
        val after = (request as? Timeline.Request.After)?.cursor
        val before = (request as? Timeline.Request.Before)?.cursor
        // The app sends a tail only where the request takes one; the plane's default otherwise, held to its limits.
        val sent = tail?.takeIf { request.takesTail }
        return range(
            "offset" to after?.let { JsonPrimitive(it) },
            "tail" to if (after == null) JsonPrimitive((sent ?: TAIL).coerceIn(1, TAIL_MAX)) else null,
            "before" to if (after == null) before?.let { JsonPrimitive(it) } else null,
            "agentId" to agentId?.let { JsonPrimitive(it) },
            "timeline" to JsonPrimitive(true),
            "nonce" to JsonPrimitive(nonce),
        )
    }

    fun subagents(nonce: String): JsonObject = range("subagents" to JsonPrimitive(true), "nonce" to JsonPrimitive(nonce))

    fun record(at: Long, agentId: String?, nonce: String): JsonObject = range(
        "offset" to JsonPrimitive(at),
        "agentId" to agentId?.let { JsonPrimitive(it) },
        "lines" to JsonPrimitive(1),
        "nonce" to JsonPrimitive(nonce),
    )

    fun image(at: Long, path: String, offset: Int, agentId: String?, nonce: String): JsonObject = range(
        "offset" to if (offset > 0) JsonPrimitive(offset) else null,
        "agentId" to agentId?.let { JsonPrimitive(it) },
        "image" to JsonObject(mapOf("at" to JsonPrimitive(at), "path" to JsonPrimitive(path))),
        "nonce" to JsonPrimitive(nonce),
    )

    private fun data(chunk: JsonObject): ByteArray =
        (chunk["data"] as? JsonPrimitive)?.content?.let { runCatching { Base64.Default.decode(it) }.getOrNull() } ?: throw APIError.Unreadable

    private fun lines(chunk: JsonObject): List<JsonElement> =
        data(chunk).decodeToString().split('\n').filter { it.isNotBlank() }.mapNotNull { runCatching { Json.parseToJsonElement(it) }.getOrNull() }

    private fun long(chunk: JsonObject, key: String): Long = (chunk[key] as? JsonPrimitive)?.longOrNull ?: 0

    /** `GET /v1/sessions/timeline`'s answer: `{sessionId, epoch, size, offset, next, items}` (no speaker: it's sealed). */
    fun timelineAnswer(chunk: JsonObject): JsonObject {
        if ((chunk["format"] as? JsonPrimitive)?.content != TIMELINE) throw APIError.Unreadable
        return JsonObject(
            mapOf(
                "sessionId" to (chunk["sessionId"] ?: throw APIError.Unreadable),
                "epoch" to (chunk["epoch"] ?: kotlinx.serialization.json.JsonNull),
                "size" to JsonPrimitive(long(chunk, "size")),
                "offset" to JsonPrimitive(long(chunk, "offset")),
                "next" to JsonPrimitive(long(chunk, "next")),
                "items" to JsonArray(lines(chunk)),
            ),
        )
    }

    /** `GET /v1/sessions/subagents`' answer: newest first, by when each began or else when it last grew. */
    fun subagentsAnswer(chunk: JsonObject): JsonObject {
        if ((chunk["format"] as? JsonPrimitive)?.content != SUBAGENTS) throw APIError.Unreadable
        fun at(v: JsonElement): Instant? {
            val o = v as? JsonObject ?: return null
            fun time(key: String) = (o[key] as? JsonPrimitive)?.content?.let { runCatching { Instant.parse(it) }.getOrNull() }
            return time("startedAt") ?: time("updatedAt")
        }
        val sorted = lines(chunk).sortedWith(compareByDescending<JsonElement, Instant?>(nullsFirst()) { at(it) })
        return JsonObject(mapOf("sessionId" to (chunk["sessionId"] ?: throw APIError.Unreadable), "subagents" to JsonArray(sorted)))
    }

    /**
     * `GET /v1/sessions/record`'s answer, `{sessionId, format, record}`: only a record that starts at `at` (a read from
     * inside a record starts at the next one).
     */
    fun recordAnswer(chunk: JsonObject, at: Long): JsonObject {
        val line = data(chunk).let { d -> d.copyOf(d.indexOf('\n'.code.toByte()).takeIf { it >= 0 } ?: d.size) }
        val record = line.takeIf { it.isNotEmpty() && long(chunk, "offset") == at }
            ?.let { runCatching { Json.parseToJsonElement(it.decodeToString()) }.getOrNull() } ?: throw APIError.NotFound
        return JsonObject(
            mapOf(
                "sessionId" to (chunk["sessionId"] ?: throw APIError.Unreadable),
                "format" to (chunk["format"] ?: throw APIError.Unreadable),
                "record" to record,
            ),
        )
    }

    /** `GET /v1/sessions/image`'s piece: `{sessionId, type, size, offset, next, data}`, held to the same limits. */
    fun imageAnswer(chunk: JsonObject, asked: Int): JsonObject {
        val kind = (chunk["format"] as? JsonPrimitive)?.content?.removePrefix(IMAGE)?.takeIf { it in IMAGE_TYPES } ?: throw APIError.Unreadable
        val bytes = data(chunk)
        val size = long(chunk, "size")
        if (bytes.size > IMAGE_CHUNK_MAX || size > IMAGE_MAX.toLong() || long(chunk, "offset") != minOf(asked.toLong(), size)) throw APIError.Unreadable
        return JsonObject(
            mapOf(
                "sessionId" to (chunk["sessionId"] ?: throw APIError.Unreadable),
                "type" to JsonPrimitive(kind),
                "size" to JsonPrimitive(size),
                "offset" to JsonPrimitive(long(chunk, "offset")),
                "next" to JsonPrimitive(long(chunk, "next")),
                "data" to (chunk["data"] ?: throw APIError.Unreadable),
            ),
        )
    }

    const val TIMELINE = "fleetlayer-timeline"
    const val SUBAGENTS = "fleetlayer-subagents"
    const val IMAGE = "fleetlayer-image/"
    private val IMAGE_TYPES = setOf("png", "jpeg", "gif", "webp")
    private const val IMAGE_CHUNK_MAX = 1 shl 20
}
