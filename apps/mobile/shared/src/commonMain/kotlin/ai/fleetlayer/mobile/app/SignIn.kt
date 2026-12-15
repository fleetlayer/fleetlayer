package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.demo.DemoOptions
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlin.coroutines.cancellation.CancellationException

/** Why signing in stopped, in words for the screen. */
class SignInProblem(val text: String) : Exception(text)

/** Why pairing with a code stopped, in words for the screen; `final` when the code is spent and asking again won't help. */
class PairProblem(val text: String, val final: Boolean) : Exception(text)

/** `text` without any surrogate that isn't half of a pair. */
private fun loneSurrogatesOut(text: String): String = buildString {
    var i = 0
    while (i < text.length) {
        val c = text[i]
        when {
            c.isHighSurrogate() && i + 1 < text.length && text[i + 1].isLowSurrogate() -> { append(c); append(text[i + 1]); i += 2 }
            c.isSurrogate() -> i++
            else -> { append(c); i++ }
        }
    }
}

/**
 * The phone's name as a device label the control plane takes: one line, no control characters, at most 60 characters,
 * no spaces at either end; `Phone` when nothing's left.
 */
fun deviceLabel(name: String): String {
    val line = loneSurrogatesOut(name.lineSequence().firstOrNull().orEmpty()).filter { !it.isISOControl() && it.category != CharCategory.FORMAT }.trim()
    // 60 characters as the control plane counts them (code points), never splitting a surrogate pair.
    var units = 0
    var points = 0
    while (units < line.length && points < 60) {
        units += if (line[units].isHighSurrogate() && units + 1 < line.length && line[units + 1].isLowSurrogate()) 2 else 1
        points++
    }
    val cut = line.substring(0, units).trimEnd()
    return cut.ifEmpty { "Phone" }
}

/**
 * Signing this phone in at a fleet's sign-in service, and the pages that service shows. [NetworkSignIn] is the real
 * one: OpenID Connect's authorization code flow with PKCE as the device client [CLIENT], in the system's own sign-in
 * sheet ([SignInSheet]: `ASWebAuthenticationSession` on iOS, a Custom Tab on Android), as the
 * Swift app's `SignIn` does: the person uses their passkey there and says yes to adding the device, and the token
 * response carries a device token for the control plane. The made-up fleet's launch has [DemoSignIn], with no network.
 */
interface SignIn {
    /** Where the fleet's sign-in service is, as its control plane says (`/.well-known/fleetlayer`); null when it doesn't. */
    suspend fun service(fleet: String): String?

    /**
     * Signs in at the service at `service` in the system's sign-in sheet: the device token, or null when the person
     * closed the sheet. Throws [SignInProblem] with what to show otherwise. Both of the service's endpoints must be on
     * its own host: the code and its verifier go nowhere else.
     */
    suspend fun run(service: String): String?

    /** Shows a page of the sign-in service in the system's sheet (the passkey step for an approver key) until it's closed. */
    suspend fun open(page: String, callbackScheme: String)

    /**
     * Shows a page of the sign-in service in the system's sheet until it sends the person back to `callbackScheme`:
     * the address it sent them back to, or null when the sheet was closed or can't be shown.
     */
    suspend fun visit(page: String, callbackScheme: String): String? = null

    /**
     * Has the person use their passkey again at the sign-in service of the fleet at `fleet`, which tells the control
     * plane, before something that needs a recent one (a chat share: the control plane refuses it without one). Only
     * a [PasskeyAgain.Done] lets the app go on; the control plane still checks for itself.
     */
    suspend fun passkeyAgain(fleet: String): PasskeyAgain

    /**
     * Trades a one-time pairing code from `fleetlayer up` (sc-11018) at the fleet at `fleet` for a device token, with
     * no sign-in service: `POST /v1/devices/pair`. Throws [PairProblem] with what to show; [PairProblem.final] when the
     * code can't be used again. With `pins` (the link's, sc-11359), the code goes only to a server presenting one of
     * those keys ([Network.pinned]).
     */
    suspend fun pair(fleet: String, code: String, pins: List<String> = emptyList()): String = throw PairProblem("This app can't pair with a code.", final = true)

    companion object {
        const val CLIENT = "mobile"
        const val SCHEME = "ai.fleetlayer.mobile"
        const val REDIRECT = "ai.fleetlayer.mobile:/signin"

        /**
         * An address as typed, made a URL: `https://` when it has no scheme, and only `https` (or `localhost`, for a
         * fleet on the same machine); null when it isn't an address.
         */
        fun url(address: String): String? {
            var text = address.trim()
            if ("://" !in text) text = "https://$text"
            val scheme = text.substringBefore("://").lowercase()
            val rest = text.substringAfter("://")
            val authority = rest.takeWhile { it != '/' && it != '?' && it != '#' }
            val host = authority.substringAfterLast('@').let { if (it.startsWith("[")) it.substringBefore(']') + "]" else it.substringBefore(':') }
            if (host.isEmpty() || host.any { it.isWhitespace() }) return null
            if (scheme != "https" && host != "localhost") return null
            return text
        }
    }
}

