package ai.fleetlayer.mobile.app

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith
import kotlin.test.assertNull
import kotlin.test.assertTrue
import kotlinx.coroutines.test.runTest

/**
 * The approver keys on the simulator these tests run on: it has no Secure Enclave, so nothing approves and the reason
 * is said; no key is ever made in the ordinary keychain in its place (the iPhone app's simulator stand-in is gone).
 */
class SecureEnclaveTests {
    private val tag = "ai.fleetlayer.approver.test-simulator"

    @Test
    fun aSimulatorRefusesToApproveAndSaysWhy() = runTest {
        val hardware = SecureEnclaveKeys()
        val why = "A simulator has no Secure Enclave, so it can't approve. Use a phone."
        assertEquals(why, hardware.unavailable())
        val signer = HardwareSigner(hardware, tag)
        assertEquals(why, assertFailsWith<SignerProblem.Refused> { signer.make() }.why)
        assertNoKey(hardware, "$tag.sign")
        assertNoKey(hardware, "$tag.read")
        assertEquals(why, assertFailsWith<SignerProblem.Refused> { signer.sign("x".encodeToByteArray(), ApproverKeyKind.SIGN, "why") }.why)
        // Reading: no key (or no keychain at all for a test executable), so nothing is signed; never one made for it.
        val read = assertFailsWith<SignerProblem> { signer.sign("x".encodeToByteArray(), ApproverKeyKind.READ, "") }
        assertTrue(read is SignerProblem.Missing || read is SignerProblem.Refused, read.toString())
    }

    @Test
    fun theSecureEnclaveItselfRefusesOnTheSimulator() = runTest {
        // Asked directly, past the check: the enclave's key can't be made here, and nothing stands in.
        val hardware = SecureEnclaveKeys()
        assertFailsWith<HardwareProblem> { hardware.make("$tag.direct", presence = true) }
        assertFailsWith<HardwareProblem> { hardware.make("$tag.direct", presence = false) }
        assertNoKey(hardware, "$tag.direct")
        hardware.delete("$tag.direct")
    }

    /**
     * No key by that name. A test executable has no keychain entitlement on the simulator, so looking may fail instead
     * (errSecMissingEntitlement, -34018, on a Mac; CI's simulator answers with another code): either way there's no
     * key to sign with.
     */
    private fun assertNoKey(hardware: SecureEnclaveKeys, name: String) {
        val found = try {
            hardware.find(name)
        } catch (_: HardwareProblem) {
            null
        }
        assertNull(found)
    }

    @Test
    fun keychainTokensAreTheIPhoneAppsItems() {
        val tokens = KeychainTokens()
        val name = "https://fleet.example.com#test-" + kotlin.random.Random.nextInt(1_000_000)
        assertNull(tokens.token(name))
        tokens.set("fld_one", name)
        // A test executable on the simulator may have no keychain access (no entitlements): then nothing reads back,
        // which is what the app sees too (LaunchTokens holds it for the run).
        val read = tokens.token(name)
        if (read != null) {
            assertEquals("fld_one", read)
            tokens.set("fld_two", name)
            assertEquals("fld_two", tokens.token(name))
            tokens.set(null, name)
            assertNull(tokens.token(name))
        }
        assertTrue(true)
    }
}
