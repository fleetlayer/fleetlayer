package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.APIRequest
import ai.fleetlayer.mobile.core.DisplayClock
import ai.fleetlayer.mobile.core.Grouping
import ai.fleetlayer.mobile.core.SessionOrder
import ai.fleetlayer.mobile.core.Theme
import ai.fleetlayer.mobile.core.Transport
import ai.fleetlayer.mobile.core.TransportResponse
import ai.fleetlayer.mobile.core.ViewGroup
import ai.fleetlayer.mobile.core.ViewSettings
import ai.fleetlayer.mobile.demo.DemoOptions
import ai.fleetlayer.mobile.demo.DemoServer
import ai.fleetlayer.mobile.demo.DemoTransport
import kotlin.test.AfterTest
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNull
import kotlin.test.assertTrue
import kotlin.time.Duration.Companion.seconds
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.Job
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest

/** Every request a transport carried, and the answers from the one it wraps. */
private class Recording(private val inner: Transport) : Transport {
    val requests = mutableListOf<APIRequest>()

    override suspend fun send(request: APIRequest): TransportResponse {
        requests += request
        return inner.send(request)
    }
}

/** A control plane that never answers. */
private class Offline : Transport {
    var calls = 0

    override suspend fun send(request: APIRequest): TransportResponse {
        calls += 1
        throw IllegalStateException("no connection")
    }
}

@OptIn(ExperimentalCoroutinesApi::class)
class AppModelTests {
    private val options = DemoOptions(frozen = true, numbered = false)
    private val first = Account(id = "", address = DemoOptions.ADDRESS, handle = "sam")
    private val second = Account(id = "work", address = DemoOptions.SECOND, handle = "sam")

    @AfterTest
    fun unfreeze() {
        DisplayClock.fixed = null
    }

    /** A model on the made-up fleet, its work in the test's scheduler, stopped when the test ends. */
    private fun TestScope.model(
        accounts: List<Account> = listOf(first),
        settings: ViewSettings = ViewSettings(),
        kept: MutableList<ViewSettings> = mutableListOf(),
        transport: ((Endpoint) -> Transport)? = null,
        wrap: (Transport) -> Transport = { it },
    ): AppModel {
        DisplayClock.fixed = options.launched
        val server = DemoServer(options, backgroundScope)
        val scope = CoroutineScope(backgroundScope.coroutineContext + Job(backgroundScope.coroutineContext[Job]))
        return AppModel(scope, transport ?: { wrap(DemoTransport(server, it.address)) }, accounts, settings, keepSettings = { kept += it }, jitter = { 0.0 })
    }

    @Test
    fun theFleetIsFollowedAndGroupedByMachine() = runTest {
        val model = model()
        assertEquals(Link.CONNECTING, model.link)
        assertFalse(model.loaded)
        runCurrent()
        assertTrue(model.loaded)
        assertEquals(Link.FINE, model.link)
        assertEquals(listOf("server", "studio"), model.sections.map { it.title })
        // The made-up fleet's server has planning, every other named session from billing on, deploy and review; deploy
        // waits on a prompt, so it comes first.
        assertEquals(listOf("deploy", "planning", "billing", "docs", "onboarding", "mobile", "support", "review"), model.sections[0].sessions.map { it.name })
        assertEquals(5, model.sections[1].sessions.size)
        assertEquals(listOf("laptop"), model.fleet.nodes.filter { it.online == false }.map { it.name })
    }

    @Test
    fun countsSayWhatNeedsThePersonWhatWorksAndWhatFinished() = runTest {
        val model = model()
        runCurrent()
        assertEquals(AppModel.Counts(needYou = 1, working = 4, finished = 2), model.counts(DisplayClock.now))
    }

    @Test
    fun changingTheGroupingOrOrderRearrangesTheListAndKeepsTheSettings() = runTest {
        val kept = mutableListOf<ViewSettings>()
        val model = model(kept = kept)
        runCurrent()
        model.settings = model.settings.copy(grouping = Grouping.NONE, order = SessionOrder.ALPHABETICAL)
        assertEquals(1, model.sections.size)
        assertNull(model.sections[0].title)
        // deploy waits on a prompt: first, until "Needs you first" is off.
        assertEquals("deploy", model.sections[0].sessions.first().name)
        model.settings = model.settings.copy(needsYouFirst = false)
        assertEquals("api", model.sections[0].sessions.first().name)
        kept.removeAt(kept.lastIndex)
        assertEquals(Grouping.NONE, kept.last().grouping)
        // A change that leaves the list as it is (the theme) is kept without rearranging anything.
        val before = model.sections
        model.settings = model.settings.copy(theme = Theme.DARK)
        assertTrue(before === model.sections)
        assertEquals(2, kept.size)
        // Setting what's already set keeps nothing.
        model.settings = model.settings.copy()
        assertEquals(2, kept.size)
    }

