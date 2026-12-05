package ai.fleetlayer.mobile.core

import kotlinx.serialization.json.JsonElement

/**
 * Where the person may start a new session, and with what (`GET /v1/sessions/start`, sc-9584): each node's harnesses,
 * session managers, recent folders and room, and the node with the most room.
 */
data class StartOptions(val suggested: String?, val nodes: List<StartNode>) {
    fun node(name: String?): StartNode? = nodes.firstOrNull { it.node == name }

    companion object {
        fun fromJson(json: JsonElement): StartOptions {
            val o = json.asObject()
            return StartOptions(
                suggested = o.optional("suggested") { it.asString() },
                nodes = o.optional("nodes") { list -> list.asList { StartNode.fromJson(it) } } ?: emptyList(),
            )
        }
    }
}

data class StartNode(
    val node: String,
    val harnesses: List<String> = emptyList(),
    /** The node's running session managers; the first opens a session when none is named. */
    val managers: List<String> = emptyList(),
    /** The folders its sessions worked in, newest first. */
    val folders: List<String> = emptyList(),
    /** Why it has no room; null when it has. */
    val full: String? = null,
    /** Its room in words: "3 of 8 sessions, memory pressure warn". */
    val room: String? = null,
    val sessions: Int = 0,
    val maxSessions: Int? = null,
    val memAvailable: Long? = null,
    val memTotal: Long? = null,
    /** The policy asks the person to approve a start here first. */
    val ask: Boolean = false,
) {
    companion object {
        fun fromJson(json: JsonElement): StartNode {
            val o = json.asObject()
            val strings = { key: String -> o.optional(key) { list -> list.asList { it.asString() } } ?: emptyList() }
            return StartNode(
                node = o.required("node") { it.asString() },
                harnesses = strings("harnesses"),
                managers = strings("managers"),
                folders = strings("folders"),
                full = lenient { o.optional("full") { it.asString() } },
                room = lenient { o.optional("room") { it.asString() } },
                sessions = lenient { o.optional("sessions") { it.asInt() } } ?: 0,
                maxSessions = lenient { o.optional("maxSessions") { it.asInt() } },
                memAvailable = lenient { o.optional("memAvailable") { it.asLong() } },
                memTotal = lenient { o.optional("memTotal") { it.asLong() } },
                ask = lenient { o.optional("ask") { it.asBoolean() } } ?: false,
            )
        }
    }
}

/** A new session to start (`POST /v1/sessions/start`). Blank fields are left to the node's defaults. */
data class NewSession(
    val tab: String,
    val cwd: String,
    val node: String? = null,
    val harness: String? = null,
    val model: String? = null,
    val manager: String? = null,
    val prompt: String? = null,
    val tier: Int? = null,
) {
    fun toJson(): JsonElement {
        val blank = { s: String? -> s?.trim()?.ifEmpty { null } }
        return jsonObjectOf(
            "tab" to tab.trim().json,
            "cwd" to cwd.trim().json,
            "node" to blank(node).json,
            "harness" to blank(harness).json,
            "model" to blank(model).json,
            "manager" to blank(manager).json,
            "prompt" to prompt?.takeIf { it.isNotBlank() }.json,
            "tier" to tier.json,
        )
    }
}

/** What a start answers: where the new session is. */
data class Started(val node: String, val tab: String, val sessionId: String?) {
    /** Its ID in the fleet, as the app's sessions have them. */
    val id: String? get() = sessionId?.let { "$it@$node" }

    companion object {
        fun fromJson(json: JsonElement): Started {
            val o = json.asObject()
            return Started(o.required("node") { it.asString() }, o.required("tab") { it.asString() }, o.optional("sessionId") { it.asString() })
        }
    }
}
