package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.APIRequest
import ai.fleetlayer.mobile.core.DisplayClock
import ai.fleetlayer.mobile.core.ShareLength
import ai.fleetlayer.mobile.core.ShareLevel
import ai.fleetlayer.mobile.core.Transport
import ai.fleetlayer.mobile.core.TransportResponse
import ai.fleetlayer.mobile.demo.DemoOptions
import ai.fleetlayer.mobile.demo.DemoServer
import ai.fleetlayer.mobile.demo.DemoTransport
import kotlin.test.AfterTest
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue
import kotlin.time.Duration.Companion.days
import kotlin.time.Instant
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.Job
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest

/** Every request a transport carried, and the answers from the one it wraps. */
private class Noting(private val inner: Transport) : Transport {
    val requests = mutableListOf<APIRequest>()

    override suspend fun send(request: APIRequest): TransportResponse {
        requests += request
        return inner.send(request)
    }
}

/** A sign-in that answers a passkey request as it's told. */
private class Asking(var answer: PasskeyAgain) : SignIn {
    var asked = 0

    override suspend fun service(fleet: String): String? = null

    override suspend fun run(service: String): String? = null

    override suspend fun open(page: String, callbackScheme: String) {}

    override suspend fun passkeyAgain(fleet: String): PasskeyAgain {
        asked += 1
        return answer
    }
}

/** Sharing a session from its menu (sc-9064), and the sessions shared with the person (sc-9083), on the made-up fleet. */
@OptIn(ExperimentalCoroutinesApi::class)
class SharingTests {
    private val options = DemoOptions(frozen = true, numbered = false, extras = true)
    private val account = Account(id = "", address = DemoOptions.ADDRESS, handle = "sam")

    @AfterTest
    fun unfreeze() {
        DisplayClock.fixed = null
    }

    private fun TestScope.model(signIn: SignIn = DemoSignIn(), noting: (Noting) -> Unit = {}): AppModel {
        DisplayClock.fixed = options.launched
        val server = DemoServer(options, backgroundScope)
        val scope = CoroutineScope(backgroundScope.coroutineContext + Job(backgroundScope.coroutineContext[Job]))
        val model = AppModel(scope, { Noting(DemoTransport(server, it.address)).also(noting) }, listOf(account), jitter = { 0.0 }, signIn = signIn)
        runCurrent()
        return model
    }

    private fun AppModel.named(name: String) = fleet.sessions.first { it.name == name }

    @Test
    fun aSessionOfTheirsListsItsSharesAndWhomItMayGoTo() = runTest {
        val model = model()
        val sharing = assertNotNull(model.sharing(model.named("planning")))
        assertFalse(sharing.mayShare, "nothing is known before the fleet is asked")
        sharing.load()
        assertTrue(sharing.mayShare)
        assertEquals(listOf("lee"), sharing.shares.map { it.whom })
        assertEquals(listOf("dana", "lee", "priya"), sharing.people.people.map { it.handle })
        assertEquals(listOf("everyone", "qa"), sharing.people.teams)
        assertEquals("session:planning-1@server", sharing.target)
    }

    @Test
    fun sharingToReadSendsTheChoiceAndListsTheNewShare() = runTest {
        val noted = mutableListOf<Noting>()
        val model = model { noted += it }
        val sharing = assertNotNull(model.sharing(model.named("docs")))
        sharing.load()
        assertFalse(sharing.canShare, "nobody chosen yet")
        sharing.to = "dana"
        sharing.length = ShareLength.WEEK
        sharing.share()
        assertNull(sharing.problem)
        assertEquals(listOf("dana"), sharing.shares.map { it.whom })
        assertEquals(ShareLevel.READ, sharing.shares.single().level)
        assertEquals(DisplayClock.now + 7.days, sharing.shares.single().ends)
        assertEquals("", sharing.to, "ready for the next")
        val sent = noted.flatMap { it.requests }.single { it.method == "POST" && it.path == "v1/shares" }
        assertTrue(sent.body?.decodeToString().orEmpty().contains("\"target\":\"session:docs-1@server\""))
        assertTrue(sent.body?.decodeToString().orEmpty().contains("\"verb\":\"read\""))

        sharing.end(sharing.shares.single())
        assertEquals(emptyList(), sharing.shares)
    }

    @Test
    fun aChatShareAsksForThePasskeyFirst() = runTest {
        val signIn = Asking(PasskeyAgain.Done)
        val model = model(signIn)
        val sharing = assertNotNull(model.sharing(model.named("planning")))
        sharing.load()
        sharing.to = "team:qa"
        sharing.level = ShareLevel.CHAT
        sharing.length = ShareLength.STOPPED
        sharing.share()
        assertEquals(1, signIn.asked)
        val chat = sharing.shares.single { it.team == "qa" }
        assertEquals(ShareLevel.CHAT, chat.level)
        assertNull(chat.until)
        assertEquals("team qa", chat.whom)

        // To read, nothing is asked.
        sharing.to = "priya"
        sharing.level = ShareLevel.READ
        sharing.share()
        assertEquals(1, signIn.asked)
    }

    /** Without the passkey, nothing reaches the control plane: the app never sends a chat share it couldn't vouch for. */
    @Test
    fun aChatShareWithoutThePasskeyIsNeverSent() = runTest {
        val unreachable = PasskeyAgain.Unavailable("Couldn't reach this fleet's sign-in. Try again.")
        val signIn = Asking(unreachable)
        val noted = mutableListOf<Noting>()
        val model = model(signIn) { noted += it }
        val sharing = assertNotNull(model.sharing(model.named("planning")))
        sharing.load()
        sharing.to = "dana"
        sharing.level = ShareLevel.CHAT
        sharing.share()
        assertEquals(unreachable.text, sharing.problem)
        assertEquals("dana", sharing.to, "kept, to share to read instead")
        assertFalse(sharing.busy)

        signIn.answer = PasskeyAgain.Cancelled
        sharing.share()
        assertNull(sharing.problem, "closing the sheet needs no words")
        assertEquals(listOf("lee"), sharing.shares.map { it.whom })
        assertTrue(noted.flatMap { it.requests }.none { it.method == "POST" })
    }

    @Test
    fun aRefusalIsShownInTheControlPlanesWords() = runTest {
        val model = model()
        val sharing = assertNotNull(model.sharing(model.named("planning")))
        sharing.load()
        sharing.to = "zed"
        sharing.share()
        assertEquals("Nobody here goes by zed.", sharing.problem)
        assertEquals(listOf("lee"), sharing.shares.map { it.whom })
    }

    /** A session shared with them says who shared it, and is never theirs to share on. */
    @Test
    fun aSessionSharedWithThemSaysWhoSharedItAndHasNoShare() = runTest {
        val model = model()
        val pairing = model.named("pairing")
        assertEquals("dana", pairing.sharedBy)
        assertEquals("Shared with you", model.sections.last().title)
        assertEquals(listOf("pairing"), model.sections.last().sessions.map { it.name })
        assertNull(model.sharing(pairing))
        assertTrue(model.fleet.sessions.filter { it.name != "pairing" }.all { it.sharedBy == null })
    }

    @Test
    fun aShareEndsAtTheTimeChosen() {
        val now = Instant.parse("2026-12-01T17:41:00Z")
        assertEquals(Instant.parse("2026-12-01T18:41:00Z"), ShareLength.HOUR.until(now))
        assertEquals(Instant.parse("2026-12-02T17:41:00Z"), ShareLength.DAY.until(now))
        assertNull(ShareLength.STOPPED.until(now))
    }
}
