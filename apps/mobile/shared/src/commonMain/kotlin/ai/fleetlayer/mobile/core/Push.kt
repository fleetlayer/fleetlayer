package ai.fleetlayer.mobile.core

import kotlin.coroutines.cancellation.CancellationException
import kotlin.io.encoding.Base64
import kotlinx.serialization.json.JsonElement

/**
 * Push notifications (sc-9545). The control plane offers the relays it may push through (`GET /v1/me`'s `push`); the
 * phone registers its system push token with one of them, which gives back a handle (the right to push to this phone)
 * and a key (the right to change or remove the registration). The phone then gives its control plane the relay, the
 * handle and the recipient of a key only the phone holds (`PUT /v1/me/push`), and the control plane seals every
 * notification to that key: the relay, Apple and Google carry it without being able to read it.
 *
 * Each fleet gets its own key and handle, so a notification says by the key that opens it which fleet it's from, and
 * signing out of one fleet takes only its registration away.
 */
data class PushOffer(
    /** The relays this control plane pushes through, the first one preferred. Empty: it doesn't push. */
    val relays: List<String>,
    /** Whether it already has a push registration for this device. */
    val on: Boolean,
) {
    companion object {
        fun fromJson(json: JsonElement): PushOffer {
            val o = json.asObject()
            return PushOffer(
                relays = o.optional("relays") { list -> list.asList { it.asString() } } ?: emptyList(),
                on = o.optional("on") { it.asBoolean() } ?: false,
            )
        }
    }
}

/** What the phone keeps of one fleet's push registration. The seed is the key that opens its notifications. */
data class PushRegistration(
    val relay: String,
    val handle: String,
    val key: String,
    /** The system push token it was registered with, to notice when the system gives a new one. */
    val token: String,
    val platform: String,
    /** The identity's 32 bytes, base64. */
    val seed: String,
    /** Whether the control plane has been given this registration. */
    val given: Boolean = false,
    /** Whether the control plane was told this phone opens badge updates ([PushPlatform.badges]). */
    val badges: Boolean = false,
) {
    fun toJson(): JsonElement = jsonObjectOf(
        "relay" to relay.json,
        "handle" to handle.json,
        "key" to key.json,
        "token" to token.json,
        "platform" to platform.json,
        "seed" to seed.json,
        "given" to given.json,
        "badges" to badges.json,
    )

    val seedBytes: ByteArray get() = Base64.Default.decode(seed)

    companion object {
        fun fromJson(json: JsonElement): PushRegistration {
            val o = json.asObject()
            return PushRegistration(
                relay = o.required("relay") { it.asString() },
                handle = o.required("handle") { it.asString() },
                key = o.required("key") { it.asString() },
                token = o.required("token") { it.asString() },
                platform = o.required("platform") { it.asString() },
                seed = o.required("seed") { it.asString() },
                given = o.optional("given") { it.asBoolean() } ?: false,
                badges = o.optional("badges") { it.asBoolean() } ?: false,
            )
        }

        fun read(text: String): PushRegistration? = lenient { readJson(text) { fromJson(it) } }
    }
}

/** What the platform gives push: its token, the key's recipient, and where the registration is kept. */
/** What the system says about this app's notifications. */
enum class PushPermission { NOT_ASKED, ALLOWED, REFUSED }

interface PushPlatform {
    /** The app's ID, as the relay knows it (the bundle ID, or Android's application ID). */
    val app: String

    /** `apns`, `apns-sandbox` or `fcm`; null where this phone can't open sealed notifications. */
    val platform: String?

    /** The system's push token, after asking the person the first time; null when refused or not to be had. */
    suspend fun token(): String?

    /**
     * Whether the system has asked the person yet, and what they said, without asking: [token] asks, so the app calls it
     * only once they're allowed, or once the person has said yes to the app's own question first (sc-11101).
     */
    suspend fun permission(): PushPermission = PushPermission.ALLOWED

    /** Opens the system's settings for this app, where notifications a person refused are turned back on. */
    fun openSettings() {}

    /** 32 random bytes, a new identity's seed. */
    fun newSeed(): ByteArray

    /** The `age1pq1…` recipient of the identity a seed makes. */
    fun recipient(seed: ByteArray): String?

    fun load(fleet: String): PushRegistration?

    /** Keeps one fleet's registration where the code that opens notifications can read it; null removes it. */
    fun save(fleet: String, registration: PushRegistration?)

    /**
     * Tells the app when the system's token changes and when a notification is tapped: the fleet it's from (its name
     * as [load] knows it) and what it opens (`open` from the control plane, as JSON).
     */
    fun listen(tokenChanged: () -> Unit, tapped: (fleet: String, open: String?) -> Unit) {}

    /** Shows how many things wait under Needs you on the app's icon, where the system has a number badge (iOS). */
    fun badge(count: Int) {}

    /**
     * Whether this phone opens badge updates (the relay's silent pushes that set the icon's number while the app isn't
     * open, sc-12464): the control plane sends them only to a phone that says so.
     */
    val badges: Boolean get() = false
}