/** How asking for the person's passkey again went. */
sealed class PasskeyAgain {
    data object Done : PasskeyAgain()

    /** They closed the sheet: nothing to say. */
    data object Cancelled : PasskeyAgain()

    /** It couldn't be asked for, in words for the screen. */
    data class Unavailable(val text: String) : PasskeyAgain()
}

/**
 * The sign-in of the made-up fleet's launch, with no network: no control plane says where its sign-in service is, so
 * the screen asks for it, and no sign-in service answers.
 */
class DemoSignIn : SignIn {
    override suspend fun service(fleet: String): String? = null

    override suspend fun run(service: String): String? {
        if (SignIn.url(service) == null) throw SignInProblem("That isn't an address.")
        throw SignInProblem("No sign-in service answered at that address.")
    }

    override suspend fun open(page: String, callbackScheme: String) {}

    /** The made-up fleets have no sign-in service, and their control plane asks for no passkey. */
    override suspend fun passkeyAgain(fleet: String): PasskeyAgain = PasskeyAgain.Done
}

/**
 * The phone's own lock: Face ID, Touch ID or the passcode on iOS (`LAContext` with `deviceOwnerAuthentication`),
 * `BiometricPrompt` allowing the device's credential on Android (`PhoneLock` on each). [OpenLock] has nothing to ask
 * (the made-up fleet's launch, tests).
 */
interface DeviceLock {
    /** Whether the phone has anything to ask for: one with no passcode stays open. */
    fun available(): Boolean

    /** Asks the person to unlock, showing `reason`: true once they did, false when they cancelled or it failed. */
    suspend fun unlock(reason: String): Boolean
}

/** A phone with nothing to ask for: the app stays open, as the made-up fleet's always does. */
class OpenLock : DeviceLock {
    override fun available(): Boolean = false

    override suspend fun unlock(reason: String): Boolean = true
}

/** A lock whose prompt is always cancelled: the lock screen's picture (`-demoLocked`). */
class DemoLock : DeviceLock {
    override fun available(): Boolean = true

    override suspend fun unlock(reason: String): Boolean = false
}

/**
 * What covers the app until the person unlocks it, and again each time it comes back from the background. An app with
 * nothing to protect yet (`enabled` false: not connected to a fleet) stays open.
 */
@Stable
class Lock(private val lock: DeviceLock) {
    /** A phone with nothing to ask for starts open, so the cover never flashes up. */
    var locked: Boolean by mutableStateOf(lock.available())
        private set
    var asking: Boolean by mutableStateOf(false)
        private set

    /** Whether the cover is drawn now. */
    fun covers(enabled: Boolean): Boolean = locked && enabled

    /** The app went to the background. */
    fun left(enabled: Boolean) {
        locked = enabled && lock.available()
    }

    suspend fun unlock(enabled: Boolean) {
        if (!enabled) {
            locked = false
            return
        }
        if (!locked || asking) return
        asking = true
        try {
            if (!lock.available()) {
                locked = false
                return
            }
            if (lock.unlock("Unlock Fleetlayer")) locked = false
        } finally {
            asking = false
        }
    }
}

/**
 * The first screen's form: the fleet's address, then signing in at its sign-in service, or a device token from
 * `fleetlayer admin device add` for a fleet that doesn't sign devices in yet.
 */
@Stable
class ConnectForm(private val model: AppModel) {
    var address: String by mutableStateOf("")
    var service: String by mutableStateOf("")

    /** The control plane didn't say where its sign-in service is: the screen asks. */
    var asksForService: Boolean by mutableStateOf(false)
        private set
    var token: String by mutableStateOf("")
    var problem: String? by mutableStateOf(null)
        private set
    var working: Boolean by mutableStateOf(false)
        private set

    /** Set when the sign-in service's field has just appeared: it takes the keyboard. */
    var focusService: Boolean by mutableStateOf(false)

    val canSignIn: Boolean get() = !working && address.isNotEmpty() && (!asksForService || service.isNotEmpty())
    val canConnect: Boolean get() = !working && address.isNotEmpty() && token.isNotEmpty()

    /** Whether the made-up fleet is offered: not once it's one of the fleets. */
    val offersDemo: Boolean get() = model.accounts.none { it.address == DemoOptions.ADDRESS }

