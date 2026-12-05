package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.APIError
import ai.fleetlayer.mobile.core.APIRequest
import ai.fleetlayer.mobile.core.Client
import ai.fleetlayer.mobile.core.PlaneRoot
import ai.fleetlayer.mobile.core.PlaneRootAdmin
import ai.fleetlayer.mobile.core.PlaneRootAlg
import ai.fleetlayer.mobile.core.PlaneRootCrypto
import ai.fleetlayer.mobile.core.PlaneRootPin
import ai.fleetlayer.mobile.core.PlaneRootProblem
import ai.fleetlayer.mobile.core.PlaneRootState
import ai.fleetlayer.mobile.core.PlaneRootVersion
import ai.fleetlayer.mobile.core.asArray
import ai.fleetlayer.mobile.core.asObject
import ai.fleetlayer.mobile.core.asString
import ai.fleetlayer.mobile.core.jsonObjectOf
import ai.fleetlayer.mobile.core.lenient
import ai.fleetlayer.mobile.core.readJson
import ai.fleetlayer.mobile.core.requestBody
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.withContext
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonPrimitive

/**
 * What this phone keeps about one plane's root, by the plane's ID: the pin (the root's ID, the latest version seen and
 * its hash), the name of this phone's admin key in its secure hardware, and a version it sent whose answer was lost
 * (its hash, and the key it makes this phone's: adopted once the plane serves that version, removed if it doesn't).
 * Kept in the app's preferences, not a fleet's store: signing out of a fleet doesn't forget what its plane showed.
 */
data class KeptRoot(
    val pin: PlaneRootPin?,
    val keyName: String?,
    val sentHash: String? = null,
    val sentKey: String? = null,
    val sentVersion: Long? = null,
) {
    fun toJson(): JsonElement = jsonObjectOf(
        "pin" to pin?.toJson(),
        "keyName" to keyName?.let { JsonPrimitive(it) },
        "sentHash" to sentHash?.let { JsonPrimitive(it) },
        "sentKey" to sentKey?.let { JsonPrimitive(it) },
        "sentVersion" to sentVersion?.let { JsonPrimitive(it) },
    )

    companion object {
        fun fromJson(json: JsonElement): KeptRoot {
            val o = json.asObject()
            return KeptRoot(
                pin = o["pin"]?.takeIf { it is kotlinx.serialization.json.JsonObject }?.let { PlaneRootPin.fromJson(it) },
                keyName = (o["keyName"] as? JsonPrimitive)?.takeIf { it.isString }?.content,
                sentHash = (o["sentHash"] as? JsonPrimitive)?.takeIf { it.isString }?.content,
                sentKey = (o["sentKey"] as? JsonPrimitive)?.takeIf { it.isString }?.content,
                sentVersion = (o["sentVersion"] as? JsonPrimitive)?.takeIf { !it.isString }?.content?.toLongOrNull(),
            )
        }
    }
}

/** Where a fleet's plane root stands, as this phone checked it. */
sealed class RootStanding {
    /** The plane's ID, from its card: the person compares it with the one their plane's page shows. */
    abstract val plane: String

    /** No root yet: one is made here with the operator's setup code. */
    data class None(override val plane: String) : RootStanding()

    /**
     * A root that checks out from version 1 and is the one this phone pinned. `admin`: this phone holds a key the root
     * lists. `keyGone`: the root lists this phone's key, and the key isn't in this phone's secure hardware any more (a
     * phone restored from a backup): it can't sign for the root.
     */
    data class Made(override val plane: String, val state: PlaneRootState, val admin: Boolean, val keyGone: Boolean = false) : RootStanding()
}

/**
 * A recovery kit to show once: the code and the page to print or save. The app never keeps the recovery key. With
 * `uncertain`, the plane didn't say it took the version (its answer was lost, or it refused, which a plane can do and
 * still keep it), so the kit works if it was taken; `why` is the plane's refusal, when it gave one.
 */
class RecoveryKit(val code: String, val text: String, val uncertain: Boolean, val why: String? = null)

