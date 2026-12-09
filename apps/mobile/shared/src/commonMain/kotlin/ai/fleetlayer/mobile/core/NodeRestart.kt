package ai.fleetlayer.mobile.core

import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonPrimitive

/**
 * A node's rolling restart from Restart sessions (sc-10469), as the fleet shows it on the node (`restarting`) while it
 * runs and a while after: how many of how many are back, and session IDs (the one restarting now, those passed over,
 * the one it stopped at), only of sessions this person may read. `yours` when this person started it: only they (or an
 * admin, from elsewhere) may stop it, and `stopped` once someone has (sc-10491).
 */
data class NodeRestart(
    val of: Int,
    val done: Int,
    val current: String? = null,
    val skipped: List<String> = emptyList(),
    val failed: String? = null,
    val ended: Boolean = false,
    val stopped: Boolean = false,
    val yours: Boolean = false,
) {
    /** Whether this person may stop it now: they started it, and it's still going. */
    val canStop: Boolean get() = yours && !ended && !stopped

    /** In words, for the node's heading: a session by `name` (its tab, from its ID) when this person has it in their list. */
    fun words(name: (String) -> String?): String = buildString {
        append(
            when {
                stopped && ended -> "Stopped after $done of $of"
                stopped -> "Stopping after this one: $done of $of"
                ended -> "Restarted $done of $of"
                else -> "Restarting $done of $of"
            },
        )
        current?.takeIf { !ended }?.let(name)?.let { append(": $it") }
        if (skipped.isNotEmpty()) append(", ${skipped.size} passed over")
        failed?.let { append(", stopped at ${name(it) ?: "a session"}") }
    }

    fun toJson(): JsonElement = jsonObjectOf(
        "of" to of.json, "done" to done.json, "current" to current.json, "ended" to ended.json,
        "skipped" to JsonArray(skipped.map(::JsonPrimitive)), "failed" to failed.json,
        "stopped" to stopped.json, "yours" to yours.json,
    )

    companion object {
        fun fromJson(json: JsonElement): NodeRestart {
            val o = json.asObject()
            return NodeRestart(
                of = o.required("of") { it.asInt() },
                done = o.required("done") { it.asInt() },
                current = lenient { o.optional("current") { it.asString() } },
                skipped = lenient { o.optional("skipped") { list -> list.asArray().map { it.asString() } } }.orEmpty(),
                failed = lenient { o.optional("failed") { it.asString() } },
                ended = lenient { o.optional("ended") { it.asBoolean() } } ?: false,
                stopped = lenient { o.optional("stopped") { it.asBoolean() } } ?: false,
                yours = lenient { o.optional("yours") { it.asBoolean() } } ?: false,
            )
        }
    }
}
