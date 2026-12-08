package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.DisplayClock
import ai.fleetlayer.mobile.core.Enrol
import ai.fleetlayer.mobile.core.EnrolVectors
import ai.fleetlayer.mobile.core.PlayedFleet
import ai.fleetlayer.mobile.demo.DemoOptions
import ai.fleetlayer.mobile.demo.DemoServer
import ai.fleetlayer.mobile.demo.DemoTransport
import kotlin.test.AfterTest
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertIs
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.advanceUntilIdle
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest

/** sc-10755: the first screen's "Join with a code", through the model to the fleet shown and its chain record kept. */
@OptIn(ExperimentalCoroutinesApi::class)
class JoinFormTests {
    private val v = EnrolVectors()
    private val options = DemoOptions(frozen = true, numbered = false)
    private val hardware = SoftHardware(presenceOnly = false)
    private val preferences = MemoryPreferences()

    @AfterTest
    fun unfreeze() {
        DisplayClock.fixed = null
    }

    /** A phone with no fleet yet; the fleet's control plane is the demo's, and its chain and E are played. */
    private fun TestScope.phone(fleet: PlayedFleet, roots: VectorRoots): Pair<AppModel, Chains> {
        DisplayClock.fixed = options.launched
        val server = DemoServer(options, backgroundScope)
        val scope = CoroutineScope(backgroundScope.coroutineContext + Job(backgroundScope.coroutineContext[Job]))
        val chains = Chains(hardware, v.crypto, preferences, { roots }, { fleet }, { v.now })
        val model = AppModel(
            scope, { DemoTransport(server, it.address) }, emptyList(), jitter = { 0.0 }, tokens = MemoryTokens(), chains = chains,
        )
        return model to chains
    }

    @Test
    fun aPhoneJoinsWithACodeAndTheFleetIsShown() = runTest {
        val fleet = PlayedFleet(v)
        val roots = VectorRoots(v)
        val (model, chains) = phone(fleet, roots)
        val form = JoinForm(model)
        form.address = "fleet.example.com"
        form.code = "abcde-fghij"
        assertTrue(form.canJoin)
        val run = launch { form.start() }
        runCurrent()
        val asked = assertIs<JoinStage.Asked>(form.stage)
        assertEquals("lee", asked.handle)
        assertNull(roots.pinned)
        form.answer(true)
        runCurrent()
        val numbers = assertIs<JoinStage.Numbers>(form.stage).shown.split(" ").filter { it.isNotEmpty() }.map { it.toInt() }
        assertFalse(form.canConfirm)
        form.typed = Enrol.showConfirmation(fleet.typeOnE(numbers))
        assertTrue(form.canConfirm)
        form.confirm()
        advanceUntilIdle()
        run.join()
        assertNull(form.problem)
        assertTrue(form.joined)
        val account = assertNotNull(model.current)
        assertEquals("https://fleet.example.com", account.address)
        assertEquals("d_new", chains.record(account)?.device)
        assertNotNull(roots.pinned)

        model.disconnect()
        assertNull(chains.record(account))
        assertEquals(emptySet(), hardware.keys.keys, "signing out of the only fleet on that plane removes its chain keys")
    }

    @Test
    fun stoppingAtTheNumbersKeepsNothing() = runTest {
        val fleet = PlayedFleet(v)
        val roots = VectorRoots(v)
        val (model, _) = phone(fleet, roots)
        val form = JoinForm(model)
        form.address = "fleet.example.com"
        form.code = "ABCDE-FGHIJ"
        val run = launch { form.start() }
        runCurrent()
        form.answer(true)
        runCurrent()
        assertIs<JoinStage.Numbers>(form.stage)
        form.stop()
        advanceUntilIdle()
        run.join()
        assertNotNull(form.problem)
        assertFalse(form.joined)
        assertEquals(JoinStage.Code, form.stage)
        assertNull(model.current)
        assertNull(roots.pinned)
        assertEquals(emptySet(), hardware.keys.keys)
    }
}
