package ai.fleetlayer.mobile

import ai.fleetlayer.mobile.app.Account
import ai.fleetlayer.mobile.app.Folder
import ai.fleetlayer.mobile.app.MemoryPreferences
import ai.fleetlayer.mobile.app.MemoryTokens
import ai.fleetlayer.mobile.app.Network.configure
import ai.fleetlayer.mobile.app.Phone
import ai.fleetlayer.mobile.app.Preferences
import ai.fleetlayer.mobile.app.Saved
import ai.fleetlayer.mobile.app.temporaryPath
import ai.fleetlayer.mobile.core.DisplayClock
import ai.fleetlayer.mobile.core.Theme
import ai.fleetlayer.mobile.demo.DemoOptions
import ai.fleetlayer.mobile.ui.ImageShelf
import io.ktor.client.HttpClient
import io.ktor.client.engine.mock.MockEngine
import io.ktor.client.engine.mock.respond
import io.ktor.http.HttpHeaders
import io.ktor.http.HttpStatusCode
import io.ktor.http.headersOf
import io.ktor.utils.io.ByteReadChannel
import kotlin.test.AfterTest
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue
import kotlin.uuid.ExperimentalUuidApi
import kotlin.uuid.Uuid
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeout
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlin.time.Duration.Companion.seconds
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest

/** What the app runs on, as picked at launch: the made-up fleet only when asked, otherwise the network and the phone's files. */
@OptIn(ExperimentalUuidApi::class, kotlinx.coroutines.ExperimentalCoroutinesApi::class)
class LaunchTests {
    private val root = Folder(temporaryPath() + "/fleetlayer-launch-" + Uuid.random().toString())
    private val preferences = MemoryPreferences()

    /** Where the phone keeps device tokens: a store that outlives one launch, as the Keychain does. */
    private val tokens = MemoryTokens()

    private fun phone(debug: Boolean = true) = Phone(
        files = root.folder("files"), cache = root.folder("cache"), preferences = preferences, release = "ai.fleetlayer.test@1+1", debug = debug,
        tokens = tokens,
    )

    @AfterTest
    fun clean() {
        root.delete()
        ImageShelf.disk = null
        DisplayClock.fixed = null
    }

    private fun TestScope.scope() = CoroutineScope(backgroundScope.coroutineContext + Job(backgroundScope.coroutineContext[Job]))

    /** A control plane at an `example.com` address that knows the device `fld_test`, and every path it was asked for. */
    private class Plane {
        // Asked from the engine's own threads: kept under a lock, read as a copy.
        private val lock = Mutex()
        private val paths = mutableListOf<String>()
        suspend fun asked(): List<String> = lock.withLock { paths.toList() }
        val http = HttpClient(
            MockEngine { request ->
                lock.withLock { paths += request.url.encodedPathAndQuery }
                val json = headersOf(HttpHeaders.ContentType, "application/json")
                when {
                    request.headers[HttpHeaders.Authorization] != "Bearer fld_test" -> respond(ByteReadChannel("{}"), HttpStatusCode.Unauthorized, json)
                    request.url.encodedPath == "/v1/me" ->
                        respond(ByteReadChannel("""{"person":{"id":"p1","handle":"sam"},"tenant":"t1","device":{"id":"d1"}}"""), HttpStatusCode.OK, json)
                    request.url.encodedPath == "/v1/fleet" && request.url.parameters["unless"] == null ->
                        respond(ByteReadChannel("""{"nodes":[],"sessions":[],"etag":"e1"}"""), HttpStatusCode.OK, json)
                    request.url.encodedPath == "/v1/fleet" -> {
                        // A long poll: nothing changes while the test runs.
                        delay(50_000)
                        respond(ByteReadChannel("""{"unchanged":true}"""), HttpStatusCode.OK, json)
                    }
                    else -> respond(ByteReadChannel("{}"), HttpStatusCode.NotFound, json)
                }
            },
        ) { configure() }
    }

