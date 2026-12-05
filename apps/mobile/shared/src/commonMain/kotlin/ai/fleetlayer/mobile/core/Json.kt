package ai.fleetlayer.mobile.core

import kotlin.math.floor
import kotlin.math.roundToLong
import kotlin.time.DurationUnit
import kotlin.time.Instant
import kotlinx.serialization.ExperimentalSerializationApi
import kotlinx.serialization.KSerializer
import kotlinx.serialization.SerializationException
import kotlinx.serialization.descriptors.SerialDescriptor
import kotlinx.serialization.encoding.Decoder
import kotlinx.serialization.encoding.Encoder
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonDecoder
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonEncoder
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

// How the core reads and writes JSON. Every type the fleet sends has a `fromJson` that reads it by hand, field by
// field, so that what is strict and what is forgiving is written where it happens:
//
// - `required(key)`: there and not null, of the right shape, or the whole value fails.
// - `optional(key)`: missing or null is null; there but of the wrong shape fails the whole value.
// - `lenient { ... }`: anything wrong inside is null (or the caller's default), and the value around it still reads.
//
// A string is never read as a number, a number never as a string or a boolean. Keys a reader doesn't know are skipped.
// Types the app writes (request bodies, what it keeps on the phone) have a `toJson` that leaves out what's null, and
// a `JsonShapeSerializer`, so a @Serializable class can hold them.

/** A JSON value that isn't the shape its reader needs. */
class JsonShapeException(message: String, cause: Throwable? = null) : IllegalArgumentException(message, cause)

internal fun notShaped(what: String): Nothing = throw JsonShapeException(what)

/** Reads `text` as JSON with `read`: text that isn't JSON fails the same way as JSON of the wrong shape. */
fun <T> readJson(text: String, read: (JsonElement) -> T): T {
    val element = try {
        Json.parseToJsonElement(text)
    } catch (e: SerializationException) {
        throw JsonShapeException("not JSON: ${e.message}", e)
    }
    return read(element)
}

internal fun JsonElement.asObject(): JsonObject = this as? JsonObject ?: notShaped("expected an object")

internal fun JsonElement.asArray(): JsonArray = this as? JsonArray ?: notShaped("expected an array")

internal fun JsonElement.asString(): String {
    val p = this as? JsonPrimitive
    if (p == null || !p.isString) notShaped("expected a string")
    return p.content
}

/** A number that isn't in quotes. */
private fun JsonElement.numberText(): String {
    val p = this as? JsonPrimitive
    if (p == null || p.isString || p is JsonNull || p.content == "true" || p.content == "false") notShaped("expected a number")
    return p.content
}

internal fun JsonElement.asBoolean(): Boolean {
    val p = this as? JsonPrimitive
    if (p == null || p.isString || p is JsonNull) notShaped("expected true or false")
    return when (p.content) {
        "true" -> true
        "false" -> false
        else -> notShaped("expected true or false")
    }
}

/** A whole number: `3`, or `3.0` and `3e2`, which are whole too. */
internal fun JsonElement.asLong(): Long {
    val text = numberText()
    text.toLongOrNull()?.let { return it }
    val d = text.toDoubleOrNull() ?: notShaped("expected a whole number")
    if (d % 1.0 != 0.0 || d < -9.223372036854776E18 || d >= 9.223372036854776E18) notShaped("expected a whole number")
    return d.toLong()
}

internal fun JsonElement.asInt(): Int {
    val n = asLong()
    if (n < Int.MIN_VALUE || n > Int.MAX_VALUE) notShaped("expected a smaller number")
    return n.toInt()
}

/** A whole number that isn't negative: a byte offset or a size. */
/** A whole number written as one (`3`, never `3.0`, `03`, `+3` or `3e0`), as Rust's serde reads an integer. */
internal fun JsonElement.asInteger(): Long {
    val text = numberText()
    if (!Regex("-?(0|[1-9][0-9]*)").matches(text)) notShaped("expected a whole number written as one")
    return text.toLongOrNull() ?: notShaped("expected a smaller number")
}

internal fun JsonElement.asUnsigned(): Long = asLong().also { if (it < 0) notShaped("expected a number that isn't negative") }

