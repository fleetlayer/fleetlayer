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
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.Job
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest

/** A signer that notes which key each signature asked for, and can refuse the approving key. */
private class RecordingSigner(var refuse: SignerProblem? = null) : ApprovalSigner {
    private val inner = DemoSigner()
    val kinds = mutableListOf<ApproverKeyKind>()
    val reasons = mutableListOf<String>()
    var removed = 0

    override suspend fun make(): PublicKeys = inner.make()

    override suspend fun sign(bytes: ByteArray, with: ApproverKeyKind, reason: String): ByteArray {
        kinds += with
        reasons += reason
        if (with == ApproverKeyKind.SIGN) refuse?.let { throw it }
        return inner.sign(bytes, with, reason)
    }

    override fun remove() {
        removed += 1
    }
}

/** A control plane that answers one request by ID with another request's body, and the made-up fleet otherwise. */
private class Swapping(private val inner: Transport, private val asked: String, private val answer: String) : Transport {
    override suspend fun send(request: APIRequest): TransportResponse {
        val path = "/" + request.path.trimStart('/')
        if (request.method == "GET" && path == "/v1/approvals/$asked") {
            return inner.send(APIRequest(request.method, "/v1/approvals/$answer", request.query, request.body, request.headers))
        }
        return inner.send(request)
    }
}

@OptIn(ExperimentalCoroutinesApi::class)
class ApprovalsTests {
    private val options = DemoOptions(frozen = true, numbered = false)
    private val account = Account(id = "", address = DemoOptions.ADDRESS, handle = "sam")

    @AfterTest
    fun unfreeze() {
        DisplayClock.fixed = null
    }

    private fun TestScope.model(
        signer: ApprovalSigner,
        store: PhoneStore = MemoryStore(),
        server: DemoServer = DemoServer(options, backgroundScope),
        wrap: (Transport) -> Transport = { it },
    ): AppModel {
        DisplayClock.fixed = options.launched
        val scope = CoroutineScope(backgroundScope.coroutineContext + Job(backgroundScope.coroutineContext[Job]))
        val model = AppModel(
            scope,
            { wrap(DemoTransport(server, it.address)) },
            listOf(account),
            jitter = { 0.0 },
            stores = { store },
            signers = { signer },
        )
        runCurrent()
        return model
    }

    private fun TestScope.detail(model: AppModel, id: String): ApprovalDetail =
        ApprovalDetail(assertNotNull(model.approvals), backgroundScope, id)

    @Test
    fun settingUpEnrolsKeepsTheKeyAndShowsTheTab() = runTest {
        val store = MemoryStore()
        val model = model(RecordingSigner(), store)
        assertFalse(model.approvalsShown)
        assertNotNull(model.approvals).setUp()
        val enrolment = assertNotNull(model.approvals?.enrolment)
        assertEquals("apk_demo", enrolment.key)
        // The demo's control plane takes the key at once: the first read says so.
        assertTrue(enrolment.active)
        assertEquals("Sam's fleet", enrolment.fleet?.name)
        assertEquals(64 / 2 + 7, enrolment.signFingerprint.length)
        assertTrue(model.approvalsShown)
        assertEquals(listOf("ap_1", "ap_2"), model.approvals?.pending?.map { it.id })
        assertNull(model.approvals?.problem)
        // Kept on the phone: the next launch knows it.
        assertNotNull(store.read("approver"))
    }

    @Test
    fun theRequestShownIsTheOneFetchedByItsID() = runTest {
        val model = model(RecordingSigner())
        model.approvals!!.setUp()
        val detail = detail(model, "ap_1")
        assertNull(detail.shown)
        detail.read()
        val shown = assertNotNull(detail.shown)
        assertEquals("ap_1", shown.request.id)
        assertEquals("release@studio", shown.request.from)
        assertTrue(shown.request.detail!!.contains("op://infra/registry/password"))
        assertFalse(detail.gone)
    }

