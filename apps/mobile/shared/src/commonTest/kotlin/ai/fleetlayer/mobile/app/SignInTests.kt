package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.APIRequest
import ai.fleetlayer.mobile.core.DisplayClock
import ai.fleetlayer.mobile.core.Transport
import ai.fleetlayer.mobile.core.TransportResponse
import ai.fleetlayer.mobile.demo.DemoOptions
import ai.fleetlayer.mobile.demo.DemoServer
import ai.fleetlayer.mobile.demo.DemoTransport
import kotlin.test.AfterTest
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNull
import kotlin.test.assertTrue
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.Job
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest

/** A sign-in service that answers: where it is, and a device token for whoever signs in. */
private class AnsweringSignIn(private val token: String?) : SignIn {
    val ran = mutableListOf<String>()

    override suspend fun service(fleet: String): String? = "signin.example.com"

    override suspend fun run(service: String): String? {
        ran += service
        return token
    }

    override suspend fun open(page: String, callbackScheme: String) {}

    override suspend fun passkeyAgain(fleet: String): PasskeyAgain = PasskeyAgain.Cancelled
}

/** A fleet that pairs phones with codes (sc-11018): what each trade answers, in turn, and the codes it was given. */
private class PairingSignIn(answers: List<Result<String>> = emptyList()) : SignIn {
    private val answers = answers.toMutableList()
    val traded = mutableListOf<Pair<String, String>>()
    val pinned = mutableListOf<List<String>>()

    override suspend fun service(fleet: String): String? = null

    override suspend fun run(service: String): String? = null

    override suspend fun open(page: String, callbackScheme: String) {}

    override suspend fun passkeyAgain(fleet: String): PasskeyAgain = PasskeyAgain.Cancelled

    override suspend fun pair(fleet: String, code: String, pins: List<String>): String {
        traded += fleet to code
        pinned += pins
        return answers.removeAt(0).getOrThrow()
    }
}

/** A lock that answers as it's told. */
private class TellingLock(var available: Boolean, var unlocks: Boolean) : DeviceLock {
    var asked = 0

    override fun available(): Boolean = available

    override suspend fun unlock(reason: String): Boolean {
        asked += 1
        return unlocks
    }
}

@OptIn(ExperimentalCoroutinesApi::class)
class SignInTests {
    private val options = DemoOptions(frozen = true, numbered = false)

    /** Every endpoint the model made a transport for, in order. */
    private val endpoints = mutableListOf<Endpoint>()

    @AfterTest
    fun unfreeze() {
        DisplayClock.fixed = null
    }

    /** A model with no fleet yet, as just installed; only the made-up fleets' addresses answer. */
    private fun TestScope.fresh(signIn: SignIn = DemoSignIn(), tokens: TokenStore = MemoryTokens(), made: (Endpoint) -> Unit = {}): AppModel {
        DisplayClock.fixed = options.launched
        val server = DemoServer(options, backgroundScope)
        val scope = CoroutineScope(backgroundScope.coroutineContext + Job(backgroundScope.coroutineContext[Job]))
        val nowhere = object : Transport {
            override suspend fun send(request: APIRequest): TransportResponse = throw IllegalStateException("no network")
        }
        return AppModel(
            scope,
            {
                endpoints += it
                made(it)
                if (it.address == DemoOptions.ADDRESS || it.address == "https://fleet.example.com") DemoTransport(server, it.address) else nowhere
            },
            emptyList(),
            jitter = { 0.0 },
            tokens = tokens,
            signIn = signIn,
        )
    }

    @Test
    fun anAddressIsMadeAURL() {
        assertEquals("https://fleet.example.com", SignIn.url("  fleet.example.com "))
        assertEquals("https://fleet.example.com/base", SignIn.url("https://fleet.example.com/base"))
        assertEquals("http://localhost:8080", SignIn.url("http://localhost:8080"))
        assertNull(SignIn.url("http://fleet.example.com"))
        assertNull(SignIn.url("not an address"))
        assertNull(SignIn.url(""))
    }

