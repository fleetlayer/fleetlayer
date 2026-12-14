package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.APIRequest
import ai.fleetlayer.mobile.core.DisplayClock
import ai.fleetlayer.mobile.core.PushPermission
import ai.fleetlayer.mobile.core.PushPlatform
import ai.fleetlayer.mobile.core.PushRegistration
import ai.fleetlayer.mobile.core.Scripted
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
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.jsonObject
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.Job
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest

/** A platform whose system question is answered by `answer`, counting how often it's asked. */
private class AskingPush(var permission: PushPermission, private val answer: PushPermission = PushPermission.ALLOWED) : PushPlatform {
    var asked = 0
    var openedSettings = 0
    val kept = mutableMapOf<String, PushRegistration>()
    override val app = "ai.example.app"
    override val platform = "apns"

    override suspend fun permission() = permission

    override suspend fun token(): String? {
        if (permission == PushPermission.NOT_ASKED) {
            asked++
            permission = answer
        }
        return if (permission == PushPermission.ALLOWED) "aa".repeat(32) else null
    }

    override fun openSettings() {
        openedSettings++
    }

    /** Every number the app put on its icon. */
    val badged = mutableListOf<Int>()

    override fun badge(count: Int) {
        badged += count
    }

    override fun newSeed() = ByteArray(32) { 7 }
    override fun recipient(seed: ByteArray) = "age1pq1seed${seed[0]}"
    override fun load(fleet: String) = kept[fleet]
    override fun save(fleet: String, registration: PushRegistration?) {
        if (registration == null) kept.remove(fleet) else kept[fleet] = registration
    }
}

/** The made-up fleet, offering push through one relay. */
private class Offering(private val inner: Transport, private val relays: String) : Transport {
    override suspend fun send(request: APIRequest): TransportResponse {
        val answer = inner.send(request)
        if (request.path != "v1/me") return answer
        val me = Json.parseToJsonElement(answer.body.decodeToString()).jsonObject
        val push = Json.parseToJsonElement("""{"relays":$relays,"on":false}""")
        return TransportResponse(answer.status, JsonObject(me + ("push" to push)).toString().encodeToByteArray())
    }
}

/** The made-up fleet with no sessions, as a computer that has just been set up shows it. */
private class NoSessions(private val inner: Transport) : Transport {
    override suspend fun send(request: APIRequest): TransportResponse {
        val answer = inner.send(request)
        if (request.path != "v1/fleet" || answer.status != 200) return answer
        val fleet = Json.parseToJsonElement(answer.body.decodeToString()).jsonObject
        return TransportResponse(answer.status, JsonObject(fleet + ("sessions" to JsonArray(emptyList()))).toString().encodeToByteArray())
    }
}

/**
 * sc-11101: the app asks about notifications with its reason first, and the system's own question (which [PushPlatform.token]
 * brings up) comes only after the person's Allow.
 */
@OptIn(ExperimentalCoroutinesApi::class)
class PushAskTests {
    private val options = DemoOptions(frozen = true, numbered = false)
    private val fleet = "https://fleet.example.com"
    private val relay = "https://push.example.com"
    private val keptLater = mutableListOf<Boolean>()

    @AfterTest
    fun reset() {
        DisplayClock.fixed = null
    }

    private fun TestScope.model(push: AskingPush, later: Boolean = false, relays: String = """["$relay"]""", empty: Boolean = false): AppModel {
        DisplayClock.fixed = options.launched
        val server = DemoServer(options, backgroundScope)
        val scope = CoroutineScope(backgroundScope.coroutineContext + Job(backgroundScope.coroutineContext[Job]))
        val relayAnswers = Scripted { r -> if (r.method == "POST") 201 to """{"handle":"ph_one","key":"k1"}""" else 200 to "{}" }
        return AppModel(
            scope,
            { if (it.address == relay) relayAnswers else Offering(DemoTransport(server, it.address).let { t -> if (empty) NoSessions(t) else t }, relays) },
            emptyList(),
            jitter = { 0.0 },
            tokens = MemoryTokens(),
            push = push,
            pushLater = later,
            keepPushLater = { keptLater += it },
        )
    }