    @Test
    fun aDebugBuildAskedForTheDemoOpensOnTheMadeUpFleetAndKeepsNothing() = runTest {
        val launched = launch(listOf("-demo", "-frozen", "-demoTheme", "dark"), phone(), scope())
        runCurrent()
        assertEquals(listOf(DemoOptions.ADDRESS), launched.model.accounts.map { it.address })
        assertEquals(Theme.DARK, launched.model.settings.theme)
        launched.model.settings = launched.model.settings.copy(theme = Theme.LIGHT)
        assertTrue(root.names().isEmpty() && root.folder("files").names().isEmpty())
        assertNull(launched.model.crashReports)
        launched.model.close()
    }

    @Test
    fun aReleaseBuildIgnoresTheDemoArgument() = runTest {
        val launched = launch(listOf("-demo"), phone(debug = false), scope())
        assertEquals(emptyList(), launched.model.accounts)
        assertNull(launched.model.current)
        launched.model.close()
    }

    @Test
    fun withNothingSavedItOpensOnSignIn() = runTest {
        val launched = launch(emptyList(), phone(), scope())
        assertEquals(emptyList(), launched.model.accounts)
        assertNull(launched.model.current)
        // A build without a DSN sends no crash reports, and Settings has no switch for them.
        assertEquals(false, launched.model.crashReports?.available)
        launched.model.close()
    }

    @Test
    fun theDemoPickedOnSignInIsKeptOnThePhone() = runTest {
        val first = launch(emptyList(), phone(), scope())
        assertNull(first.model.connect(DemoOptions.ADDRESS, "demo"))
        runCurrent()
        assertTrue(first.model.loaded)
        first.model.settings = first.model.settings.copy(theme = Theme.DARK)
        first.model.chats!!.draft("planning-1@server", "half a thought")
        first.model.close()
        // The made-up fleet's token is never kept with the real ones.
        assertNull(tokens.token(DemoOptions.ADDRESS))
        assertEquals(listOf(Account("", DemoOptions.ADDRESS, "sam")), Saved.accounts(root.folder("files")))
        assertEquals("", preferences.string(Preferences.FLEET))

        // Opened again: the same fleet, settings and draft.
        val again = launch(emptyList(), phone(), scope())
        runCurrent()
        assertEquals(DemoOptions.ADDRESS, again.model.current?.address)
        assertEquals(Theme.DARK, again.model.settings.theme)
        assertEquals("half a thought", again.model.chats!!.drafts["planning-1@server"])
        again.model.close()
    }

    @Test
    fun aRealFleetGoesOverTheNetwork() = runTest {
        val plane = Plane()
        val launched = launch(emptyList(), phone(), scope(), http = { plane.http })
        assertEquals("That token isn't one of this fleet's devices.", launched.model.connect("fleet.example.com", "fld_wrong"))
        assertNull(launched.model.connect("fleet.example.com", "fld_test"))
        // The made-up engine answers on its own threads, in real time.
        // The long poll goes out after the fleet has loaded, so it's waited for too (CI's simulator was slower than it).
        val poll = "/v1/fleet?unless=e1&wait=50"
        withContext(Dispatchers.Default) {
            withTimeout(10.seconds) { while (!launched.model.loaded || poll !in plane.asked()) delay(20) }
        }
        assertEquals("https://fleet.example.com", launched.model.current?.address)
        // Its token is kept where the phone keeps secrets.
        assertEquals("fld_test", tokens.token("https://fleet.example.com"))
        val asked = plane.asked()
        assertTrue("/v1/me" in asked && "/v1/fleet" in asked, asked.toString())
        assertNotNull(ImageShelf.disk)
        assertEquals(root.folder("cache").folder("images").path, ImageShelf.disk?.path)
        // Signing out forgets what was kept of it.
        launched.model.chats!!.draft("a@node", "typed")
        launched.model.disconnect()
        assertEquals(emptyList(), Saved.accounts(root.folder("files")))
        assertTrue(root.folder("files").names().none { it.startsWith("drafts") || it.startsWith("outbox") }, root.folder("files").names().toString())
        assertNull(preferences.string(Preferences.FLEET))
        assertNull(tokens.token("https://fleet.example.com"))
        launched.model.close()
    }
}