    @Test
    fun withNoSignInServiceKnownTheFormAsksForIt() = runTest {
        val model = fresh()
        val form = ConnectForm(model)
        assertFalse(form.canSignIn)
        form.address = "fleet.example.com"
        assertTrue(form.canSignIn)
        form.signIn()
        assertTrue(form.asksForService)
        assertTrue(form.focusService)
        assertNull(form.problem)
        // Asked for, the service must be filled in before signing in.
        assertFalse(form.canSignIn)
        form.service = "signin.example.com"
        form.signIn()
        assertEquals("No sign-in service answered at that address.", form.problem)
        assertNull(model.current)
        assertFalse(form.working)
    }

    @Test
    fun aLinkFillsInTheFleetAndLeavesSigningInToThePerson() = runTest {
        val signIn = AnsweringSignIn("fld_new")
        val tokens = MemoryTokens()
        val model = fresh(signIn, tokens)
        model.linked(Invite("https://fleet.example.com"))
        assertEquals(Invite("https://fleet.example.com"), model.invited)
        // Nothing signs in by itself.
        runCurrent()
        assertTrue(signIn.ran.isEmpty())
        assertNull(model.current)
        val form = ConnectForm(model)
        model.takeInvited()?.let(form::prefill)
        assertNull(model.invited)
        assertEquals("fleet.example.com", form.address)
        assertTrue(form.canSignIn)
        form.signIn()
        runCurrent()
        assertEquals("https://fleet.example.com", model.current?.address)
    }

    @Test
    fun aLinkToAFleetThePhoneHasShowsIt() = runTest {
        val tokens = MemoryTokens()
        val model = fresh(AnsweringSignIn("fld_new"), tokens)
        assertNull(model.connect("fleet.example.com", "fld_one"))
        assertNull(model.connect(DemoOptions.ADDRESS, "demo"))
        assertEquals(DemoOptions.ADDRESS, model.current?.address)
        model.linked(Invite("https://FLEET.example.com"))
        assertNull(model.invited)
        assertEquals("https://fleet.example.com", model.current?.address)
    }

    @Test
    fun signingInKeepsTheDeviceTokenAndShowsTheFleet() = runTest {
        val tokens = MemoryTokens()
        val signIn = AnsweringSignIn(token = "fld_new")
        val model = fresh(signIn, tokens)
        val form = ConnectForm(model)
        form.address = "fleet.example.com"
        form.signIn()
        runCurrent()
        assertNull(form.problem)
        assertEquals(listOf("signin.example.com"), signIn.ran)
        assertEquals("https://fleet.example.com", model.current?.address)
        assertEquals("fld_new", tokens.token(model.current!!.tokenName))
    }

    @Test
    fun aClosedSignInSheetChangesNothing() = runTest {
        val model = fresh(AnsweringSignIn(token = null))
        val form = ConnectForm(model)
        form.address = "fleet.example.com"
        form.signIn()
        assertNull(form.problem)
        assertNull(model.current)
    }

    @Test
    fun aDeviceTokenConnectsAndABadAddressSaysWhy() = runTest {
        val model = fresh()
        val form = ConnectForm(model)
        form.address = "nowhere.example.com"
        form.token = "fld_1"
        assertTrue(form.canConnect)
        form.connect()
        assertEquals("No answer from that address.", form.problem)
        form.address = "not an address"
        form.connect()
        assertEquals("That isn't an address.", form.problem)
        form.address = "fleet.example.com"
        form.connect()
        runCurrent()
        assertNull(form.problem)
        assertEquals("https://fleet.example.com", model.current?.address)
    }

    @Test
    fun theDemoFleetIsOfferedUntilItsAdded() = runTest {
        val model = fresh()
        val form = ConnectForm(model)
        assertTrue(form.offersDemo)
        form.demo()
        runCurrent()
        assertNull(form.problem)
        assertEquals(DemoOptions.ADDRESS, model.current?.address)
        assertFalse(ConnectForm(model).offersDemo)
    }

