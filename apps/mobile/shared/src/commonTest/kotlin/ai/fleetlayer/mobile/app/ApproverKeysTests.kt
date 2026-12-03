package ai.fleetlayer.mobile.app

import kotlin.test.Test
import kotlin.test.assertContentEquals
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith
import kotlin.test.assertTrue
import kotlinx.coroutines.test.runTest

/**
 * Secure hardware as a test needs it: keys by name, what it says about each, and every signature asked of it. By
 * default it holds keys as a phone's does (in hardware, the approving one behind the person's face or finger).
 */
internal class FakeHardware : ApproverHardware {
    class Kept(val presence: Boolean, var inHardware: Boolean = true, var presenceEveryUse: Boolean = presence)

    val keys = LinkedHashMap<String, Kept>()

    /** Why it can't approve, when set. */
    var missing: String? = null

    /** What making a key throws, when set. */
    var failing: String? = null

    /** How the prompt goes: null, it's answered. */
    var prompt: HardwareSigned? = null

    /** Each signature asked for: the key's name and the prompt shown (null: none). */
    val signed = mutableListOf<Pair<String, String?>>()

    override fun unavailable(): String? = missing

    override suspend fun make(name: String, presence: Boolean) {
        failing?.let { throw HardwareProblem(it) }
        keys[name] = Kept(presence)
    }

    override fun find(name: String): HeldKey? {
        val kept = keys[name] ?: return null
        val public = byteArrayOf(4) + name.encodeToByteArray().copyOf(64)
        return HeldKey(name, public, inHardware = kept.inHardware, presenceEveryUse = kept.presenceEveryUse)
    }

    override suspend fun sign(key: HeldKey, bytes: ByteArray, prompt: String?): HardwareSigned {
        signed += key.name to prompt
        if (prompt != null) this.prompt?.let { return it }
        return HardwareSigned.Signature("${key.name}:".encodeToByteArray() + bytes)
    }

    override fun delete(name: String) {
        keys.remove(name)
    }
}

/** The approver keys' rules, kept above the hardware: the same for the Secure Enclave and the Android Keystore. */
class ApproverKeysTests {
    private val hardware = FakeHardware()
    private val signer = HardwareSigner(hardware, "ai.fleetlayer.approver")
    private val bytes = "fleetlayer approval decision v2\n".encodeToByteArray()

    @Test
    fun keysAreNamedAsTheIPhoneAppTaggedThem() {
        assertEquals("ai.fleetlayer.approver", approverTag(Account(id = "", address = "https://fleet.example.com", handle = "sam")))
        assertEquals("ai.fleetlayer.approver.work", approverTag(Account(id = "work", address = "https://work.example.com", handle = "sam")))
    }

    @Test
    fun bothKeysAreMadeInTheHardwareTheApprovingOneBehindThePerson() = runTest {
        hardware.keys["ai.fleetlayer.approver.sign"] = FakeHardware.Kept(presence = false)
        val made = signer.make()
        assertEquals(listOf("ai.fleetlayer.approver.sign", "ai.fleetlayer.approver.read"), hardware.keys.keys.toList())
        assertTrue(hardware.keys.getValue("ai.fleetlayer.approver.sign").presence, "made afresh, behind the person")
        assertEquals(false, hardware.keys.getValue("ai.fleetlayer.approver.read").presence)
        assertContentEquals(hardware.find("ai.fleetlayer.approver.sign")!!.publicKey, made.sign)
        assertContentEquals(hardware.find("ai.fleetlayer.approver.read")!!.publicKey, made.read)
    }

    @Test
    fun noSecureHardwareRefusesWithItsReasonAndMakesNothing() = runTest {
        hardware.missing = "A simulator has no Secure Enclave, so it can't approve. Use a phone."
        val refused = assertFailsWith<SignerProblem.Refused> { signer.make() }
        assertEquals("A simulator has no Secure Enclave, so it can't approve. Use a phone.", refused.why)
        assertTrue(hardware.keys.isEmpty())

        hardware.missing = null
        hardware.failing = "This phone couldn't make its key in its Secure Enclave, so it can't approve."
        assertEquals(hardware.failing, assertFailsWith<SignerProblem.Refused> { signer.make() }.why)
        assertTrue(hardware.keys.isEmpty(), "nothing made elsewhere instead")
    }

    @Test
    fun aPairTheHardwareDoesntVouchForIsRemovedAndRefused() = runTest {
        val skipping = object : ApproverHardware by hardware {
            override fun find(name: String): HeldKey? = hardware.find(name)?.let { HeldKey(it.name, it.publicKey, it.inHardware, presenceEveryUse = false) }
        }
        val refused = assertFailsWith<SignerProblem.Refused> { HardwareSigner(skipping, "ai.fleetlayer.approver").make() }
        assertEquals(HardwareSigner.NO_PRESENCE, refused.why)
        assertTrue(hardware.keys.isEmpty())

        val outside = object : ApproverHardware by hardware {
            override fun find(name: String): HeldKey? = hardware.find(name)?.let { HeldKey(it.name, it.publicKey, inHardware = false, it.presenceEveryUse) }
        }
        assertEquals(HardwareSigner.NOT_IN_HARDWARE, assertFailsWith<SignerProblem.Refused> { HardwareSigner(outside, "ai.fleetlayer.approver").make() }.why)
        assertTrue(hardware.keys.isEmpty())
    }