    @Test
    fun aFleetThatOffersPushAsksTheAppsQuestionAndNeverTheSystemsBeforeAllow() = runTest {
        val push = AskingPush(PushPermission.NOT_ASKED)
        val model = model(push)
        assertNull(model.connect(fleet, "fld_one"))
        runCurrent()
        assertTrue(model.asksPush)
        assertEquals(0, push.asked, "the system's question waits for Allow")
        assertTrue(push.kept.isEmpty())

        model.allowPush()
        runCurrent()
        assertFalse(model.asksPush)
        assertEquals(1, push.asked)
        assertEquals(PushPermission.ALLOWED, model.pushPermission)
        assertEquals(relay, push.kept.values.single().relay)
        assertEquals(listOf(false), keptLater)
    }

    @Test
    fun aFleetWithNoSessionYetWaitsToAskUntilItsFirstSession() = runTest {
        val push = AskingPush(PushPermission.NOT_ASKED)
        val model = model(push, empty = true)
        assertNull(model.connect(fleet, "fld_one"))
        runCurrent()
        assertTrue(model.fleet.sessions.isEmpty(), "${model.fleet.sessions}")
        assertTrue(model.asksPush, "the fleet offers push")
        assertFalse(model.asksPushNow, "nothing to notify about until a session starts (sc-12894)")
        assertEquals(0, push.asked)
    }

    @Test
    fun aFleetWithSessionsAsksRightAway() = runTest {
        val model = model(AskingPush(PushPermission.NOT_ASKED))
        assertNull(model.connect(fleet, "fld_one"))
        runCurrent()
        assertTrue(model.fleet.sessions.isNotEmpty())
        assertTrue(model.asksPushNow)
    }

    @Test
    fun theIconsBadgeIsSetAgainOnComingBackEvenWhenTheCountDidntChange() = runTest {
        val push = AskingPush(PushPermission.ALLOWED)
        val model = model(push)
        assertNull(model.connect(fleet, "fld_one"))
        runCurrent()
        push.badged.clear()
        // A notification may have changed it while the app was away (sc-12464): coming back sets it again, at once.
        model.resumed()
        runCurrent()
        assertEquals(model.todos!!.count, push.badged.firstOrNull(), "${push.badged}")
    }

    @Test
    fun notNowIsKeptAndSettingsOffersItInstead() = runTest {
        val push = AskingPush(PushPermission.NOT_ASKED)
        val model = model(push)
        assertNull(model.connect(fleet, "fld_one"))
        runCurrent()
        model.pushNotNow()
        assertFalse(model.asksPush)
        assertTrue(model.pushLater)
        assertEquals(listOf(true), keptLater)
        // Coming back to the app doesn't ask again.
        model.resumed()
        runCurrent()
        assertFalse(model.asksPush)
        assertEquals(0, push.asked)
        assertEquals(PushPermission.NOT_ASKED, model.pushPermission)
    }

    @Test
    fun notNowFromAnEarlierRunIsntAskedAgain() = runTest {
        val push = AskingPush(PushPermission.NOT_ASKED)
        val model = model(push, later = true)
        assertNull(model.connect(fleet, "fld_one"))
        runCurrent()
        assertFalse(model.asksPush)
        assertTrue(model.pushLater)
    }

    @Test
    fun aRefusalAtTheSystemsQuestionLeavesSettingsToTurnItBackOn() = runTest {
        val push = AskingPush(PushPermission.NOT_ASKED, answer = PushPermission.REFUSED)
        val model = model(push)
        assertNull(model.connect(fleet, "fld_one"))
        runCurrent()
        model.allowPush()
        runCurrent()
        assertEquals(PushPermission.REFUSED, model.pushPermission)
        assertTrue(push.kept.isEmpty())
        // Later starts don't ask: only the system's settings can turn it back on.
        model.resumed()
        runCurrent()
        assertFalse(model.asksPush)
        model.openPushSettings()
        assertEquals(1, push.openedSettings)
    }

    @Test
    fun alreadyAllowedRegistersWithoutAsking() = runTest {
        val push = AskingPush(PushPermission.ALLOWED)
        val model = model(push)
        assertNull(model.connect(fleet, "fld_one"))
        runCurrent()
        assertFalse(model.asksPush)
        assertEquals(1, push.kept.size)
    }

    @Test
    fun aFleetThatDoesntPushAsksNothing() = runTest {
        val push = AskingPush(PushPermission.NOT_ASKED)
        val model = model(push, relays = "[]")
        assertNull(model.connect(fleet, "fld_one"))
        runCurrent()
        assertFalse(model.asksPush)
        assertEquals(0, push.asked)
    }
}
