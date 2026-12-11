package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.APIError
import ai.fleetlayer.mobile.core.APIRequest
import ai.fleetlayer.mobile.core.Client
import ai.fleetlayer.mobile.core.DeviceChain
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
import ai.fleetlayer.mobile.core.sha256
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

/**
 * Where a fleet's plane root stands, as this phone checked it. `plane`: the plane's ID, from its card, which the person
 * compares with the one their plane's page shows.
 */
sealed class RootStanding {
    /**
     * A plane waiting for its owner (a hosted cell): no keys and no card yet. Set up here with its setup code
     * ([PlaneRoots.setUp]), around a recovery key that comes from the kit this phone makes for the root.
     */
    data object Waiting : RootStanding()

    /** No root yet: one is made here with the operator's setup code. */
    data class None(val plane: String) : RootStanding()

    /**
     * A root that checks out from version 1 and is the one this phone pinned. `admin`: this phone holds a key the root
     * lists. `keyGone`: the root lists this phone's key, and the key isn't in this phone's secure hardware any more (a
     * phone restored from a backup): it can't sign for the root.
     */
    data class Made(val plane: String, val state: PlaneRootState, val admin: Boolean, val keyGone: Boolean = false) : RootStanding()
}

/** A plane's root as its address serves it, checked from version 1 and not pinned yet ([PlaneRoots.served]). */
class ServedRoot internal constructor(val plane: String, val state: PlaneRootState, internal val states: List<PlaneRootState>)

/** Where a phone joining a chain gets the plane's root, unconfirmed, and pins it once the join proves it ([PlaneRoots]). */
interface JoinRoots {
    suspend fun served(): ServedRoot