    @Test
    fun theLockCoversUntilUnlockedAndAgainAfterTheBackground() = runTest {
        val device = TellingLock(available = true, unlocks = false)
        val lock = Lock(device)
        // Nothing to protect yet: never covered.
        assertFalse(lock.covers(enabled = false))
        assertTrue(lock.covers(enabled = true))
        lock.unlock(enabled = true)
        assertTrue(lock.covers(enabled = true))
        assertFalse(lock.asking)
        device.unlocks = true
        lock.unlock(enabled = true)
        assertFalse(lock.covers(enabled = true))
        lock.left(enabled = true)
        assertTrue(lock.covers(enabled = true))
        lock.unlock(enabled = true)
        assertFalse(lock.covers(enabled = true))
        assertEquals(3, device.asked)
    }

    @Test
    fun aPhoneWithNothingToAskForStaysOpen() = runTest {
        val device = TellingLock(available = false, unlocks = false)
        val lock = Lock(device)
        assertFalse(lock.covers(enabled = true))
        lock.left(enabled = true)
        assertFalse(lock.covers(enabled = true))
        lock.unlock(enabled = true)
        assertEquals(0, device.asked)
        assertFalse(Lock(OpenLock()).covers(enabled = true))
    }

    private val code = "flp_abcdefghijklmnopqrstuvwxyz234567"

    /**
     * sc-12508: the pairing question is what the screen shows, and the screen's scope runs [ConnectForm.pair], so it
     * stays until connecting has answered. Taken away as soon as the code was traded, the screen left and cancelled
     * connecting halfway: a new device on the fleet, and a phone back at the form with no fleet and no error.
     */
    @Test
    fun thePairingQuestionStaysUntilTheFleetIsKept() = runTest {
        var form: ConnectForm? = null
        val asked = mutableListOf<Boolean>()
        val model = fresh(PairingSignIn(listOf(Result.success("fld_paired")))) { asked += form?.pairing != null }
        model.linked(Invite("https://fleet.example.com", code))
        runCurrent()
        form = ConnectForm(model).also { f -> model.takeInvited()?.let(f::prefill) }
        form.pair()
        runCurrent()
        assertTrue(asked.isNotEmpty() && asked.all { it }, "the question shows while connecting")
        assertNull(form.pairing)
        assertNull(form.problem)
        assertEquals("https://fleet.example.com", model.current?.address)
    }

    @Test
    fun aPairingLinkAsksFirstThenConnectsWithTheCode() = runTest {
        val signIn = PairingSignIn(listOf(Result.success("fld_paired")))
        val model = fresh(signIn)
        model.linked(Invite("https://fleet.example.com", code))
        runCurrent()
        assertTrue(signIn.traded.isEmpty(), "nothing connects by itself")
        val form = ConnectForm(model)
        model.takeInvited()?.let(form::prefill)
        assertEquals("fleet.example.com", form.pairingHost)
        assertFalse(form.pairingAgain)
        form.pair()
        runCurrent()
        assertEquals(listOf("https://fleet.example.com" to code), signIn.traded)
        assertNull(form.pairing, "the code is forgotten once it's traded")
        assertNull(form.problem)
        assertEquals("https://fleet.example.com", model.current?.address)
    }

    @Test
    fun aSpentCodeIsDroppedAndANetworkErrorKeepsIt() = runTest {
        val signIn = PairingSignIn(
            listOf(
                Result.failure(PairProblem("No answer.", final = false)),
                Result.failure(PairProblem("That code was already used or has expired.", final = true)),
            ),
        )
        val model = fresh(signIn)
        val form = ConnectForm(model)
        form.prefill(Invite("https://fleet.example.com", code))
        form.pair()
        assertEquals("No answer.", form.problem)
        assertEquals(code, form.pairing?.pair, "kept: trying again may work")
        form.pair()
        assertEquals("That code was already used or has expired.", form.problem)
        assertNull(form.pairing)
        assertNull(model.current)
    }