    @Test
    fun markingASessionShowsAtOnceAndTellsTheFleet() = runTest {
        var recording: Recording? = null
        val server = DemoServer(options, backgroundScope)
        val model = model(transport = { account -> Recording(DemoTransport(server, account.address)).also { recording = it } })
        runCurrent()
        val billing = model.sections.flatMap { it.sessions }.first { it.name == "billing" }
        assertTrue(billing.mark.unread)
        model.mark(billing, read = true)
        assertFalse(model.session(billing.id)!!.mark.unread)
        assertFalse(model.sections.flatMap { it.sessions }.first { it.name == "billing" }.mark.unread, "the list shows it at once")
        runCurrent()
        val sent = recording!!.requests.last { it.path == "v1/sessions/mark" }
        assertEquals("""{"node":"server","read":true,"sessionId":"billing-1"}""", sent.body!!.decodeToString())
        model.mark(billing, muted = true)
        assertTrue(model.session(billing.id)!!.mark.muted)
    }

    @Test
    fun aChangeToThePersonsGroupsShowsAtOnceAndIsSavedWithTheFleet() = runTest {
        val model = model(settings = ViewSettings(grouping = Grouping.CUSTOM))
        runCurrent()
        // No groups yet: one section, with no heading.
        assertEquals(listOf<String?>(null), model.sections.map { it.title })
        model.changeView { it.copy(groups = it.groups + ViewGroup(id = "g1", label = "Work")) }
        model.changeView { it.moved("docs@server", "g1") }
        assertEquals(listOf("Work", "Ungrouped"), model.sections.map { it.title })
        assertEquals(listOf("docs"), model.sections[0].sessions.map { it.name })
        runCurrent()
        // Saved: the fleet's next answer carries it, and nothing is waiting to be confirmed.
        advanceTimeBy(1.seconds)
        runCurrent()
        assertEquals(listOf("docs@server"), model.fleet.view?.groups?.single()?.sessions)
        assertEquals(listOf("Work", "Ungrouped"), model.sections.map { it.title })
        assertEquals(listOf("g1"), model.view.groups.map { it.id })
    }

    @Test
    fun aControlPlaneThatSpeaksNoVersionInCommonIsSaidAndAskedAgainLater() = runTest {
        var upgraded = false
        val model = model(
            transport = {
                object : Transport {
                    override suspend fun send(request: APIRequest): TransportResponse {
                        if (upgraded) return TransportResponse(404, ByteArray(0))
                        val body = """{"error":"version_mismatch","message":"This app is older than the control plane: update the app.","data":{"upgrade":"app"}}"""
                        return TransportResponse(426, body.encodeToByteArray())
                    }
                }
            },
        )
        runCurrent()
        assertEquals(Link.OUTDATED, model.link)
        assertEquals("This app is older than the control plane: update the app.", model.mismatch?.reason)
        assertTrue(model.mismatch!!.appIsBehind)
        assertEquals(emptySet(), model.capabilities)
        // Asked again after a wait: once the plane answers otherwise, the notice goes.
        upgraded = true
        advanceTimeBy(60.seconds)
        runCurrent()
        assertEquals(Link.WAITING, model.link)
        assertNull(model.mismatch)
    }

    @Test
    fun theControlPlanesCapabilitiesAreAskedOnceItAnswers() = runTest {
        val asked = mutableListOf<String>()
        var listed = """{"contracts":[{"name":"app-api","versions":[1,1],"capabilities":[{"name":"forms","since":1}]}]}"""
        val model = model(wrap = { inner -> object : Transport {
            override suspend fun send(request: APIRequest): TransportResponse {
                asked += request.path
                if (request.path == "v1/contracts") return TransportResponse(200, listed.encodeToByteArray())
                return inner.send(request)
            }
        } })
        runCurrent()
        assertTrue(model.planeCan("forms"))
        assertFalse(model.planeCan("sealed-summaries"))
        listed = "{}"
        advanceTimeBy(60.seconds)
        runCurrent()
        assertEquals(1, asked.count { it == "v1/contracts" }, "asked once")
    }