    fun pinJoined(served: ServedRoot)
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
    /**
     * Where a plane set up here keeps its kit's seed until its root is made: on this phone only (the Keychain, a file
     * the Android Keystore seals), never in the share sheet's group. The plane's recovery key comes from it, so an app
     * closed between the two steps can finish with the same key: another key would be refused for good.
     */
    private val secrets: TokenStore = MemoryTokens(),
) : JoinRoots {
    /**
     * The plane's ID from its card (the same one this fleet's address showed before), its root's chain checked from
     * version 1 and against the pin; the pin moves on, and a version sent whose answer wasn't certain is settled.
     */
    suspend fun standing(): RootStanding = card()?.let { c -> standingOf(c).also { remember(c) } } ?: RootStanding.Waiting

    private suspend fun standingOf(card: PlaneRoot.Card): RootStanding {
        val plane = card.id
        // A plane this phone set up from its kit (the kept seed's key is the one the card was made around) must stay a
        // kit card on every read, before anything is pinned or the seed, the only evidence of that setup, goes.
        if (keptSeedMatches(card)) requireKitCard(card)
        val kept = kept(plane)
        val (versions, proof) = chain() ?: run {
            if (kept?.pin != null) {
                throw PlaneRootProblem(
                    "Your control plane no longer serves your fleet's keys, and this phone has seen fleet key ${kept.pin.root}: " +
                        "don't make another. Check with your fleet's other admin devices.",
                )
            }
            // A version 1 sent and not served (yet): its key stays until another root or another try replaces it.
            return RootStanding.None(plane)
        }
        val state = PlaneRoot.replay(versions, kept?.pin?.root, now(), crypto)
        if (state.plane != plane) throw PlaneRootProblem("This address serves control plane $plane, and your fleet's keys name control plane ${state.plane}.")
        PlaneRoot.checkPin(kept?.pin, versions, state)
        // A plane its owner's app set up counts only with the kit proof that its root is the owner's (sc-10930).
        PlaneRoot.checkKitServed(card, versions, proof, crypto)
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
        // The root is there: a kit's seed kept from setting the plane up has been shown in its kit, and goes.
        secrets.set(null, seedName)
        return RootStanding.Made(plane, state, admin, keyGone)
    }

    /**
     * The plane and root this fleet's address serves, checked from version 1 and against any pin this phone already has
     * for it, and kept nowhere (sc-10755): a phone joining its person's chain holds them unconfirmed until the join
     * proves them, then [pinJoined] pins them. Nothing they list is trusted before that.
     */
    override suspend fun served(): ServedRoot {
        // Not remembered as this address's plane: only a join that proves the root pins it ([pinJoined]).
        val card = card() ?: throw PlaneRootProblem("This fleet has no owner yet: its owner sets it up first.")
        val kept = kept(card.id)
        val (versions, proof) = chain() ?: throw PlaneRootProblem("This fleet has no recovery kit yet: its owner makes one first.")
        val states = DeviceChain.rootStates(versions, kept?.pin?.root, now(), crypto)
        val state = states.last()
        if (state.plane != card.id) throw PlaneRootProblem("This address serves control plane ${card.id}, and your fleet's keys name control plane ${state.plane}.")
        PlaneRoot.checkPin(kept?.pin, versions, state)
        // A plane its owner's app set up counts only with the kit proof that its root is the owner's (sc-10930).
        PlaneRoot.checkKitServed(card, versions, proof, crypto)
        return ServedRoot(card.id, state, states)
    }

    /**
     * Pins a root a join proved: the device already on the person's chain named it in the link it signed, and the
     * chain read back checks out against it. A pin this phone had stays (the root was checked against it).
     */
    override fun pinJoined(served: ServedRoot) {
        val seen = preferences.string(fleetKey)
        if (seen != null && seen != served.plane) throw PlaneRootProblem("This fleet's address showed plane $seen before, not ${served.plane}.")
        preferences.set(fleetKey, served.plane)
        if (kept(served.plane)?.pin == null) keep(served.plane, KeptRoot(PlaneRootPin.of(served.state, null), null))
    }

    /** The browsers paired with the plane, which this phone pairs and unpairs as one of the root's admins. */
    fun browsers(): BrowserPairing = BrowserPairing(client, this, crypto, now)

    /** Vouching for the control plane's key log key with this phone's admin key, and where that stands (sc-12411). */
    fun keyLog(): KeyLogBinding = KeyLogBinding(client, this, crypto, now)

    /** Why this phone can't hold an admin key (no secure hardware, no face or fingerprint set up); null when it can. */
    fun unavailable(): String? = hardware.unavailable()

    /**
     * Signs a statement for the root with this phone's admin key (a browser to pair, to list or to unpair): `statement`
     * makes the bytes from the root as it checks out now and the key's kid. Unlike making a key, a cancelled or failed
     * signature never removes the key: it's the plane's admin key.
     */
    internal suspend fun signAsAdmin(prompt: String, statement: (PlaneRootState, String) -> ByteArray): AdminSigned {
        val made = standing() as? RootStanding.Made ?: throw PlaneRootProblem("Your fleet has no recovery kit yet.")
        if (!made.admin) {
            throw PlaneRootProblem(
                if (made.keyGone) "This phone's admin key isn't on it any more: recover with your recovery kit." else "This phone isn't one of your fleet's admin devices.",
            )
        }
        val held = kept(made.plane)?.keyName?.let(hardware::find)?.takeIf { it.inHardware && it.presenceEveryUse }
            ?: throw PlaneRootProblem("This phone isn't one of your fleet's admin devices.")
        val kid = PlaneRoot.kid(held.publicKey)
        val bytes = statement(made.state, kid)
        val signature = when (val signed = hardware.sign(held, bytes, prompt)) {
            is HardwareSigned.Signature -> signed.bytes
            HardwareSigned.Cancelled -> throw PlaneRootProblem("Cancelled: nothing was signed.")
            HardwareSigned.Gone -> throw PlaneRootProblem("This phone's admin key can't sign any more: your face or fingerprints changed. Recover with your recovery kit.")
            is HardwareSigned.Failed -> throw PlaneRootProblem(signed.why)
        }
        return AdminSigned(made.state, kid, signature)
    }

    /** A statement signed by this phone's admin key: the root it was made for, the key's kid and the signature. */
    internal class AdminSigned(val state: PlaneRootState, val kid: String, val signature: ByteArray)

    /**
     * Sets up a plane that waits for its owner (a hosted cell, docs/plane-identity.md): a new kit seed, kept on this
     * phone until the root is made, and the plane's recovery key derived from it ([PlaneRoot.signerRecoverySeed]),
     * whose public half goes with the setup code. The plane's signer makes its keys around it and never holds the
     * private half. Asking again (an answer lost, the app closed) sends the same key and gets the same plane. Then
     * [make] makes the root with the same code and seed.
     */
    suspend fun setUp(setupCode: String): RootStanding {
        val code = setupCode.trim()
        if (!code.startsWith("frs_")) throw PlaneRootProblem("A setup code starts with frs_.")
        // The root that follows needs this phone's secure hardware: never set a plane up that it can't finish.
        hardware.unavailable()?.let { throw PlaneRootProblem(it) }
        val seed = keptSeed() ?: crypto.random32().also { secrets.set(PlaneRoot.base64url(it), seedName) }
        val public = crypto.ed25519Public(PlaneRoot.signerRecoverySeed(seed))
        val plane = withContext(NonCancellable) { init(code, public) }
        val card = card()
            ?: throw PlaneRootProblem("The control plane says it's set up as $plane, and doesn't show its card yet: try again in a moment.")
        if (card.id != plane) throw PlaneRootProblem("The control plane said it's $plane, and its card says ${card.id}: don't use it.")
        if (!card.recoveryHash.contentEquals(sha256(public))) {
            throw PlaneRootProblem("Control plane $plane wasn't set up with this phone's recovery key: someone else set it up first. Don't use it.")
        }
        requireKitCard(card)
        remember(card)
        return standingOf(card)
    }

    /** `POST v1/plane/init`: the plane's ID, or why not. */
    private suspend fun init(code: String, recoveryPublic: ByteArray): String {
        val body = jsonObjectOf("setup_code" to JsonPrimitive(code), "recovery_public" to JsonPrimitive(PlaneRoot.base64url(recoveryPublic)))
        val answer = try {
            client.transport.send(APIRequest(method = "POST", path = "v1/plane/init", body = requestBody(body)))
        } catch (e: kotlin.coroutines.cancellation.CancellationException) {
            throw e
        } catch (_: Exception) {
            throw PlaneRootProblem("Couldn't reach the control plane. Asking again is safe.")
        }
        val text = answer.body.decodeToString()
        val reason = lenient { readJson(text) { it.asObject()["error"]?.asString() } }
        return when (answer.status) {
            in 200 until 300 -> lenient { readJson(text) { it.asObject()["plane_id"]?.asString() } }?.takeIf { PlaneRoot.isPlaneId(it) }
                ?: throw PlaneRootProblem("The control plane's answer couldn't be read. Asking again is safe.")
            401 -> throw PlaneRootProblem("That setup code is wrong, used or expired.")
            409 -> throw PlaneRootProblem(
                "The control plane refused this phone's recovery key: someone else may have set it up first. Don't use it." +
                    (reason?.let { " ($it)" } ?: ""),
            )
            in 500 until 600 -> throw PlaneRootProblem("The control plane isn't ready: try again in a minute." + (reason?.let { " ($it)" } ?: ""))
            else -> throw PlaneRootProblem(reason ?: "The control plane refused (${answer.status}).")
        }
    }

    /**
     * Makes the plane's root: this phone's new admin key in its secure hardware, signed with the person's face or
     * fingerprint, a new recovery key (or the one a plane set up here was made around), version 1 sent with the setup
     * code. `plane` is the ID the person checked.
     */
    suspend fun make(plane: String, setupCode: String): RecoveryKit {
        val code = setupCode.trim()
        if (!code.startsWith("frs_")) throw PlaneRootProblem("A setup code starts with frs_.")
        val now = now()
        val card = card() ?: throw PlaneRootProblem("This control plane isn't set up yet.")
        if (card.id != plane) throw PlaneRootProblem("This address is now control plane ${card.id}, not $plane: nothing was made.")
        val standing = standingOf(card)
        if (standing is RootStanding.Made) throw PlaneRootProblem("Your fleet has a recovery kit already (fleet key ${standing.state.root}).")
        // A plane set up here: the kit's seed is the one its recovery key came from, so the one kit recovers both, and
        // version 1 carries the kit's proof (the plane refuses it without). A kept seed that doesn't match is another
        // setup's: a fresh kit would be refused, so nothing is made.
        val kept = keptSeed()
        if (kept != null && !keptSeedMatches(card)) {
            throw PlaneRootProblem("This phone doesn't hold the kit control plane $plane was set up with: nothing was made.")
        }
        if (kept != null) requireKitCard(card)
        remember(card)
        val seed = kept ?: crypto.random32()
        val name = keyName(plane, 1)
        val held = newKey(name)
        val draft = PlaneRoot.first(plane, PlaneRootAdmin.of(PlaneRootAlg.ES256, held.publicKey), crypto.ed25519Public(seed), now)
        val v = draft.signed(signature(held, draft.bytes, "Make your fleet's recovery kit"))
        val state = PlaneRoot.check(null, v, now, crypto)
        val kit = { why: String?, uncertain: Boolean ->
            RecoveryKit(PlaneRoot.recoveryCode(seed), PlaneRoot.kitText(plane, state.root, address, seed, today()), uncertain, why)
        }
        val pending = KeptRoot(null, null, sentHash = state.hash, sentKey = name, sentVersion = 1)
        val proof = kept?.let { PlaneRoot.kitProof(plane, draft, it, crypto) }
        return when (val sent = send(plane, pending, v, code, proof)) {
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
        val standing = standing() as? RootStanding.Made ?: throw PlaneRootProblem("Your fleet has no recovery kit to recover with.")
        val state = standing.state
        val seed = PlaneRoot.parseRecoveryCode(recoveryCode)
        val public = crypto.ed25519Public(seed)
        if (PlaneRoot.recoveryHash(public) != state.recovery) {
            throw PlaneRootProblem("That recovery code isn't your fleet's current one: it may have been used already.")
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
    private suspend fun send(plane: String, pending: KeptRoot, v: PlaneRootVersion, setupCode: String?, kitProof: String? = null): Sent =
        withContext(NonCancellable) {
            keep(plane, pending)
            val headers = buildMap {
                setupCode?.let { put("Authorization", "Bearer $it") }
                kitProof?.let { put(PlaneRoot.KIT_PROOF_HEADER, it) }
            }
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

    /** Whether the kit seed kept from setting a plane up here is the one this card's recovery key came from. */
    private fun keptSeedMatches(card: PlaneRoot.Card): Boolean =
        keptSeed()?.let { card.recoveryHash.contentEquals(sha256(crypto.ed25519Public(PlaneRoot.signerRecoverySeed(it)))) } == true

    /**
     * The plane's card; null while it waits for its owner to set it up (503 `{"state": "waiting"}`). Refused when the
     * address shows another plane than the one it showed first; each caller [remember]s a new one only once the card
     * has passed its own checks, so a card refused (a host's `fp_` card after a kit setup) is never taken as the
     * address's plane.
     */
    private suspend fun card(): PlaneRoot.Card? {
        val answer = try {
            client.transport.send(APIRequest(path = ".well-known/fleetlayer-plane"))
        } catch (e: kotlin.coroutines.cancellation.CancellationException) {
            throw e
        } catch (_: Exception) {
            throw APIError.Unreachable
        }
        val text = answer.body.decodeToString()
        if (answer.status == 503 && lenient { readJson(text) { it.asObject()["state"]?.asString() } } == "waiting") return null
        APIError.from(answer.status, answer.body)?.let { e ->
            if (e is APIError.NotFound) throw PlaneRootProblem("This fleet's control plane has no identity yet: whoever runs it sets that up first.")
            throw e
        }
        val card = lenient { readJson(text) { PlaneRoot.cardOf(it) } }
            ?: throw PlaneRootProblem("The control plane's card couldn't be read.")
        val id = card.id
        // The plane this fleet's address showed first: a card with another ID is another plane put in its place, and
        // its root would be checked against no pin at all.
        val seen = preferences.string(fleetKey)
        if (seen != null && seen != id) {
            throw PlaneRootProblem(
                "This fleet's address now shows control plane $id, and this phone has seen control plane $seen there: it " +
                    "may have been taken over. Don't act on it; check with your fleet's other admin devices.",
            )
        }
        return card
    }

    /** Remembers the plane this fleet's address shows, the first time ([card] refuses another one after that). */
    private fun remember(card: PlaneRoot.Card) {
        if (preferences.string(fleetKey) == null) preferences.set(fleetKey, card.id)
    }

    private val fleetKey get() = "planeRoot.fleet.$address"

    /** The kit's seed of a plane set up here whose root isn't made yet, by the fleet's address. */
    private val seedName get() = "planeSetup.$address"

    private fun keptSeed(): ByteArray? = secrets.token(seedName)?.let(PlaneRoot::unbase64url)?.takeIf { it.size == 32 }

    /**
     * A plane this phone set up from its kit must show a kit card (an `fk_` ID, `"recovery": "kit"`), or every other
     * device would skip the kit proof: a host could answer with an `fp_` card around the owner's own recovery hash
     * (sc-10930, as the command line's `plane_init::require_kit`).
     */
    private fun requireKitCard(card: PlaneRoot.Card) {
        if (!card.kit || !card.id.startsWith("fk_")) throw PlaneRootProblem("The control plane didn't set itself up from your recovery kit: don't use it.")
    }

    /** The served versions and the kit proof served beside them; null before a root is made. */
    private suspend fun chain(): Pair<List<PlaneRootVersion>, JsonElement?>? {
        val body = try {
            client.raw(APIRequest(path = ".well-known/fleetlayer-plane-root"))
        } catch (_: APIError.NotFound) {
            return null
        }
        return try {
            readJson(body.decodeToString()) { json ->
                val o = json.asObject()
                val versions = o["versions"]?.asArray()?.map { PlaneRootVersion.fromJson(it) } ?: throw PlaneRootProblem("no versions")
                versions to o["kit_proof"]
            }
        } catch (e: PlaneRootProblem) {
            throw e
        } catch (e: Exception) {
            throw PlaneRootProblem("Your fleet's keys couldn't be read: ${e.message}")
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

    /**
     * The key log keys this phone vouched for, or saw one of the fleet key `root`'s admins vouch for, oldest first
     * (sc-12423). Kept in the app's preferences, as [KeptRoot] is, so a control plane that stops serving its old bindings
     * can't make a changed key look like the first one.
     */
    internal fun keptLogKeys(root: String): List<String> =
        preferences.string(logKeysPref(root))?.let { text -> lenient { readJson(text) { j -> j.asArray().map { it.asString() } } } }.orEmpty()

    /** Remembers `key` as the newest key log key vouched for under `root`: the last [MAX_LOG_KEYS] are kept. */
    internal fun keepLogKey(root: String, key: String) {
        val keys = keptLogKeys(root)
        if (keys.lastOrNull() == key) return
        val kept = (keys.filter { it != key } + key).takeLast(MAX_LOG_KEYS)
        preferences.set(logKeysPref(root), kotlinx.serialization.json.JsonArray(kept.map { JsonPrimitive(it) }).toString())
    }

    private fun kept(plane: String): KeptRoot? =
        preferences.string(prefKey(plane))?.let { text -> lenient { readJson(text) { KeptRoot.fromJson(it) } } }

    private fun keep(plane: String, kept: KeptRoot) = preferences.set(prefKey(plane), kept.toJson().toString())

    companion object {
        internal fun prefKey(plane: String) = "planeRoot.$plane"

        /** Where the key log keys vouched for under a fleet key are kept ([keptLogKeys]). */
        internal fun logKeysPref(root: String) = "planeRoot.keyLog.$root"

        /** How many key log keys are kept per fleet key: a key changes only when its operator replaces it. */
        internal const val MAX_LOG_KEYS = 16

        /** This phone's admin key for a plane, made for `version` (each recovery makes a new one). */
        fun keyName(plane: String, version: Long) = "ai.fleetlayer.planeadmin.$plane.v$version"
    }
}
