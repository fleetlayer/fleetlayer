package ai.fleetlayer.mobile.core

import kotlinx.serialization.json.JsonElement

/**
 * The person's outside agents (`GET /v1/outside-agents`, sc-12803): agents in other apps that reach the fleet through
 * the door with a key of their own. An admin gets every person's ([admin]).
 */
data class OutsideAgentList(val admin: Boolean, val agents: List<OutsideAgent>) {
    fun agent(address: String): OutsideAgent? = agents.firstOrNull { it.address == address }

    companion object {
        fun fromJson(json: JsonElement): OutsideAgentList {
            val o = json.asObject()
            return OutsideAgentList(
                admin = lenient { o.optional("admin") { it.asBoolean() } } ?: false,
                agents = o.optional("agents") { list -> list.asList { OutsideAgent.fromJson(it) } } ?: emptyList(),
            )
        }
    }
}

data class OutsideAgent(
    /** `kiwi@muse`. */
    val address: String,
    val title: String? = null,
    /** `person:<handle>`, the person it acts for. */
    val owner: String = "",
    val createdAt: Long? = null,
    val rotatedAt: Long? = null,
    /** How many answers wait for it to read. */
    val answers: Int = 0,
    /** The allow rules that let it message sessions. */
    val mayMessage: List<OutsideRule> = emptyList(),
) {
    /** Its name as a list shows it: its title, else its address. */
    val name: String get() = title?.takeIf { it.isNotBlank() } ?: address

    /** The owner's handle, without `person:`. */
    val ownerHandle: String get() = owner.removePrefix("person:")

    /** When its key was made: the newest key's time. */
    val keyMadeAt: Long? get() = rotatedAt ?: createdAt

    /** Who it may message, in the rules' order, each once. */
    val reaches: List<String> get() = mayMessage.flatMap { it.to }.distinct()

    /** Who it may message, in the dashboard's words. */
    val reachWords: String
        get() = reaches.takeIf { it.isNotEmpty() }?.let { "Can message ${it.joinToString(", ")}" }
            ?: "Can't message anyone yet: a rule has to allow it"

    /** How many answers wait, in words; null when none do. */
    val answerWords: String?
        get() = when (answers) {
            0 -> null
            1 -> "1 answer waiting"
            else -> "$answers answers waiting"
        }

    companion object {
        fun fromJson(json: JsonElement): OutsideAgent {
            val o = json.asObject()
            return OutsideAgent(
                address = o.required("address") { it.asString() },
                title = lenient { o.optional("title") { it.asString() } },
                owner = lenient { o.optional("owner") { it.asString() } } ?: "",
                createdAt = lenient { o.optional("createdAt") { it.asLong() } },
                rotatedAt = lenient { o.optional("rotatedAt") { it.asLong() } },
                answers = lenient { o.optional("answers") { it.asInt() } } ?: 0,
                mayMessage = lenient { o.optional("mayMessage") { list -> list.asList { OutsideRule.fromJson(it) } } } ?: emptyList(),
            )
        }
    }
}

/** One allow rule that names the agent: the sessions it may message (`to`; empty for every session). */
data class OutsideRule(val to: List<String>, val why: String? = null, val until: String? = null) {
    companion object {
        fun fromJson(json: JsonElement): OutsideRule {
            val o = json.asObject()
            return OutsideRule(
                to = lenient { o.optional("to") { list -> list.asList { it.asString() } } } ?: emptyList(),
                why = lenient { o.optional("why") { it.asString() } },
                until = lenient { o.optional("until") { it.asString() } },
            )
        }
    }
}

/** An answer a session wrote back to an outside agent, waiting in its inbox. */
data class OutsideAnswer(
    val id: String,
    /** The session's address. */
    val from: String,
    val fromTitle: String? = null,
    val text: String,
    val at: Long? = null,
) {
    val fromName: String get() = fromTitle?.takeIf { it.isNotBlank() } ?: from

    companion object {
        fun fromJson(json: JsonElement): OutsideAnswer {
            val o = json.asObject()
            // The control plane numbers them; a string is read too.
            val id = o.required("id") { lenient { it.asLong().toString() } ?: it.asString() }
            return OutsideAnswer(
                id = id,
                from = o.optional("from") { it.asString() } ?: "",
                fromTitle = lenient { o.optional("fromTitle") { it.asString() } },
                text = o.optional("text") { it.asString() } ?: "",
                at = lenient { o.optional("at") { it.asLong() } },
            )
        }
    }
}

/** The requests, all as the person. An address goes in the path as it is: `@` is allowed there. */
object OutsideRequests {
    val list = APIRequest(path = "v1/outside-agents")

    fun add(address: String): APIRequest =
        APIRequest(method = "POST", path = "v1/outside-agents", body = requestBody(jsonObjectOf("address" to address.json)))

    fun newKey(address: String): APIRequest =
        APIRequest(method = "POST", path = "v1/outside-agents/$address/key", body = requestBody(jsonObjectOf()))

    fun remove(address: String): APIRequest = APIRequest(method = "DELETE", path = "v1/outside-agents/$address")

    fun inbox(address: String): APIRequest = APIRequest(path = "v1/outside-agents/$address/inbox")

    fun clear(address: String): APIRequest = APIRequest(method = "DELETE", path = "v1/outside-agents/$address/inbox")
}

suspend fun <T : Transport> Client<T>.outsideAgents(): OutsideAgentList = get(OutsideRequests.list) { OutsideAgentList.fromJson(it) }

/** Adds one of the person's own; its key, shown once. */
suspend fun <T : Transport> Client<T>.addOutsideAgent(address: String): String =
    get(OutsideRequests.add(address)) { json -> json.asObject().required("key") { it.asString() } }

/** A new key, shown once; the old one stops working. Refused without the person's passkey from the last ten minutes. */
suspend fun <T : Transport> Client<T>.newOutsideKey(address: String): String =
    get(OutsideRequests.newKey(address)) { json -> json.asObject().required("key") { it.asString() } }

suspend fun <T : Transport> Client<T>.removeOutsideAgent(address: String) {
    raw(OutsideRequests.remove(address))
}

suspend fun <T : Transport> Client<T>.outsideInbox(address: String): List<OutsideAnswer> =
    get(OutsideRequests.inbox(address)) { json -> json.asObject().optional("answers") { list -> list.asList { OutsideAnswer.fromJson(it) } } ?: emptyList() }

suspend fun <T : Transport> Client<T>.clearOutsideInbox(address: String) {
    raw(OutsideRequests.clear(address))
}