    suspend fun signIn() = act {
        var at = service
        if (at.isEmpty()) {
            val found = model.signIn.service(address)
            if (found == null) {
                asksForService = true
                focusService = true
                return@act null
            }
            at = found
        }
        try {
            val token = model.signIn.run(at) ?: return@act null
            model.connect(address, token)
        } catch (e: SignInProblem) {
            e.text
        }
    }

    /**
     * What a link offered ([ConnectLink]): its address in the field as a person would type it, ready for Continue; and
     * with a pairing code, the question "Connect to <host>?" in place of the form, until the person answers.
     */
    fun prefill(invite: Invite) {
        address = invite.fleet.removePrefix("https://")
        service = ""
        asksForService = false
        problem = null
        pairing = invite.takeIf { it.pair != null }
    }

    /**
     * A link's offer to pair with a one-time code (sc-11018), until it's used, refused or dismissed. The code lives
     * only here: never in logs, crash reports or saved state.
     */
    var pairing: Invite? by mutableStateOf(null)
        private set

    /** The host the pairing link names, exactly as it will be used (its port too). */
    val pairingHost: String? get() = pairing?.fleet?.removePrefix("https://")

    /**
     * Whether the link's host is a name on Fleetlayer's relay (sc-12893): a random label nobody recognises, so the
     * question doesn't make it the headline.
     */
    val pairingThroughRelay: Boolean get() = pairingHost?.let(::onRelay) ?: false

    /** [pairingHost] with a line break allowed after each dot and nowhere else it can help, so a long host wraps between labels. */
    val pairingHostWrapped: String? get() = pairingHost?.let(::breakAtDots)

    /** Whether the phone is signed in to the fleet it offers already: then pairing adds it again, as a new device. */
    val pairingAgain: Boolean get() = pairing?.let { model.hasFleet(it.fleet) } ?: false

    /**
     * Whether the link is for a fleet the phone has pinned to another key (sc-11359): its pin isn't one of the phone's
     * for that address. A link with no pin can't change the pins (see [pair]), so it doesn't warn. Then the screen warns instead of asking, with Cancel first: a computer moved or
     * rebuilt has a new key, and so does someone in the middle. The pins the phone has stay until pairing succeeds.
     */
    val pairingNewKey: Boolean get() = pairing?.let { invite -> invite.pin != null && model.pinsAt(invite.fleet).let { pins -> pins.isNotEmpty() && invite.pin !in pins } } ?: false

    /**
     * The person said yes: trade the code for a device token and keep it as `device add`'s would be kept, with the
     * link's pin, when it has one, as the fleet's pins from now on.
     */
    suspend fun pair() = act {
        val invite = pairing ?: return@act null
        val code = invite.pair ?: return@act null
        // Only a link that carries a pin changes the fleet's pins. One without keeps the pins the phone has for that
        // address, so pairing goes over them, works when it's the same computer, and can't unpin the fleet.
        val pins = invite.pin?.let(::listOf) ?: model.pinsAt(invite.fleet)
        try {
            val token = model.signIn.pair(invite.fleet, code, pins)
            // The question stays, its spinner turning, until the fleet is kept (sc-12508): it's what the screen shows,
            // and the screen's scope runs this, so taking it away first would cancel connecting halfway. The code is
            // spent either way, so it goes once connecting has answered, and a problem shows on the form.
            model.connect(invite.fleet, token, pins = pins).also { pairing = null }
        } catch (e: PairProblem) {
            if (e.final) pairing = null
            e.text
        }
    }

    /** The person said no: the code is forgotten. */
    fun dismissPairing() {
        pairing = null
        problem = null
    }

    suspend fun connect() = act { model.connect(address, token) }

    suspend fun demo() = act { model.connect(DemoOptions.ADDRESS, "demo") }

    private suspend fun act(work: suspend () -> String?) {
        working = true
        try {
            problem = work()
        } catch (e: CancellationException) {
            throw e
        } finally {
            working = false
        }
    }
}

/** The phone's name, as the person named it where the platform tells: what the control plane lists the device as. */
internal expect fun deviceName(): String

/** Whether `host` (with or without its port) is one label under Fleetlayer's relay domain, as `fleetlayer up` gets one. */
fun onRelay(host: String): Boolean = RELAY_NAME.matches(host.lowercase().substringBefore(':'))

private val RELAY_NAME = Regex("[a-z0-9]([a-z0-9-]*[a-z0-9])?\\.fleetlayer\\.link")

/** The host with a zero-width break opportunity after each ".", so it wraps between its labels, never inside one that fits. */
fun breakAtDots(host: String): String = host.replace(".", ".\u200B")