    @Test
    fun approvingSignsWithTheApprovingKeyThroughThePromptAndReadingWithNone() = runTest {
        signer.make()
        val approved = signer.sign(bytes, ApproverKeyKind.SIGN, "deploy wants: run deploy.sh")
        assertContentEquals("ai.fleetlayer.approver.sign:".encodeToByteArray() + bytes, approved)
        signer.sign(bytes, ApproverKeyKind.READ, "")
        assertEquals(
            listOf("ai.fleetlayer.approver.sign" to "deploy wants: run deploy.sh", "ai.fleetlayer.approver.read" to null),
            hardware.signed,
        )
    }

    @Test
    fun aCancelledPromptSignsNothing() = runTest {
        signer.make()
        hardware.prompt = HardwareSigned.Cancelled
        assertFailsWith<SignerProblem.Cancelled> { signer.sign(bytes, ApproverKeyKind.SIGN, "why") }
        hardware.prompt = HardwareSigned.Failed("Face ID didn't recognise you, so nothing was approved.")
        assertEquals("Face ID didn't recognise you, so nothing was approved.", assertFailsWith<SignerProblem.Refused> { signer.sign(bytes, ApproverKeyKind.SIGN, "why") }.why)
        hardware.prompt = HardwareSigned.Gone
        assertFailsWith<SignerProblem.Missing> { signer.sign(bytes, ApproverKeyKind.SIGN, "why") }
    }

    /** The rule: approving never signs with a key or context that skips the person, and never falls back. */
    @Test
    fun approvingNeverFallsBackToAnotherKey() = runTest {
        signer.make()
        // The approving key gone (its face or fingers changed): missing, and the reading key isn't used instead.
        hardware.keys.remove("ai.fleetlayer.approver.sign")
        assertFailsWith<SignerProblem.Missing> { signer.sign(bytes, ApproverKeyKind.SIGN, "why") }
        assertTrue(hardware.signed.isEmpty(), hardware.signed.toString())
        assertTrue("ai.fleetlayer.approver.sign" !in hardware.keys, "and none is made in its place")

        // An approving key that would sign without the person: refused, never signed with.
        signer.make()
        hardware.keys.getValue("ai.fleetlayer.approver.sign").presenceEveryUse = false
        assertEquals(HardwareSigner.NO_PRESENCE, assertFailsWith<SignerProblem.Refused> { signer.sign(bytes, ApproverKeyKind.SIGN, "why") }.why)
        // One outside the secure hardware: the same.
        hardware.keys.getValue("ai.fleetlayer.approver.sign").presenceEveryUse = true
        hardware.keys.getValue("ai.fleetlayer.approver.sign").inHardware = false
        assertEquals(HardwareSigner.NOT_IN_HARDWARE, assertFailsWith<SignerProblem.Refused> { signer.sign(bytes, ApproverKeyKind.SIGN, "why") }.why)
        assertTrue(hardware.signed.isEmpty(), hardware.signed.toString())

        // No face or fingerprint set up any more: refused before any key is looked at.
        hardware.keys.getValue("ai.fleetlayer.approver.sign").inHardware = true
        hardware.missing = "Set up Face ID or Touch ID on this phone first: approving needs it."
        assertEquals(hardware.missing, assertFailsWith<SignerProblem.Refused> { signer.sign(bytes, ApproverKeyKind.SIGN, "why") }.why)
        assertTrue(hardware.signed.isEmpty())
        // Reads and refusals still sign with the reading key, which asks nothing.
        signer.sign(bytes, ApproverKeyKind.READ, "")
        assertEquals(listOf<Pair<String, String?>>("ai.fleetlayer.approver.read" to null), hardware.signed)
    }

    @Test
    fun aReadingKeyOutsideTheHardwareIsRefused() = runTest {
        signer.make()
        hardware.keys.getValue("ai.fleetlayer.approver.read").inHardware = false
        assertEquals(HardwareSigner.NOT_IN_HARDWARE, assertFailsWith<SignerProblem.Refused> { signer.sign(bytes, ApproverKeyKind.READ, "") }.why)
        hardware.keys.clear()
        assertFailsWith<SignerProblem.Missing> { signer.sign(bytes, ApproverKeyKind.READ, "") }
    }

    @Test
    fun removingTakesBothKeys() = runTest {
        signer.make()
        HardwareSigner(hardware, "ai.fleetlayer.approver.work").make()
        signer.remove()
        assertEquals(listOf("ai.fleetlayer.approver.work.sign", "ai.fleetlayer.approver.work.read"), hardware.keys.keys.toList())
    }

    @Test
    fun aPhoneWithNowhereToKeepKeysRefusesEverything() = runTest {
        val none = RefusingSigner("This phone has nowhere safe to keep a key that approves.")
        assertFailsWith<SignerProblem.Refused> { none.make() }
        assertFailsWith<SignerProblem.Refused> { none.sign(bytes, ApproverKeyKind.SIGN, "why") }
        assertFailsWith<SignerProblem.Refused> { none.sign(bytes, ApproverKeyKind.READ, "") }
    }
}