    /**
     * A sensitive tool's request (sc-9076): the agent's own words come with the list's row and with the request fetched
     * by its ID, apart from Fleetlayer's detail, and deciding it signs only what's signed without them.
     */
    @Test
    fun theAgentsWordsComeApartFromFleetlayersAndAreNeverSigned() = runTest {
        val signer = RecordingSigner()
        val model = model(signer, server = DemoServer(options.copy(extras = true), backgroundScope))
        model.approvals!!.setUp()
        assertEquals(listOf("ap_1", "ap_2", "ap_3"), model.approvals?.pending?.map { it.id })
        val row = model.approvals!!.pending.single { it.id == "ap_3" }
        assertEquals("To check the invoice page still renders after today's change to how totals are rounded.", row.agentDetail)
        val detail = detail(model, "ap_3")
        detail.read()
        val shown = assertNotNull(detail.shown)
        assertEquals(row.agentDetail, shown.request.agentDetail)
        assertTrue(shown.request.detailIsFleetlayers)
        assertFalse(shown.request.detail!!.contains("invoice"), "Fleetlayer's words only in its detail")
        signer.reasons.clear()
        detail.decide(approve = true)
        assertTrue(detail.gone)
        assertFalse(signer.reasons.single().contains("invoice"), "the Face ID line is Fleetlayer's")
        runCurrent()
        assertEquals(listOf("ap_1", "ap_2"), model.approvals?.pending?.map { it.id })
    }

    @Test
    fun anAnswerForAnotherRequestIsNeverShown() = runTest {
        val model = model(RecordingSigner(), wrap = { Swapping(it, asked = "ap_9", answer = "ap_1") })
        model.approvals!!.setUp()
        val detail = detail(model, "ap_9")
        detail.read()
        // The control plane answered with ap_1's body: nothing of it is drawn, and the screen closes.
        assertNull(detail.shown)
        assertTrue(detail.gone)
    }

    @Test
    fun approvingSignsWithTheApprovingKeyAndRefusingWithTheReadingKey() = runTest {
        val signer = RecordingSigner()
        val model = model(signer)
        model.approvals!!.setUp()
        val approve = detail(model, "ap_1")
        approve.read()
        signer.kinds.clear()
        signer.reasons.clear()
        approve.decide(approve = true)
        assertEquals(listOf(ApproverKeyKind.SIGN), signer.kinds)
        // The prompt's line comes from the fetched request alone.
        assertTrue(signer.reasons.single().contains("release on studio"))
        assertTrue(approve.gone)
        assertNull(approve.problem)

        val refuse = detail(model, "ap_2")
        refuse.read()
        signer.kinds.clear()
        refuse.decide(approve = false)
        assertEquals(listOf(ApproverKeyKind.READ), signer.kinds)
        assertTrue(refuse.gone)
        runCurrent()
        assertEquals(emptyList(), model.approvals?.pending?.map { it.id })
    }

    @Test
    fun aSignerThatCantSignAsRequiredIsShownAndNothingIsSent() = runTest {
        val signer = RecordingSigner(refuse = SignerProblem.Refused("This phone has no Face ID or fingerprint set up."))
        val model = model(signer)
        model.approvals!!.setUp()
        val detail = detail(model, "ap_1")
        detail.read()
        detail.decide(approve = true)
        assertEquals("This phone has no Face ID or fingerprint set up.", detail.problem)
        assertFalse(detail.gone)
        assertFalse(detail.busy)
        // Still waiting: no decision reached the control plane.
        model.approvals!!.refresh()
        assertTrue(model.approvals!!.pending.any { it.id == "ap_1" })

        // A cancelled prompt says nothing; a key that's gone says so.
        signer.refuse = SignerProblem.Cancelled
        detail.decide(approve = true)
        assertEquals("This phone has no Face ID or fingerprint set up.", detail.problem)
        signer.refuse = SignerProblem.Missing
        detail.decide(approve = true)
        assertEquals("This phone's key is gone. Set it up again in Settings.", detail.problem)
    }

