package ai.fleetlayer.mobile.core

import kotlin.time.Duration
import kotlin.time.Duration.Companion.days
import kotlin.time.Duration.Companion.hours
import kotlin.time.Instant
import kotlinx.serialization.json.JsonElement

// Sharing a session with a person or a team (sc-9038), as the dashboard's Share pane does: the same API, as the person
// this device acts for. `GET /v1/shares?target=` lists a session's shares and says whether they may share it,
// `GET /v1/shares/people?to=` whom it may go to, `POST /v1/shares` shares it and `POST /v1/shares/<id>/end` stops a
// share. The control plane decides and records each one as theirs; a chat share also needs their passkey in the last
// ten minutes, which it checks itself.

/** What a session share lets them do: read it, or also chat (say things in it and approve its prompts). */
enum class ShareLevel(val raw: String) {
    READ("read"),
    CHAT("chat"),
}

/** How long a share lasts, as the dashboard offers it. */
enum class ShareLength(val title: String, val length: Duration?) {
    HOUR("An hour", 1.hours),
    DAY("A day", 1.days),
    WEEK("A week", 7.days),
    STOPPED("Until you stop it", null),
    ;

    /** When a share made `now` ends; null: when it's stopped. */
    fun until(now: Instant): Instant? = length?.let { now + it }
}

/** One of a session's shares, as `GET /v1/shares` lists it. */
data class SessionShare(
    val id: String,
    /** The person's handle, or null for a team share (or someone who has left). */
    val handle: String? = null,
    val name: String? = null,
    /** A team share's team. */
    val team: String? = null,
    val level: ShareLevel = ShareLevel.READ,
    /** RFC 3339; null: until it's stopped. */
    val until: String? = null,
    /** Who shared it: `person:<handle>`, or an agent. */
    val by: String? = null,
) {
    /** Whom it's with, as the dashboard names them. */
    val whom: String
        get() = when {
            team != null -> "team $team"
            !handle.isNullOrEmpty() -> handle
            !name.isNullOrEmpty() -> name
            else -> "someone who left"
        }

    val ends: Instant? get() = parseTime(until)

    companion object {
        fun fromJson(json: JsonElement): SessionShare {
            val o = json.asObject()
            val with = lenient { o.optional("with") { it.asObject() } }
            return SessionShare(
                id = o.required("id") { it.asString() },
                handle = with?.let { w -> lenient { w.optional("handle") { it.asString() } } },
                name = with?.let { w -> lenient { w.optional("name") { it.asString() } } },
                team = with?.let { w -> lenient { w.optional("team") { it.asString() } } },
                // A level this version doesn't know is shown as the lesser one.
                level = if (lenient { o.optional("level") { it.asString() } } == ShareLevel.CHAT.raw) ShareLevel.CHAT else ShareLevel.READ,
                until = lenient { o.optional("until") { it.asString() } },
                by = lenient { o.optional("by") { it.asString() } },
            )
        }
    }
}

/** `GET /v1/shares?target=`: a session's shares (all of them for someone who may share it), and whether they may. */
data class SessionShares(val shares: List<SessionShare> = emptyList(), val mayShare: Boolean = false) {
    companion object {
        fun fromJson(json: JsonElement): SessionShares {
            val o = json.asObject()
            return SessionShares(
                // A share that doesn't read is left out, not the whole list.
                shares = o.required("shares") { list -> list.asArray().mapNotNull { lenient { SessionShare.fromJson(it) } } },
                mayShare = lenient { o.optional("may_share") { it.asBoolean() } } ?: false,
            )
        }
    }
}

/** `GET /v1/shares/people?to=`: whom a session may be shared with. Empty unless the person may share it. */
data class SharePeople(val people: List<Person> = emptyList(), val teams: List<String> = emptyList()) {
    data class Person(val handle: String, val name: String? = null) {
        /** "Dana Reyes (dana)", or the handle alone. */
        val label: String get() = if (name.isNullOrEmpty() || name == handle) handle else "$name ($handle)"
    }

    companion object {
        fun fromJson(json: JsonElement): SharePeople {
            val o = json.asObject()
            return SharePeople(
                people = lenient {
                    o.optional("people") { list ->
                        list.asArray().mapNotNull { p ->
                            lenient {
                                val po = p.asObject()
                                Person(handle = po.required("handle") { it.asString() }, name = lenient { po.optional("name") { it.asString() } })
                            }
                        }
                    }
                } ?: emptyList(),
                teams = lenient { o.optional("teams") { list -> list.asArray().mapNotNull { t -> lenient { t.asString() } } } } ?: emptyList(),
            )
        }
    }
}

/** What `POST /v1/shares` did: shared, or waiting for an approval. */
sealed class Shared {
    data class Done(val share: SessionShare) : Shared()

    data class Pending(val reason: String?) : Shared()

    companion object {
        fun fromJson(json: JsonElement): Shared {
            val o = json.asObject()
            if (lenient { o.optional("pending") { it.asString() } } != null) {
                return Pending(lenient { o.optional("reason") { it.asString() } }?.takeIf { it.isNotEmpty() })
            }
            return Done(o.required("share") { SessionShare.fromJson(it) })
        }
    }
}

/** What a session share names: `session:<session ID>@<node>`, kept by ID so a renamed tab keeps its shares. */
val Session.shareTarget: String get() = "session:$sessionId@$node"

fun APIRequest.Companion.shares(target: String): APIRequest =
    APIRequest(path = "v1/shares", query = listOf(QueryItem("target", target)))

fun APIRequest.Companion.sharePeople(target: String): APIRequest =
    APIRequest(path = "v1/shares/people", query = listOf(QueryItem("to", target)))

/** Shares `target` with `to` (a handle, or `team:<name>`) until `until` (none: until it's stopped). */
fun APIRequest.Companion.share(target: String, to: String, level: ShareLevel, until: Instant?): APIRequest {
    val body = jsonObjectOf(
        "target" to target.json, "to" to to.json, "verb" to level.raw.json, "until" to until?.let { Instant.fromEpochSeconds(it.epochSeconds) }?.toString().json,
    )
    return APIRequest(method = "POST", path = "v1/shares", body = requestBody(body))
}

/** Stops a share; null for an ID that can't be one (it never goes into an address). */
fun APIRequest.Companion.endShare(id: String): APIRequest? {
    if (!Approval.isID(id)) return null
    return APIRequest(method = "POST", path = "v1/shares/$id/end")
}

suspend fun <T : Transport> Client<T>.shares(target: String): SessionShares = get(APIRequest.shares(target)) { SessionShares.fromJson(it) }

suspend fun <T : Transport> Client<T>.sharePeople(target: String): SharePeople = get(APIRequest.sharePeople(target)) { SharePeople.fromJson(it) }

/**
 * Shares a session. `Refused` with the control plane's own words when it won't: not theirs to share, nobody of that
 * name, or a chat share without a recent passkey.
 */
suspend fun <T : Transport> Client<T>.share(target: String, to: String, level: ShareLevel, until: Instant?): Shared =
    get(APIRequest.share(target, to, level, until)) { Shared.fromJson(it) }

/** Stops a share. One that's already gone is as good. */
suspend fun <T : Transport> Client<T>.endShare(id: String) {
    val request = APIRequest.endShare(id) ?: throw APIError.NotFound
    try {
        raw(request)
    } catch (_: APIError.NotFound) {
    }
}