    @Test
    fun cancellingForgetsTheCodeAndAFleetThePhoneHasIsAskedAboutToo() = runTest {
        val model = fresh(PairingSignIn())
        assertNull(model.connect("fleet.example.com", "fld_one"))
        model.linked(Invite("https://fleet.example.com", code))
        assertEquals(code, model.invited?.pair, "a pairing link is offered even for a fleet that's here")
        val form = ConnectForm(model)
        model.takeInvited()?.let(form::prefill)
        assertTrue(form.pairingAgain)
        form.dismissPairing()
        assertNull(form.pairing)
    }

    @Test
    fun thePhonesNameIsMadeALabelTheFleetTakes() {
        assertEquals("Sam's iPhone", deviceLabel("  Sam's iPhone "))
        assertEquals("first", deviceLabel("first\nsecond"))
        assertEquals("ab", deviceLabel("a\u0000b\u200B"))
        assertEquals("x".repeat(60), deviceLabel("x".repeat(80)))
        assertEquals("Phone", deviceLabel(" \t "))
        // An emoji across the 60th character is kept whole or left out, never split.
        val emoji = "\uD83D\uDE00"
        assertEquals("x".repeat(59) + emoji, deviceLabel("x".repeat(59) + emoji + "yy"))
        assertEquals("x".repeat(60), deviceLabel("x".repeat(60) + emoji))
        assertEquals("ab", deviceLabel("a\uD83Db"), "a lone surrogate is dropped")
    }

    @Test
    fun onlyOneLabelUnderTheRelayDomainIsTheRelay() {
        assertTrue(onRelay("k7m2qx4fpa.fleetlayer.link"))
        assertTrue(onRelay("K7M2QX4FPA.fleetlayer.link:443"))
        assertFalse(onRelay("fleetlayer.link"))
        assertFalse(onRelay("a.k7m2qx4fpa.fleetlayer.link"))
        assertFalse(onRelay("k7m2qx4fpa.evilfleetlayer.link"))
        assertFalse(onRelay("k7m2qx4fpa.fleetlayer.link.example.com"))
        assertFalse(onRelay("laptop.tail1234.ts.net"))
    }

    @Test
    fun aRelayPairingAsksAboutTheComputer() = runTest {
        val model = fresh(PairingSignIn(emptyList()))
        val form = ConnectForm(model)
        form.prefill(Invite("https://k7m2qx4fpa.fleetlayer.link", code))
        assertTrue(form.pairingThroughRelay)
        assertEquals("k7m2qx4fpa.fleetlayer.link", form.pairingHost)
        form.prefill(Invite("https://fleet.example.com", code))
        assertFalse(form.pairingThroughRelay)
    }

    @Test
    fun aHostWrapsOnlyAfterItsDots() {
        assertEquals("laptop.\u200Btail1234.\u200Bts.\u200Bnet:8443", breakAtDots("laptop.tail1234.ts.net:8443"))
        assertEquals("localhost", breakAtDots("localhost"))
    }

    private val pin = "q1-v_Z8KdRgXh0bN3cWm4yTfLpA2sE7uJiO9xYz6Hk0"
    private val other = "Zm9vYmFyYmF6cXV4cXV1eGNvcmdlZ3JhdWx0Z2FycGx"

    /** A model paired with the fleet at fleet.example.com over a link pinned to [pin]. */
    private suspend fun TestScope.pinned(signIn: PairingSignIn): AppModel {
        val model = fresh(signIn)
        val form = ConnectForm(model)
        form.prefill(Invite("https://fleet.example.com", code, pin))
        assertFalse(form.pairingNewKey, "a fleet the phone doesn't have yet")
        form.pair()
        runCurrent()
        return model
    }

