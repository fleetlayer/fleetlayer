package dev.fleetlayer.core

import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicLong
import kotlin.coroutines.resume
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.launch
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.put

/** The Swift library's JNI functions. Everything crosses as UTF-8 bytes; see `FleetlayerCore` for what to call. */
internal object Native {
    init {
        // An app loads it by name from its own lib/<ABI>; a program run outside an app names the file.
        val file = System.getProperty("fleetlayer.core.library")
        if (file != null) System.load(file) else System.loadLibrary("FleetlayerCoreAndroid")
    }

    external fun call(method: ByteArray, input: ByteArray): ByteArray
    external fun attach(host: Host)
    external fun start(callId: Long, method: ByteArray, input: ByteArray)
    external fun answer(requestId: Long, status: Int, body: ByteArray?)
}

/** What the Swift core calls back, from its own threads. */
internal interface Host {
    /** An HTTP request to carry; its answer goes to `Native.answer(requestId, …)`. */
    fun send(requestId: Long, meta: ByteArray, body: ByteArray?)

    /** The result of `Native.start(callId, …)`. */
    fun done(callId: Long, result: ByteArray, unused: ByteArray?)
}

class HttpRequest(val method: String, val url: String, val contentType: String?, val body: ByteArray?)

class HttpAnswer(val status: Int, val body: ByteArray)

/** A refusal from the core: `kind` is one of its error names (`signedOut`, `nodeOffline`, `badInput`, …). */
class CoreError(val kind: String, message: String?, val temporary: Boolean) : Exception(message ?: kind)

/** Where the core keeps what must outlive the app (a sender's outbox, its last tries) and finds a message's pictures. */
interface Store {
    /** Keeps `bytes` under `owner` and `name`, written before it returns. */
    suspend fun save(owner: String, name: String, bytes: ByteArray)

    /** The bytes kept under `owner` and `name`, or null. */
    suspend fun read(owner: String, name: String): ByteArray?
}

/**
 * The phone app's shared core. `http` sends a request to the control plane (adding the device's token) and returns
 * its answer, or null when none came: OkHttp or Ktor in an app, anything in a test. `store` is needed for senders.
 */
class FleetlayerCore(
    private val base: String, private val store: Store? = null, private val http: suspend (HttpRequest) -> HttpAnswer?,
) : Host {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val calls = ConcurrentHashMap<Long, (ByteArray) -> Unit>()
    private val nextCall = AtomicLong()

    init {
        Native.attach(this)
    }

    /** A rule that needs only its input (`spoken`, `arrange`, `timelineApply`, `outbox`, …). */
    fun call(method: String, input: JsonObject): JsonElement =
        unwrap(Native.call(method.toByteArray(), input.toString().toByteArray()))

    /**
     * A call to the control plane (`sessions`, `timeline`) or to a sender (`senderOpen`, `senderChange`, `senderDrain`,
     * `senderClose`): the core decides the requests, `http` carries them.
     */
    suspend fun start(method: String, input: JsonObject): JsonElement {
        val id = nextCall.incrementAndGet()
        val asked = JsonObject(input + ("base" to JsonPrimitive(base)))
        val result = suspendCancellableCoroutine<ByteArray> { waiting ->
            calls[id] = { waiting.resume(it) }
            waiting.invokeOnCancellation { calls.remove(id) }
            Native.start(id, method.toByteArray(), asked.toString().toByteArray())
        }
        return unwrap(result)
    }

    fun spoken(text: String): String = call("spoken", buildJsonObject { put("text", text) }).jsonPrimitive.content

    override fun send(requestId: Long, meta: ByteArray, body: ByteArray?) {
        // Called on one of Swift's threads: whatever goes wrong here, the request is answered ("none came"), or the
        // call that asked for it would wait for ever.
        val m = runCatching { Json.parseToJsonElement(meta.decodeToString()).jsonObject }.getOrNull()
        fun text(key: String) = runCatching { m?.get(key)?.jsonPrimitive?.content }.getOrNull()
        scope.launch {
            val answer = runCatching {
                when (text("kind")) {
                    "http" -> http(HttpRequest(text("method")!!, text("url")!!, text("contentType"), body))
                    "save" -> store?.let { it.save(text("owner")!!, text("name")!!, body ?: ByteArray(0)); HttpAnswer(200, ByteArray(0)) }
                    "read" -> HttpAnswer(404, ByteArray(0)).let { none ->
                        store?.read(text("owner")!!, text("name")!!)?.let { HttpAnswer(200, it) } ?: none
                    }
                    else -> null
                }
            }.getOrNull()
            Native.answer(requestId, answer?.status ?: -1, answer?.body)
        }
    }

    override fun done(callId: Long, result: ByteArray, unused: ByteArray?) {
        calls.remove(callId)?.invoke(result)
    }

    private fun unwrap(bytes: ByteArray): JsonElement {
        val answer = Json.parseToJsonElement(bytes.decodeToString()).jsonObject
        answer["error"]?.jsonObject?.let { e ->
            throw CoreError(
                e.getValue("kind").jsonPrimitive.content, e["message"]?.jsonPrimitive?.content,
                e["temporary"]?.jsonPrimitive?.content == "true")
        }
        return answer.getValue("ok")
    }
}