/** What a tapped notification opens: a session's conversation (by its ID in the fleet), an approval, or a Needs you item. */
data class PushOpen(val session: String? = null, val approval: String? = null, val todo: String? = null) {
    companion object {
        /** `{"node": …, "sessionId": …}`, `{"approval": …}` or `{"todo": …}`; null for anything else. */
        fun read(open: String?): PushOpen? = lenient {
            readJson(open ?: return@lenient null) { json ->
                val o = json.asObject()
                val approval = o.optional("approval") { it.asString() }
                val node = o.optional("node") { it.asString() }
                val id = o.optional("sessionId") { it.asString() }
                val todo = o.optional("todo") { it.asString() }
                when {
                    approval != null -> PushOpen(approval = approval)
                    todo != null -> PushOpen(todo = todo)
                    node != null && id != null -> PushOpen(session = "$id@$node")
                    else -> null
                }
            }
        }
    }
}

/** Requests to a push relay (`crates/fleetlayer-push`). The key, where one is needed, is the transport's. */
object PushRequests {
    fun register(app: String, platform: String, token: String): APIRequest = APIRequest(
        method = "POST",
        path = "v1/devices",
        body = requestBody(jsonObjectOf("app" to app.json, "platform" to platform.json, "token" to token.json)),
    )

    fun update(handle: String, platform: String, token: String): APIRequest = APIRequest(
        method = "PUT",
        path = "v1/devices/$handle",
        body = requestBody(jsonObjectOf("platform" to platform.json, "token" to token.json)),
    )

    fun remove(handle: String): APIRequest = APIRequest(method = "DELETE", path = "v1/devices/$handle")

    /** `PUT /v1/me/push` at the control plane; `badges`, it sends this phone badge updates too. */
    fun give(relay: String, handle: String, recipient: String, badges: Boolean = false): APIRequest = APIRequest(
        method = "PUT",
        path = "v1/me/push",
        body = requestBody(
            jsonObjectOf(
                "relay" to relay.json, "handle" to handle.json, "recipient" to recipient.json,
                "badge" to (if (badges) true.json else null),
            ),
        ),
    )

    val takeBack: APIRequest = APIRequest(method = "DELETE", path = "v1/me/push")
}

/**
 * Makes one fleet's push registration current: registers with the offered relay when there's none (or the control
 * plane stopped offering its relay), tells the relay a new system token, and gives the control plane the registration
 * when it doesn't have it. `relay` makes a client for a relay's address, with the registration's key when there is
 * one. Errors are left to the caller, which tries again later.
 */
suspend fun <T : Transport> refreshPush(
    fleet: String,
    offer: PushOffer,
    platform: PushPlatform,
    plane: Client<T>,
    relay: (address: String, key: String?) -> Client<T>,
) {
    val kind = platform.platform ?: return
    val held = platform.load(fleet)
    if (offer.relays.isEmpty()) {
        if (held != null) forgetPush(fleet, platform, relay)
        return
    }
    val token = platform.token() ?: return
    var registration = held?.takeIf { it.relay in offer.relays }
    if (held != null && registration == null) forgetPush(fleet, platform, relay)
    if (registration != null && (registration.token != token || registration.platform != kind)) {
        registration = try {
            relay(registration.relay, registration.key).raw(PushRequests.update(registration.handle, kind, token))
            registration.copy(token = token, platform = kind)
        } catch (e: APIError) {
            // The relay forgot it (or its key): register afresh.
            if (e == APIError.NotFound || e == APIError.SignedOut) null else throw e
        }?.also { platform.save(fleet, it) }
    }
    if (registration == null) {
        val address = offer.relays.first()
        val seed = platform.newSeed()
        val answer = relay(address, null).get(PushRequests.register(platform.app, kind, token)) { json ->
            val o = json.asObject()
            o.required("handle") { it.asString() } to o.required("key") { it.asString() }
        }
        registration = PushRegistration(address, answer.first, answer.second, token, kind, Base64.Default.encode(seed))
        platform.save(fleet, registration)
    }
    // Given again when this phone has started opening badge updates since (an app upgrade).
    if (registration.given && offer.on && registration.badges == platform.badges) return
    val recipient = platform.recipient(registration.seedBytes) ?: return
    plane.raw(PushRequests.give(registration.relay, registration.handle, recipient, platform.badges))
    platform.save(fleet, registration.copy(given = true, badges = platform.badges))
}

/** Takes a fleet's push registration away: from the relay, then from the phone. Best effort: the relay may be gone. */
suspend fun <T : Transport> forgetPush(fleet: String, platform: PushPlatform, relay: (address: String, key: String?) -> Client<T>) {
    val held = platform.load(fleet) ?: return
    try {
        relay(held.relay, held.key).raw(PushRequests.remove(held.handle))
    } catch (e: CancellationException) {
        throw e
    } catch (_: APIError) {
    }
    platform.save(fleet, null)
}
