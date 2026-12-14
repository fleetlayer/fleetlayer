package ai.fleetlayer.mobile.core

import kotlinx.serialization.json.JsonElement

/**
 * Where the person may start a new session, and with what (`GET /v1/sessions/start`, sc-9584): each node's harnesses,
 * session managers, recent folders and room, and the node with the most room.
 */
data class StartOptions(
    val suggested: String?,
    val nodes: List<StartNode>,
    /** Machines the person may start on that have no agent installed (sc-12513), each with what to do about it. */
    val unavailable: List<NoAgent> = emptyList(),
) {
    fun node(name: String?): StartNode? = nodes.firstOrNull { it.node == name }

    companion object {
        fun fromJson(json: JsonElement): StartOptions {
            val o = json.asObject()
            return StartOptions(
                suggested = o.optional("suggested") { it.asString() },
                nodes = o.optional("nodes") { list -> list.asList { StartNode.fromJson(it) } } ?: emptyList(),
                // An older control plane sends none. An entry missing its node or reason is skipped, not a failure.
                unavailable = o.optional("unavailable") { list -> list.asList { runCatching { NoAgent.fromJson(it) }.getOrNull() }.filterNotNull() }
                    ?: emptyList(),
            )
        }
    }
}

/** A machine with no agent to start, and the control plane's sentence on what to do, shown as it comes. */
data class NoAgent(val node: String, val reason: String, val owner: String? = null) {
    companion object {
        fun fromJson(json: JsonElement): NoAgent {
            val o = json.asObject()
            return NoAgent(
                node = o.required("node") { it.asString() },
                reason = o.required("reason") { it.asString() },
                owner = o.optional("owner") { it.asString() },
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
    /** The models each harness may choose, where the node knows them. */
    val models: Map<String, List<String>> = emptyMap(),
    /** Its named ways to start a session (`presets:` in its node.yaml). */
    val presets: List<StartPreset> = emptyList(),
    /** Whose it is: `yours`, `team:<name>` (the team reads its sessions), `tenant`, or null for nobody. */
    val owner: String? = null,
    /** The name a start with none typed gets, per harness (`{"claude": "claude-3"}`, sc-12518). */
    val defaultTabs: Map<String, String> = emptyMap(),
    /**
     * Where a start with no folder works: `<folderRoot>/<its name, made safe>`, made by the computer (`~/fleetlayer`).
     * Null from a control plane older than sc-12518, which needs a name and a folder for every start.
     */
    val folderRoot: String? = null,
) {
    /** Whether a start may leave its name and folder to the computer. */
    val namesItself: Boolean get() = folderRoot != null

    /**
     * The folder a start named `tab` with no folder works in: the control plane's rule (`scratch::folder`), so the
     * placeholder says what the computer will make.
     */
    fun folderFor(tab: String): String {
        val name = StringBuilder()
        for (c in tab.trim().lowercase()) {
            if (c.isLetterOrDigit() || c == '-' || c == '_' || c == '.') name.append(c) else if (!name.endsWith("-")) name.append('-')
        }
        val safe = name.toString().trimStart('.', '-').trimEnd('-').take(64)
        return "${folderRoot ?: "~/fleetlayer"}/${safe.ifEmpty { "session" }}"
    }

    /**
     * Who else reads the sessions started here, in words: a team's name, or "everyone" on the organisation's own
     * machine. Null on the person's own machine, and on one nobody owns (only admins read it once there are several
     * people, and on a fleet of one, nobody else is there).
     */
    val sharedWith: String?
        get() = when {
            owner == "tenant" -> "everyone"
            owner?.startsWith("team:") == true -> owner.removePrefix("team:").ifEmpty { null }
            else -> null
        }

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
                models = lenient {
                    o.optional("models") { m -> m.asObject().mapValues { (_, list) -> list.asList { it.asString() } } }
                } ?: emptyMap(),
                presets = lenient { o.optional("presets") { list -> list.asList { StartPreset.fromJson(it) } } } ?: emptyList(),
                owner = lenient { o.optional("owner") { it.asString() } }?.takeIf { it.isNotBlank() },
                defaultTabs = lenient { o.optional("defaultTabs") { m -> m.asObject().mapValues { (_, t) -> t.asString() } } } ?: emptyMap(),
                folderRoot = lenient { o.optional("folderRoot") { it.asString() } }?.takeIf { it.isNotBlank() },
            )
        }
    }
}

/** A node's named way to start a session: its harness, and the model and effort it runs with. */
data class StartPreset(val name: String, val harness: String, val model: String? = null, val effort: String? = null) {
    companion object {
        fun fromJson(json: JsonElement): StartPreset {
            val o = json.asObject()
            return StartPreset(
                name = o.required("name") { it.asString() },
                harness = o.required("harness") { it.asString() },
                model = lenient { o.optional("model") { it.asString() } },
                effort = lenient { o.optional("effort") { it.asString() } },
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
    /** One of the node's presets, by name, in place of a harness and model. */
    val preset: String? = null,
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
            "preset" to blank(preset).json,
        )
    }
}

/**
 * What a start answers: where the new session is. [screen] names what a session that opened anyway waits at, as the
 * computer read it: `first-run`, `login` or `trust` (sc-12890), or null.
 */
data class Started(val node: String, val tab: String, val sessionId: String?, val screen: String? = null) {
    /** Its ID in the fleet, as the app's sessions have them. */
    val id: String? get() = sessionId?.let { "$it@$node" }

    companion object {
        fun fromJson(json: JsonElement): Started {
            val o = json.asObject()
            return Started(o.required("node") { it.asString() }, o.required("tab") { it.asString() }, o.optional("sessionId") { it.asString() })
        }
    }
}