/**
 * A fleet's plane root (sc-9574, docs/plane-root.md), as the command line's `fleetlayer plane root` handles it: checks
 * the served chain from version 1 and against this phone's pin, makes version 1 with this phone's secure-hardware key
 * as the only admin, and recovers with the kit, which makes this phone the only admin and gives a new kit.
 */
class PlaneRoots(
    private val client: Client<*>,
    /** The fleet's address, written in the kit. */
    private val address: String,
    private val crypto: PlaneRootCrypto,
    private val hardware: ApproverHardware,
    private val preferences: Preferences,
    /** Seconds since 1970. */
    private val now: () -> Long,
    /** Today's date as the kit shows it (`2026-12-05`). */
    private val today: () -> String,
) {
    /**
     * The plane's ID from its card (the same one this fleet's address showed before), its root's chain checked from
     * version 1 and against the pin; the pin moves on, and a version sent whose answer wasn't certain is settled.
     */
    suspend fun standing(): RootStanding {
        val plane = planeId()
        val kept = kept(plane)
        val versions = chain() ?: run {
            if (kept?.pin != null) {
                throw PlaneRootProblem(
                    "This plane no longer serves its root, and this phone has seen root ${kept.pin.root}: don't make " +
                        "another. Check with your plane's other admins.",
                )
            }
            // A version 1 sent and not served (yet): its key stays until another root or another try replaces it.
            return RootStanding.None(plane)
        }
        val state = PlaneRoot.replay(versions, kept?.pin?.root, now(), crypto)
        if (state.plane != plane) throw PlaneRootProblem("This address serves plane $plane, and its root names plane ${state.plane}.")
        PlaneRoot.checkPin(kept?.pin, versions, state)
        // A version sent without a certain answer: taken once the plane serves it, given up only once another version
        // holds its number (never because it isn't served yet: a plane can hold one back and publish it later).
        var name = kept?.keyName
        var pending = kept?.takeIf { it.sentHash != null && it.sentVersion != null }
        pending?.let { p ->
            val there = versions.getOrNull((p.sentVersion!! - 1).toInt()) ?: return@let
            if (PlaneRoot.hash(there.draft.bytes) == p.sentHash) {
                if (name != p.sentKey) name?.let(hardware::delete)
                name = p.sentKey
            } else {
                p.sentKey?.takeIf { it != name }?.let(hardware::delete)
            }
            pending = null
        }
        // Whether this phone is an admin comes from the key the hardware holds, never from what was kept.
        val held = name?.let(hardware::find)?.takeIf { it.inHardware && it.presenceEveryUse }
        val device = held?.let { PlaneRoot.kid(it.publicKey) }
        val admin = device != null && state.admins.any { it.kid == device }
        val keyGone = !admin && kept?.pin?.device?.let { d -> state.admins.any { it.kid == d } } == true
        // A key the root no longer lists (another device recovered the plane) goes.
        if (held != null && !admin) hardware.delete(held.name)
        keep(
            plane,
            KeptRoot(
                PlaneRootPin.of(state, if (admin) device else kept?.pin?.device.takeIf { keyGone }),
                name.takeIf { admin },
                sentHash = pending?.sentHash, sentKey = pending?.sentKey, sentVersion = pending?.sentVersion,
            ),
        )
        return RootStanding.Made(plane, state, admin, keyGone)
    }

    /** Why this phone can't hold an admin key (no secure hardware, no face or fingerprint set up); null when it can. */
    fun unavailable(): String? = hardware.unavailable()

    /**
     * Makes the plane's root: this phone's new admin key in its secure hardware, signed with the person's face or
     * fingerprint, a new recovery key, version 1 sent with the setup code. `plane` is the ID the person checked.
     */
    suspend fun make(plane: String, setupCode: String): RecoveryKit {
        val code = setupCode.trim()
        if (!code.startsWith("frs_")) throw PlaneRootProblem("A setup code starts with frs_.")
        val now = now()
        val standing = standing()
        if (standing.plane != plane) throw PlaneRootProblem("This address is now plane ${standing.plane}, not $plane: nothing was made.")
        if (standing is RootStanding.Made) throw PlaneRootProblem("Plane $plane has a root already (${standing.state.root}).")
        val name = keyName(plane, 1)
        val held = newKey(name)
        val seed = crypto.random32()
        val draft = PlaneRoot.first(plane, PlaneRootAdmin.of(PlaneRootAlg.ES256, held.publicKey), crypto.ed25519Public(seed), now)
        val v = draft.signed(signature(held, draft.bytes, "Make your plane's root"))
        val state = PlaneRoot.check(null, v, now, crypto)
        val kit = { why: String?, uncertain: Boolean ->
            RecoveryKit(PlaneRoot.recoveryCode(seed), PlaneRoot.kitText(plane, state.root, address, seed, today()), uncertain, why)
        }
        val pending = KeptRoot(null, null, sentHash = state.hash, sentKey = name, sentVersion = 1)
        return when (val sent = send(plane, pending, v, code)) {
            Sent.Taken -> {
                keep(plane, KeptRoot(PlaneRootPin.of(state, PlaneRoot.kid(held.publicKey)), name))
                kit(null, false)
            }
            is Sent.Uncertain -> kit(sent.why, true)
        }
    }

    /**
     * Recovers the plane with its kit's code: this phone becomes the only admin, with a new key, and a new kit replaces
     * the one used, which stops working.
     */
    suspend fun recover(recoveryCode: String): RecoveryKit {
        val standing = standing() as? RootStanding.Made ?: throw PlaneRootProblem("This plane has no root to recover.")
        val state = standing.state
        val seed = PlaneRoot.parseRecoveryCode(recoveryCode)
        val public = crypto.ed25519Public(seed)
        if (PlaneRoot.recoveryHash(public) != state.recovery) {
            throw PlaneRootProblem("That recovery code isn't this plane's current one: it may have been used already.")
        }
        val plane = standing.plane
        val before = kept(plane)
        val name = keyName(plane, state.version + 1)
        val held = newKey(name)
        val nextSeed = crypto.random32()
        val at = maxOf(now(), state.at)
        val draft = PlaneRoot.nextByRecovery(state, public, listOf(PlaneRootAdmin.of(PlaneRootAlg.ES256, held.publicKey)), crypto.ed25519Public(nextSeed), at)
        val v = draft.signed(crypto.ed25519Sign(seed, draft.bytes))
        val next = PlaneRoot.check(state, v, at, crypto)
        val kit = { why: String?, uncertain: Boolean ->
            RecoveryKit(PlaneRoot.recoveryCode(nextSeed), PlaneRoot.kitText(plane, next.root, address, nextSeed, today()), uncertain, why)
        }
        // The old key and pin stay until the plane is seen to serve the recovery.
        val pending = KeptRoot(before?.pin, before?.keyName, sentHash = next.hash, sentKey = name, sentVersion = next.version)
        return when (val sent = send(plane, pending, v, null)) {
            Sent.Taken -> {
                before?.keyName?.takeIf { it != name }?.let { hardware.delete(it) }
                keep(plane, KeptRoot(PlaneRootPin.of(next, PlaneRoot.kid(held.publicKey)), name))
                kit(null, false)
            }
            is Sent.Uncertain -> kit(sent.why, true)
        }
    }

    private sealed class Sent {
        data object Taken : Sent()

        /** No answer that it was taken: lost, or refused with `why` (a plane can refuse and still keep it). */
        data class Uncertain(val why: String?) : Sent()
    }

    /**
     * Sends one signed version. `pending` is written down before it leaves the phone, and the send isn't cancelled
     * with the screen: once signed bytes have gone, the outcome is settled by what the plane serves ([standing]),
     * never by its answer alone, and the new key is never removed on a refusal.
     */
    private suspend fun send(plane: String, pending: KeptRoot, v: PlaneRootVersion, setupCode: String?): Sent =
        withContext(NonCancellable) {
            keep(plane, pending)
            val headers = setupCode?.let { mapOf("Authorization" to "Bearer $it") } ?: emptyMap()
            try {
                client.raw(APIRequest(method = "POST", path = "v1/plane/root", body = requestBody(v.toJson()), headers = headers))
                Sent.Taken
            } catch (e: APIError) {
                Sent.Uncertain(
                    when (e) {
                        is APIError.Refused -> e.reason
                        is APIError.Conflict -> e.reason
                        APIError.Unreachable -> null
                        else -> e.message
                    },
                )
            } catch (e: Exception) {
                Sent.Uncertain(null)
            }
        }

    private suspend fun planeId(): String {
        val body = try {
            client.raw(APIRequest(path = ".well-known/fleetlayer-plane"))
        } catch (_: APIError.NotFound) {
            throw PlaneRootProblem("This fleet's plane has no identity yet: its operator sets that up first.")
        }
        val id = lenient { readJson(body.decodeToString()) { PlaneRoot.planeIdFromCard(it) } }
            ?: throw PlaneRootProblem("This plane's card couldn't be read.")
        // The plane this fleet's address showed first: a card with another ID is another plane put in its place, and
        // its root would be checked against no pin at all.
        val seen = preferences.string(fleetKey)
        if (seen != null && seen != id) {
            throw PlaneRootProblem(
                "This fleet's address now shows plane $id, and this phone has seen plane $seen there: the control plane " +
                    "may have been taken over. Don't act on it; check with your plane's other admins.",
            )
        }
        if (seen == null) preferences.set(fleetKey, id)
        return id
    }

    private val fleetKey get() = "planeRoot.fleet.$address"

    /** The served versions; null before a root is made. */
    private suspend fun chain(): List<PlaneRootVersion>? {
        val body = try {
            client.raw(APIRequest(path = ".well-known/fleetlayer-plane-root"))
        } catch (_: APIError.NotFound) {
            return null
        }
        return try {
            readJson(body.decodeToString()) { json ->
                json.asObject()["versions"]?.asArray()?.map { PlaneRootVersion.fromJson(it) } ?: throw PlaneRootProblem("no versions")
            }
        } catch (e: PlaneRootProblem) {
            throw e
        } catch (e: Exception) {
            throw PlaneRootProblem("This plane's root couldn't be read: ${e.message}")
        }
    }

    /** A new admin key, in secure hardware and needing the person's face or fingerprint for every signature. */
    private suspend fun newKey(name: String): HeldKey {
        hardware.unavailable()?.let { throw PlaneRootProblem(it) }
        hardware.delete(name)
        try {
            hardware.make(name, presence = true)
        } catch (e: HardwareProblem) {
            throw PlaneRootProblem(e.why)
        }
        val held = hardware.find(name)
        if (held == null || !held.inHardware || !held.presenceEveryUse) {
            hardware.delete(name)
            throw PlaneRootProblem("This phone couldn't make a key in its secure hardware that asks for your face or fingerprint.")
        }
        return held
    }

    private suspend fun signature(held: HeldKey, bytes: ByteArray, prompt: String): ByteArray =
        when (val signed = hardware.sign(held, bytes, prompt)) {
            is HardwareSigned.Signature -> signed.bytes
            HardwareSigned.Cancelled -> {
                hardware.delete(held.name)
                throw PlaneRootProblem("Cancelled: nothing was made.")
            }
            HardwareSigned.Gone -> {
                hardware.delete(held.name)
                throw PlaneRootProblem("The key can't sign any more: your face or fingerprints changed.")
            }
            is HardwareSigned.Failed -> {
                hardware.delete(held.name)
                throw PlaneRootProblem(signed.why)
            }
        }

    private fun kept(plane: String): KeptRoot? =
        preferences.string(prefKey(plane))?.let { text -> lenient { readJson(text) { KeptRoot.fromJson(it) } } }

    private fun keep(plane: String, kept: KeptRoot) = preferences.set(prefKey(plane), kept.toJson().toString())

    companion object {
        private fun prefKey(plane: String) = "planeRoot.$plane"

        /** This phone's admin key for a plane, made for `version` (each recovery makes a new one). */
        fun keyName(plane: String, version: Long) = "ai.fleetlayer.planeadmin.$plane.v$version"
    }
}
