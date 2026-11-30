package dev.fleetlayer.core

import java.net.HttpURLConnection
import java.net.InetAddress
import java.net.ServerSocket
import java.net.URL
import kotlin.concurrent.thread
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withContext
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.put

// Calls the Swift core through JNI from Kotlin, with the JSON the core's own tests read. Run by scripts/android-test.sh.

// The fleet from the core's `theFleetIsReadAsTheControlPlaneSendsIt`, with a second node and two more sessions.
private const val FLEET = """
{"nodes": [{"name": "server", "machine": "server", "user": "sam", "version": "0.4.6", "createdAt": 1,
            "lastSeenAt": 2, "publicKey": null, "online": true},
           {"name": "laptop", "machine": "Sam's laptop", "user": "sam", "online": true}],
 "sessions": [
   {"node": "server", "sessionId": "45be65c7", "cwd": "/home/sam/app", "title": "planning",
    "meta": {"harness": "claude", "tab": "planning", "order": 3, "status": "blocked",
             "statusChangedAt": "2026-11-29T01:02:03.250Z", "running": true, "prompt": {"id": "p1"}},
    "summary": {"text": "Split the migration?"}, "mark": {"unread": false, "muted": true}},
   {"node": "server", "sessionId": "9f1e", "meta": {"status": "resting", "prompt": null}, "ended": {"at": "x"}},
   {"node": "server", "sessionId": "aa01", "meta": {"tab": "api 10", "order": 1, "status": "working", "running": true}},
   {"node": "laptop", "sessionId": "bb02", "cwd": "/Users/sam/notes",
    "meta": {"tab": "Ünïcode 🚀", "order": 0, "status": "idle", "statusChangedAt": "2026-11-29T01:02:03Z", "running": true},
    "mark": {"unread": true, "muted": false}}
 ]}
"""

// The page from the core's `aPageIsReadAsTheControlPlaneSendsIt`, with an answer after the tool call.
private const val PAGE = """
{"sessionId": "s", "epoch": "ab", "size": 900, "offset": 0, "next": 900, "items": [
  {"id": "0.0", "kind": "user", "text": "From the phone: fix it\nPicture:[Image #12]", "images": 1},
  {"id": "40.1", "kind": "tool", "tool": {"id": "t1", "name": "Bash", "summary": "ls"}},
  {"id": "60.0", "kind": "result", "tool": {"id": "t1"}},
  {"id": "80.0", "kind": "something new"},
  {"id": "90.0", "kind": "assistant", "text": "Done 👍"}]}
"""

private var checks = 0

private fun expect(what: String, ok: Boolean) {
    checks++
    if (!ok) throw AssertionError("not so: $what")
}

private fun names(sections: JsonElement) = sections.jsonObject.getValue("sections").jsonArray.map { section ->
    section.jsonObject["title"]?.jsonPrimitive?.content to
        section.jsonObject.getValue("sessions").jsonArray.map { it.jsonObject.getValue("name").jsonPrimitive.content }
}