    @Test
    fun aPinnedLinkPairsOverItsPinAndTheFleetKeepsIt() = runTest {
        val signIn = PairingSignIn(listOf(Result.success("fld_paired")))
        val model = pinned(signIn)
        assertEquals(listOf(listOf(pin)), signIn.pinned, "the code goes over the pin")
        assertEquals(listOf(pin), model.current?.pins)
        val fleet = endpoints.filter { it.address == "https://fleet.example.com" }
        assertTrue(fleet.isNotEmpty())
        assertTrue(fleet.all { it.pins == listOf(pin) }, "every request with the device token goes over the pin: $fleet")
    }

    @Test
    fun signingInAgainKeepsThePins() = runTest {
        val model = pinned(PairingSignIn(listOf(Result.success("fld_paired"))))
        endpoints.clear()
        // A device token typed in for the same fleet: checked over the pin, and the pin stays.
        assertNull(model.connect("fleet.example.com", "fld_two"))
        assertEquals(listOf(pin), model.current?.pins)
        assertEquals(listOf(pin), model.accounts.single().pins)
        assertTrue(endpoints.isNotEmpty() && endpoints.all { it.pins == listOf(pin) }, "$endpoints")
    }

    @Test
    fun aCodeFromAnotherServerKeyWarnsAndKeepsTheOldPinsUntilItPairs() = runTest {
        val signIn = PairingSignIn(
            listOf(
                Result.success("fld_paired"),
                Result.failure(PairProblem("No answer.", final = false)),
                Result.success("fld_again"),
            ),
        )
        val model = pinned(signIn)
        val form = ConnectForm(model)
        form.prefill(Invite("https://fleet.example.com", code, pin))
        assertFalse(form.pairingNewKey, "the same key: asked as before")
        form.prefill(Invite("https://fleet.example.com", code))
        assertFalse(form.pairingNewKey, "no pin can't change the pins, so nothing to warn about")
        form.prefill(Invite("https://fleet.example.com", code, other))
        assertTrue(form.pairingNewKey, "another key")
        form.pair()
        assertEquals("No answer.", form.problem)
        assertEquals(listOf(pin), model.accounts.single().pins, "kept until pairing succeeds")
        form.pair()
        runCurrent()
        assertEquals(listOf(other), model.accounts.single().pins)
        assertEquals(listOf(other), model.current?.pins)
    }

    @Test
    fun aCodeWithNoPinForAPinnedFleetPairsOverTheOldPinAndKeepsIt() = runTest {
        val signIn = PairingSignIn(listOf(Result.success("fld_paired"), Result.success("fld_again")))
        val model = pinned(signIn)
        val form = ConnectForm(model)
        // A link without a pin (or one made to look like it) for the pinned fleet: it can't unpin it.
        form.prefill(Invite("https://fleet.example.com", code))
        form.pair()
        runCurrent()
        assertEquals(listOf(listOf(pin), listOf(pin)), signIn.pinned, "the code goes over the pin the phone has")
        assertEquals(listOf(pin), model.accounts.single().pins)
        assertEquals(listOf(pin), model.current?.pins)
    }

    @Test
    fun anHttpAddressForAPinnedHostStillGoesOverThePins() = runTest {
        val model = pinned(PairingSignIn(listOf(Result.success("fld_paired"))))
        assertEquals(listOf(pin), model.pinsAt("http://fleet.example.com"))
        assertEquals(listOf(pin), model.pinsAt("https://FLEET.example.com:8443"))
        assertEquals(emptyList(), model.pinsAt("https://other.example.com"))
    }

    @Test
    fun aFleetWithNoPinsIsAskedAsBefore() = runTest {
        val model = fresh(PairingSignIn(listOf(Result.success("fld_paired"))))
        assertNull(model.connect("fleet.example.com", "fld_one"))
        val form = ConnectForm(model)
        form.prefill(Invite("https://fleet.example.com", code))
        assertFalse(form.pairingNewKey)
        form.prefill(Invite("https://fleet.example.com", code, pin))
        assertFalse(form.pairingNewKey, "pinning a fleet that had no pin isn't a change of key")
        form.pair()
        runCurrent()
        assertEquals(listOf(pin), model.current?.pins)
    }
}