internal fun JsonElement.asDouble(): Double = numberText().toDoubleOrNull() ?: notShaped("expected a number")

internal inline fun <T> JsonElement.asList(read: (JsonElement) -> T): List<T> = asArray().map(read)

internal inline fun <T> JsonElement.asMap(read: (JsonElement) -> T): Map<String, T> =
    asObject().mapValues { read(it.value) }

/** The value at `key`, which must be there and not null. */
internal inline fun <T> JsonObject.required(key: String, read: (JsonElement) -> T): T {
    val value = this[key]
    if (value == null || value is JsonNull) notShaped("missing $key")
    return try {
        read(value)
    } catch (e: JsonShapeException) {
        throw JsonShapeException("$key: ${e.message}", e)
    }
}

/** The value at `key`, or null when it's missing or null. */
internal inline fun <T> JsonObject.optional(key: String, read: (JsonElement) -> T): T? {
    val value = this[key]
    if (value == null || value is JsonNull) return null
    return try {
        read(value)
    } catch (e: JsonShapeException) {
        throw JsonShapeException("$key: ${e.message}", e)
    }
}

/** What `read` gives, or null when what it reads is of the wrong shape. */
internal inline fun <T> lenient(read: () -> T?): T? = try {
    read()
} catch (_: JsonShapeException) {
    null
}

/** An object of the pairs whose value isn't null, in order. */
internal fun jsonObjectOf(vararg pairs: Pair<String, JsonElement?>): JsonObject =
    JsonObject(buildMap { for ((key, value) in pairs) if (value != null) put(key, value) })

internal val String?.json: JsonElement? get() = this?.let(::JsonPrimitive)
internal val Int?.json: JsonElement? get() = this?.let(::JsonPrimitive)
internal val Long?.json: JsonElement? get() = this?.let(::JsonPrimitive)
internal val Boolean?.json: JsonElement? get() = this?.let(::JsonPrimitive)
internal val List<String>?.json: JsonElement? get() = this?.let { list -> JsonArray(list.map(::JsonPrimitive)) }
internal val List<Int>?.jsonNumbers: JsonElement? get() = this?.let { list -> JsonArray(list.map(::JsonPrimitive)) }

/**
 * What a saved time is written as: seconds since the first moment of 2001 (UTC), as a number. The iPhone app before
 * this one saved its times that way, so the files it left on a phone still read.
 */
internal val SAVED_TIME_ORIGIN: Instant = Instant.fromEpochSeconds(978_307_200)

internal fun Instant.toSavedJson(): JsonElement = JsonPrimitive((this - SAVED_TIME_ORIGIN).toDouble(DurationUnit.SECONDS))

internal fun JsonElement.asSavedTime(): Instant {
    val seconds = asDouble()
    if (seconds.isNaN() || seconds.isInfinite()) notShaped("expected a time")
    val whole = floor(seconds)
    return Instant.fromEpochSeconds(SAVED_TIME_ORIGIN.epochSeconds + whole.toLong(), ((seconds - whole) * 1e9).roundToLong())
}

/**
 * Lets a @Serializable class hold one of the core's types: reads with its `fromJson` and writes with its `toJson`, so
 * a value reads the same whichever way it comes. Works with JSON only.
 */
@OptIn(ExperimentalSerializationApi::class)
open class JsonShapeSerializer<T>(
    private val name: String,
    private val read: (JsonElement) -> T,
    private val write: (T) -> JsonElement,
) : KSerializer<T> {
    override val descriptor: SerialDescriptor = SerialDescriptor(name, JsonElement.serializer().descriptor)

    override fun deserialize(decoder: Decoder): T {
        val json = decoder as? JsonDecoder ?: throw SerializationException("$name is read from JSON only")
        return try {
            read(json.decodeJsonElement())
        } catch (e: JsonShapeException) {
            throw SerializationException("$name: ${e.message}", e)
        }
    }

    override fun serialize(encoder: Encoder, value: T) {
        val json = encoder as? JsonEncoder ?: throw SerializationException("$name is written as JSON only")
        json.encodeJsonElement(write(value))
    }
}