    @Test
    fun aRemovedDeviceIsSaidAndNotAskedAgain() = runTest {
        var calls = 0
        val model = model(
            transport = {
                object : Transport {
                    override suspend fun send(request: APIRequest): TransportResponse {
                        calls += 1
                        return TransportResponse(401, """{"error":"unauthorized"}""".encodeToByteArray())
                    }
                }
            },
        )
        runCurrent()
        advanceTimeBy(60.seconds)
        runCurrent()
        assertEquals(Link.SIGNED_OUT, model.link)
        assertFalse(model.loaded)
        assertEquals(1, calls)
    }

    @Test
    fun noAnswerIsWaitedOutWithLongerWaitsEachTime() = runTest {
        val offline = Offline()
        val model = model(transport = { offline })
        runCurrent()
        assertEquals(Link.WAITING, model.link)
        assertEquals(1, offline.calls)
        // 1 second, then 2, then 4.
        advanceTimeBy(1001)
        assertEquals(2, offline.calls)
        advanceTimeBy(2001)
        assertEquals(3, offline.calls)
        advanceTimeBy(3001)
        assertEquals(3, offline.calls)
        advanceTimeBy(1000)
        assertEquals(4, offline.calls)
        assertFalse(model.loaded)
    }

    @Test
    fun theOtherFleetsSayHowManyOfTheirSessionsWaitOnThePerson() = runTest {
        val model = model(accounts = listOf(first, second))
        runCurrent()
        assertEquals(first, model.current)
        assertEquals(mapOf("work" to 1), model.waiting)
        model.show(second)
        runCurrent()
        assertEquals(second, model.current)
        assertEquals(listOf("payroll", "website"), model.sections.flatMap { it.sessions }.map { it.name })
        assertEquals(setOf(""), model.waiting.keys, "the fleet shown isn't counted, the one left is")
        assertEquals(1, model.waiting[""])
    }

    @Test
    fun aSearchOfTheTranscriptsNamesTheNodesItCouldNotSearch() = runTest {
        val model = model()
        runCurrent()
        val found = model.search("build")
        assertTrue(found.hits.isNotEmpty())
        assertTrue(found.hits.all { it.excerpt.contains("build", ignoreCase = true) })
        assertEquals(listOf("laptop"), found.missing.map { it.node })
    }

    @Test
    fun aSessionsIconComesFromTheFleetUnlessIconsAreOff() = runTest {
        val model = model()
        runCurrent()
        val docs = model.session("docs-1@server")!!
        assertNull(model.icon(docs))
        model.changeView { it.copy(icons = it.icons + ("docs@server" to ai.fleetlayer.mobile.core.SessionIcon(icon = "book-open"))) }
        assertEquals("book-open", model.icon(docs)?.icon?.icon)
        model.settings = model.settings.copy(showIcons = false)
        assertNull(model.icon(docs))
    }
}

class DemoOptionsTests {
    @Test
    fun theLaunchArgumentsOfTheIPhoneAppsPicturesAreRead() {
        val options = DemoOptions.from(listOf("app", "-demo", "-plain", "-frozen", "-demoTheme", "dark", "-place.tab", "2", "-demoSearch", "build"))
        assertTrue(options.frozen)
        assertFalse(options.numbered)
        assertEquals(Theme.DARK, options.theme)
        assertEquals(2, options.tab)
        assertEquals("build", options.search)
        assertEquals("2026-12-01T17:41:00Z", options.launched.toString())
        val plain = DemoOptions.from(emptyList())
        assertFalse(plain.frozen)
        assertTrue(plain.numbered)
        assertNull(plain.theme)
        assertNull(plain.search)
    }
}

class AccountTests {
    @Test
    fun anAccountsHostIsItsAddressWithoutTheSchemeOrPath() {
        assertEquals("demo.invalid", Account("", "https://demo.invalid", "sam").host)
        assertEquals("fleet.example.com", Account("", "https://fleet.example.com:8443/base/", "sam").host)
    }
}
