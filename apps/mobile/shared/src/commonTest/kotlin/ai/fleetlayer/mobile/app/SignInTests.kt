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

    @AfterTest
    fun unfreeze() {
        DisplayClock.fixed = null
    }

    /** A model with no fleet yet, as just installed; only the made-up fleets' addresses answer. */
    private fun TestScope.fresh(signIn: SignIn = DemoSignIn(), tokens: TokenStore = MemoryTokens()): AppModel {
        DisplayClock.fixed = options.launched
        val server = DemoServer(options, backgroundScope)
        val scope = CoroutineScope(backgroundScope.coroutineContext + Job(backgroundScope.coroutineContext[Job]))
        val nowhere = object : Transport {
            override suspend fun send(request: APIRequest): TransportResponse = throw IllegalStateException("no network")
        }
        return AppModel(
            scope,
            { if (it.address == DemoOptions.ADDRESS || it.address == "https://fleet.example.com") DemoTransport(server, it.address) else nowhere },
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
        model.linked("https://fleet.example.com")
        assertEquals("https://fleet.example.com", model.invited)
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
        model.linked("https://FLEET.example.com")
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
}