fun main(args: Array<String>) = runBlocking<Unit> {
    // Loading the library and its first call, before anything else is set up.
    val loading = System.nanoTime()
    Native.call("spoken".toByteArray(), """{"text": "x"}""".toByteArray())
    val loaded = (System.nanoTime() - loading) / 1e6
    val seen = java.util.Collections.synchronizedList(mutableListOf<String>())
    val said = java.util.Collections.synchronizedList(mutableListOf<String>())
    val kept = java.util.concurrent.ConcurrentHashMap<String, ByteArray>()
    val store = object : Store {
        override suspend fun save(owner: String, name: String, bytes: ByteArray) { kept["$owner/$name"] = bytes }
        override suspend fun read(owner: String, name: String) = kept["$owner/$name"]
    }
    // A control plane on this machine: plain sockets and HttpURLConnection, which a JVM and Android both have.
    val server = ServerSocket(0, 16, InetAddress.getByName("127.0.0.1"))
    thread(isDaemon = true) {
        while (true) {
            val socket = try { server.accept() } catch (e: Exception) { break }
            socket.use {
                val lines = it.getInputStream().bufferedReader()
                val (method, target) = lines.readLine().split(" ")
                var token: String? = null
                var length = 0
                while (true) {
                    val line = lines.readLine()
                    if (line.isNullOrEmpty()) break
                    if (line.startsWith("Authorization:", ignoreCase = true)) token = line.substringAfter(":").trim()
                    if (line.startsWith("Content-Length:", ignoreCase = true)) length = line.substringAfter(":").trim().toInt()
                }
                // What was posted (ASCII in this test, so characters are bytes).
                val posted = CharArray(length).also { chars -> var at = 0; while (at < length) at += lines.read(chars, at, length - at) }
                if (length > 0) said += String(posted)
                seen += "$method $target $token"
                val (status, body) = when (target.substringBefore("?")) {
                    "/v1/fleet" -> 200 to FLEET
                    "/v1/sessions/timeline" -> 200 to PAGE
                    "/v1/sessions/say" -> 200 to "{}"
                    else -> 401 to """{"error": "unauthorized"}"""
                }
                val bytes = body.toByteArray()
                it.getOutputStream().write(
                    "HTTP/1.1 $status X\r\nContent-Type: application/json\r\nContent-Length: ${bytes.size}\r\nConnection: close\r\n\r\n".toByteArray() + bytes)
            }
        }
    }
    val core = FleetlayerCore("http://127.0.0.1:${server.localPort}/", store) { request ->
        withContext(Dispatchers.IO) {
            val asked = URL(request.url).openConnection() as HttpURLConnection
            asked.requestMethod = request.method
            asked.setRequestProperty("Authorization", "Bearer device-token")
            request.body?.let { body -> asked.doOutput = true; asked.outputStream.use { it.write(body) } }
            val status = asked.responseCode
            HttpAnswer(status, (if (status < 400) asked.inputStream else asked.errorStream).use { it.readBytes() })
        }
    }

    // A deliberate trap inside Swift, to see what a crash looks like from outside.
    if (args.contains("trap")) {
        println("calling a Swift trap")
        core.call("_trap", buildJsonObject {})
    }

    // 1. What a message says (the core's `spoken`, with its regular expression), emoji kept whole across JNI.
    val first = core.spoken("From the phone: Two 🚀\nPictures:[Image #3] [Image #4]")
    expect("spoken drops the note and the pictures line", first == "Two 🚀")
    expect("spoken keeps other text", core.spoken("Picture (kept for 30 days): where?") == "Picture (kept for 30 days): where?")

    // 2. The Sessions list arranged from the control plane's JSON.
    val fleet = Json.parseToJsonElement(FLEET)
    val byMachine = core.call("arrange", buildJsonObject {
        put("fleet", fleet); put("grouping", "machine"); put("order", "manager")
        put("nowMs", 1795914153000) // 2026-11-29T01:02:33Z: half a minute after the laptop's session finished
    })
    expect("groups in name order, sessions in their manager's", names(byMachine) == listOf(
        "Sam's laptop" to listOf("Ünïcode 🚀"), "server" to listOf("api 10", "planning", "9f1e")))
    val rows = byMachine.jsonObject.getValue("sections").jsonArray.flatMap { it.jsonObject.getValue("sessions").jsonArray }
        .associate { it.jsonObject.getValue("name").jsonPrimitive.content to it.jsonObject }
    expect("marks", rows.mapValues { it.value.getValue("mark").jsonPrimitive.content } == mapOf(
        "Ünïcode 🚀" to "justFinished", "api 10" to "working", "planning" to "needsYou", "9f1e" to "stopped"))
    expect("home as ~", rows.getValue("planning").getValue("cwd").jsonPrimitive.content == "~/app" &&
        rows.getValue("Ünïcode 🚀").getValue("cwd").jsonPrimitive.content == "~/notes")
    val found = core.call("arrange", buildJsonObject { put("fleet", fleet); put("grouping", "none"); put("search", "UNICODE") })
    expect("search ignores case and accents", names(found) == listOf(null to listOf("Ünïcode 🚀")))

    // 3. A timeline page applied to nothing held, then the same page again.
    val request = buildJsonObject { put("kind", "newest") }
    val applied = core.call("timelineApply", buildJsonObject { put("page", Json.parseToJsonElement(PAGE)); put("request", request) }).jsonObject
    expect("five items appended", applied.getValue("change").jsonObject.let {
        it.getValue("kind").jsonPrimitive.content == "appended" && it.getValue("count").jsonPrimitive.content == "5" })
    val shown = applied.getValue("rows").jsonArray.map { it.jsonObject }
    expect("rows: said, fold, other, answer", shown.map { it.getValue("type").jsonPrimitive.content } == listOf("item", "fold", "item", "item"))
    expect("the person's words", shown[0].getValue("spoken").jsonPrimitive.content == "fix it")
    expect("the fold's line", shown[1].getValue("summary").jsonPrimitive.content == "Ran 1 shell command")
    expect("the final answer", shown[3].getValue("final").jsonPrimitive.content == "true" &&
        shown[3].getValue("item").jsonObject.getValue("text").jsonPrimitive.content == "Done 👍")
    val again = core.call("timelineApply", buildJsonObject {
        put("timeline", applied.getValue("timeline")); put("page", Json.parseToJsonElement(PAGE)); put("request", request)
        put("all", true)
    }).jsonObject
    expect("nothing new the second time", again.getValue("change").jsonObject.getValue("kind").jsonPrimitive.content == "unchanged")
    expect("an open fold shows its call", again.getValue("rows").jsonArray.map { it.jsonObject.getValue("type").jsonPrimitive.content } ==
        listOf("item", "fold", "tool", "item", "item"))

    // 4. The outbox: a message goes out, the control plane can't say what happened, the person decides.
    fun outbox(held: JsonElement?, op: String) = core.call("outbox", buildJsonObject {
        held?.let { put("outbox", it) }; put("op", Json.parseToJsonElement(op))
    }).jsonObject
    var box = outbox(null, """{"kind": "enqueue", "id": "m1", "to": "planning@server", "text": "one", "createdAtMs": 1}""")
    box = outbox(box["outbox"], """{"kind": "enqueue", "id": "m2", "to": "planning@server", "text": "two", "createdAtMs": 2}""")
    expect("the oldest goes first", box.getValue("next").jsonArray.map { it.jsonObject.getValue("id").jsonPrimitive.content } == listOf("m1"))
    box = outbox(box["outbox"], """{"kind": "sending", "id": "m1"}""")
    box = outbox(box["outbox"], """{"kind": "record", "id": "m1", "status": 409, "body": "{\"error\": \"outcome_unknown\"}"}""")
    val states = box.getValue("messages").jsonArray.map { it.jsonObject }
    expect("held for the person, the next one waits behind it", states[0].getValue("state").jsonPrimitive.content == "held" &&
        states[0].getValue("why").jsonPrimitive.content == "outcomeUnknown" && box.getValue("next").jsonArray.isEmpty() &&
        states[1].getValue("stoppedAhead").jsonPrimitive.content == "1")

    // 5. The core's own Client, asking through Kotlin's HTTP: a suspend call that Swift's async code answers.
    val live = core.start("sessions", buildJsonObject { put("grouping", "node"); put("order", "alphabetical") })
    expect("the fleet fetched and arranged", names(live) == listOf(
        "laptop" to listOf("Ünïcode 🚀"), "server" to listOf("9f1e", "api 10", "planning")))
    val conversation = core.start("timeline", buildJsonObject {
        put("to", "planning@server"); put("request", buildJsonObject { put("kind", "after"); put("cursor", 900) })
        put("timeline", applied.getValue("timeline"))
    }).jsonObject
    expect("a page fetched and applied", conversation.getValue("change").jsonObject.getValue("kind").jsonPrimitive.content == "unchanged")
    expect("the core's URLs and the host's token", seen == listOf(
        "GET /v1/fleet Bearer device-token", "GET /v1/sessions/timeline?to=planning@server&after=900 Bearer device-token"))
    val refused = runCatching { core.start("nothing", buildJsonObject {}) }.exceptionOrNull() as? CoreError
    expect("an error crosses as its kind", refused?.kind == "unknownMethod")

    // 6. A sender: the core's own Sender kept open between calls, sending through Kotlin's HTTP and saving the
    // outbox through Kotlin's store around every try.
    core.start("senderOpen", buildJsonObject { put("sender", "fleet-1") })
    for (id in listOf("m1", "m2")) core.start("senderChange", buildJsonObject {
        put("sender", "fleet-1")
        put("op", Json.parseToJsonElement("""{"kind": "enqueue", "id": "$id", "to": "planning@server", "text": "$id", "createdAtMs": 1}"""))
    })
    val drained = core.start("senderDrain", buildJsonObject { put("sender", "fleet-1") }).jsonObject
    expect("both messages went, in order, nothing to try later", drained.getValue("later").jsonPrimitive.content == "false" &&
        said.map { Json.parseToJsonElement(it).jsonObject.getValue("messageId").jsonPrimitive.content } == listOf("m1", "m2") &&
        seen.takeLast(2) == List(2) { "POST /v1/sessions/say Bearer device-token" })
    expect("the outbox was saved through the store, empty now", kept["fleet-1/outbox"]?.decodeToString()?.contains("m1") == false &&
        kept.containsKey("fleet-1/tries"))
    core.start("senderClose", buildJsonObject { put("sender", "fleet-1") })

    // How long calls take once loaded.
    val big = buildJsonObject { put("fleet", fleet); put("grouping", "machine") }
    val began = System.nanoTime()
    repeat(1000) { core.call("arrange", big) }
    val each = (System.nanoTime() - began) / 1e3 / 1000
    server.close()
    println("on ${System.getProperty("java.vm.name")} ${System.getProperty("java.vm.version")}, ${System.getProperty("os.arch")}")
    println("load + first call: %.1f ms; arrange (4 sessions): %.0f microseconds a call".format(loaded, each))
    println("$checks checks passed")
    System.exit(0)
}