    /**
     * Nathan's rule, end to end: Approve never signs with a key that skips the person, never falls back to a weaker one,
     * and says in the window why it refused. Nothing reaches the control plane.
     */
    @Test
    fun anApprovingKeyThatWouldSkipThePersonIsRefusedInTheWindow() = runTest {
        val hardware = FakeHardware()
        val model = model(HardwareSigner(hardware, approverTag(account)))
        model.approvals!!.setUp()
        assertNull(model.approvals!!.problem)
        val detail = detail(model, "ap_1")
        detail.read()
        hardware.keys.getValue("ai.fleetlayer.approver.sign").presenceEveryUse = false
        hardware.signed.clear()
        detail.decide(approve = true)
        assertEquals(HardwareSigner.NO_PRESENCE, detail.problem)
        assertTrue(hardware.signed.isEmpty(), "nothing signed, not even with the reading key: ${hardware.signed}")
        assertFalse(detail.gone)
        model.approvals!!.refresh()
        assertTrue(model.approvals!!.pending.any { it.id == "ap_1" }, "still waiting: no decision was sent")

        // A refusal may use the reading key.
        detail.decide(approve = false)
        assertTrue(detail.gone)
        assertTrue(hardware.signed.isNotEmpty() && hardware.signed.none { it.first.endsWith(".sign") }, hardware.signed.toString())
    }

    @Test
    fun aPhoneWithoutSecureHardwareSaysSoWhenSettingUp() = runTest {
        val hardware = FakeHardware().apply { missing = "A simulator has no Secure Enclave, so it can't approve. Use a phone." }
        val model = model(HardwareSigner(hardware, approverTag(account)))
        model.approvals!!.setUp()
        assertEquals("A simulator has no Secure Enclave, so it can't approve. Use a phone.", model.approvals!!.problem)
        assertNull(model.approvals!!.enrolment)
        assertTrue(hardware.keys.isEmpty())
    }

    @Test
    fun aKeptEnrolmentIsReadAgainAndRemovingItForgetsIt() = runTest {
        val store = MemoryStore()
        val signer = RecordingSigner()
        val server = DemoServer(options, backgroundScope)
        val first = model(signer, store, server)
        first.approvals!!.setUp()
        val key = first.approvals!!.enrolment!!.key
        first.close()

        val again = model(signer, store, server)
        assertEquals(key, again.approvals?.enrolment?.key)
        assertTrue(again.approvalsShown)
        again.approvals!!.readDevices()
        assertEquals(listOf("Studio Mac", "Simulator"), again.approvals!!.devices.map { it.name })
        assertTrue(again.approvals!!.hasAnother)

        again.approvals!!.removeHere()
        assertNull(again.approvals!!.enrolment)
        assertNull(store.read("approver"))
        assertTrue(signer.removed > 0)
        assertFalse(again.approvalsShown)
    }

    @Test
    fun anotherDeviceCanBeRemoved() = runTest {
        val model = model(RecordingSigner())
        model.approvals!!.setUp()
        model.approvals!!.readDevices()
        val mac = model.approvals!!.devices.first { it.name == "Studio Mac" }
        model.approvals!!.remove(mac)
        assertEquals(listOf("Simulator"), model.approvals!!.devices.map { it.name })
    }

    @Test
    fun disconnectingForgetsTheTokenAndTheKey() = runTest {
        val store = MemoryStore()
        val signer = RecordingSigner()
        val model = model(signer, store)
        model.approvals!!.setUp()
        model.disconnect()
        assertNull(model.current)
        assertNull(model.approvals)
        assertEquals(emptyList(), model.accounts)
        assertNull(store.read("approver"))
        assertTrue(signer.removed > 0)
    }

    @Test
    fun thePasskeyPageNamesTheFleetAndTheRequest() = runTest {
        val model = model(RecordingSigner())
        // No sign-in service answers in the demo: the screen says the page couldn't be found.
        model.approvals!!.enrol()
        assertNull(model.approvals!!.passkeyPage())
        model.approvals!!.confirm()
        assertEquals("This fleet's sign-in page couldn't be found.", model.approvals!!.problem)
        assertEquals("a%20b%2Fc", percentEncoded("a b/c"))
    }
}
