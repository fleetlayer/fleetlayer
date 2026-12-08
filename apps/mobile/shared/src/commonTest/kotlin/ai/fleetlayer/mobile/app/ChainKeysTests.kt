package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.DeviceKind
import ai.fleetlayer.mobile.core.PlaneRootAlg
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlinx.coroutines.test.runTest

/** sc-10755: the phone's chain keys, kept to the same rules on the Secure Enclave and the Android Keystore. */
class ChainKeysTests {
    private val hardware = FakeHardware()
    private val keys = ChainKeys(hardware, "fp_x")

    @Test
    fun theDeviceKeyAsksEveryTimeAndTheLoginKeyNever() = runTest {
        val device = keys.make("Lee’s iPhone")
        assertEquals(DeviceKind.PHONE, device.kind)
        assertEquals(PlaneRootAlg.ES256, device.key.alg)
        assertNotNull(device.login)
        assertEquals(true, hardware.keys.getValue("ai.fleetlayer.chain.fp_x.key").presence)
        assertEquals(false, hardware.keys.getValue("ai.fleetlayer.chain.fp_x.login").presence)

        assertNotNull(keys.signer("Join Lee’s chain")(byteArrayOf(1)))
        assertNotNull(keys.loginSigner(byteArrayOf(2)))
        assertEquals(listOf<Pair<String, String?>>("ai.fleetlayer.chain.fp_x.key" to "Join Lee’s chain", "ai.fleetlayer.chain.fp_x.login" to null), hardware.signed)
    }

    @Test
    fun aKeyTheHardwareDoesntVouchForIsNeverUsed() = runTest {
        keys.make("phone")
        hardware.keys.getValue("ai.fleetlayer.chain.fp_x.key").presenceEveryUse = false
        assertNull(keys.device("phone"))
        assertNull(keys.signer("x")(byteArrayOf(1)))
        hardware.keys.getValue("ai.fleetlayer.chain.fp_x.key").presenceEveryUse = true
        hardware.keys.getValue("ai.fleetlayer.chain.fp_x.login").inHardware = false
        assertNull(keys.device("phone"))
        assertNull(keys.loginSigner(byteArrayOf(1)))
    }

    @Test
    fun aCancelledPromptSignsNothing() = runTest {
        keys.make("phone")
        hardware.prompt = HardwareSigned.Cancelled
        assertNull(keys.signer("x")(byteArrayOf(1)))
    }

    @Test
    fun keysAreMadeOnlyWhereTheyCanBe() = runTest {
        hardware.missing = "No Face ID set up."
        assertEquals("No Face ID set up.", assertFailsWith<HardwareProblem> { keys.make("phone") }.why)
        hardware.missing = null
        hardware.failing = "the Secure Enclave said no"
        assertFailsWith<HardwareProblem> { keys.make("phone") }
        assertEquals(emptySet(), hardware.keys.keys, "nothing half made is left")
    }

    @Test
    fun eachPlaneHasItsOwn() = runTest {
        keys.make("phone")
        ChainKeys(hardware, "fp_y").make("phone")
        keys.remove()
        assertEquals(setOf("ai.fleetlayer.chain.fp_y.key", "ai.fleetlayer.chain.fp_y.login"), hardware.keys.keys)
    }
}
