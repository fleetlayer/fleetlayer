package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.EnrolVectors
import ai.fleetlayer.mobile.core.PlaneRootProblem
import ai.fleetlayer.mobile.core.PlayedFleet
import ai.fleetlayer.mobile.core.PlayedPerson
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertIs
import kotlin.test.assertNull
import kotlin.test.assertTrue
import kotlinx.coroutines.test.runTest

/** The plane's root as its address serves it: the vectors' root, pinned only when the join says so. */
internal class VectorRoots(private val v: EnrolVectors, var problem: String? = null, var pinRefused: Boolean = false) : JoinRoots {
    var pinned: ServedRoot? = null

    override suspend fun served(): ServedRoot {
        problem?.let { throw PlaneRootProblem(it) }
        return ServedRoot(v.plane, v.roots.last(), v.roots)
    }

    override fun pinJoined(served: ServedRoot) {
        if (pinRefused) throw PlaneRootProblem("This fleet's address showed plane fp_other before.")
        pinned = served
    }
}

/**
 * sc-10755, with hosted audit's conditions for the root: held unconfirmed until the join proves it, pinned only then,
 * and on any failure the new keys go and nothing about the root is kept.
 */
class ChainJoinTests {
    private val v = EnrolVectors()
    private val hardware = SoftHardware(presenceOnly = false)

    private fun join(fleet: PlayedFleet, roots: VectorRoots) = ChainJoin(fleet, roots, hardware, v.crypto, { v.now }, retryEvery = 1)

    @Test
    fun aPhoneJoinsAndOnlyThenPinsTheRoot() = runTest {
        val fleet = PlayedFleet(v)
        val roots = VectorRoots(v)
        val out = assertIs<JoinResult.Joined>(join(fleet, roots).run("ABCDE-FGHIJ", "Lee’s iPhone", PlayedPerson(fleet) { assertNull(roots.pinned, "nothing is pinned before the join") }))
        assertEquals(v.root, roots.pinned?.state?.root)
        assertEquals("fld_new", out.token)
        assertEquals(v.plane, out.record.plane)
        assertEquals(v.root, out.record.root)
        assertEquals("d_new", out.record.device)
        assertEquals(fleet.links.last().link.chain, out.record.chain)
        val device = ChainKeys(hardware, v.plane).device("Lee’s iPhone")!!
        assertEquals(device.key.kid, out.record.kid)
        assertEquals(out.record, ChainRecord.parse(out.record.toJson().toString()))
        assertTrue("fld_new" !in out.toString(), "the token isn't logged")
        assertEquals(listOf("Add this phone to your chain", null, null), hardware.prompts, "one face check: the login key proves itself and signs in without one")
    }

    @Test
    fun aFailedJoinKeepsNoKeysAndPinsNothing() = runTest {
        for (fleet in listOf(PlayedFleet(v, mismatch = true), PlayedFleet(v, eAdds = false))) {
            val roots = VectorRoots(v)
            assertIs<JoinResult.NotJoined>(join(fleet, roots).run("ABCDE-FGHIJ", "phone", PlayedPerson(fleet)))
            assertNull(roots.pinned)
            assertEquals(emptySet(), hardware.keys.keys)
        }
        val fleet = PlayedFleet(v)
        val roots = VectorRoots(v)
        assertIs<JoinResult.NotJoined>(join(fleet, roots).run("ABCDE-FGHIJ", "phone", PlayedPerson(fleet, says = false)))
        assertNull(roots.pinned)
        assertEquals(emptySet(), hardware.keys.keys)
    }

    @Test
    fun aJoinOnAPlaneInUseTouchesNoKeys() = runTest {
        val first = PlayedFleet(v)
        val joined = assertIs<JoinResult.Joined>(join(first, VectorRoots(v)).run("ABCDE-FGHIJ", "phone", PlayedPerson(first)))
        val kept = hardware.keys.toMap()
        val second = PlayedFleet(v, mismatch = true)
        val roots = VectorRoots(v)
        val out = assertIs<JoinResult.NotJoined>(join(second, roots).run("ABCDE-FGHIJ", "phone", PlayedPerson(second)) { it == v.plane })
        assertEquals(ALREADY_JOINED, out.words)
        assertEquals(kept, hardware.keys.toMap(), "the working keys are untouched")
        assertEquals(joined.record.kid, ChainKeys(hardware, v.plane).device("phone")?.key?.kid)
        assertNull(roots.pinned)
    }

    @Test
    fun aCancelledFaceCheckKeepsNothing() = runTest {
        val fleet = PlayedFleet(v)
        val roots = VectorRoots(v)
        hardware.answer = HardwareSigned.Cancelled
        assertIs<JoinResult.NotJoined>(join(fleet, roots).run("ABCDE-FGHIJ", "phone", PlayedPerson(fleet)))
        assertNull(roots.pinned)
        assertEquals(emptySet(), hardware.keys.keys)
    }

    @Test
    fun aRootThatDoesntCheckOutMakesNoKeys() = runTest {
        val fleet = PlayedFleet(v)
        val out = assertIs<JoinResult.NotJoined>(join(fleet, VectorRoots(v, problem = "this root is fr_x, and fr_y is pinned")).run("ABCDE-FGHIJ", "phone", PlayedPerson(fleet)))
        assertEquals("this root is fr_x, and fr_y is pinned", out.words)
        assertTrue(fleet.calls.isEmpty(), "nothing was sent")
        assertEquals(emptySet(), hardware.keys.keys)
    }

    @Test
    fun aPinRefusedAtTheEndStillKeepsNothing() = runTest {
        val fleet = PlayedFleet(v)
        val roots = VectorRoots(v, pinRefused = true)
        val out = assertIs<JoinResult.NotJoined>(join(fleet, roots).run("ABCDE-FGHIJ", "phone", PlayedPerson(fleet)))
        assertTrue("fp_other" in out.words)
        assertEquals(emptySet(), hardware.keys.keys)
    }

    @Test
    fun aRootOtherThanTheOneTheOtherDeviceTrustsEndsAtItsLink() = runTest {
        // A plane serving another root, validly signed by keys it holds: only the other device's link can tell, and
        // it names its own root, so nothing is signed, kept or pinned.
        val fleet = PlayedFleet(v)
        val other = object : JoinRoots {
            var pinned = false

            override suspend fun served(): ServedRoot = ServedRoot(v.plane, v.roots.last().copy(root = "fr_bbbbbbbbbbbbbbbbbbbbbbbbbb"), v.roots)

            override fun pinJoined(served: ServedRoot) {
                pinned = true
            }
        }
        val out = ChainJoin(fleet, other, hardware, v.crypto, { v.now }, retryEvery = 1).run("ABCDE-FGHIJ", "phone", PlayedPerson(fleet))
        assertIs<JoinResult.NotJoined>(out)
        assertTrue(!other.pinned)
        assertEquals(emptySet(), hardware.keys.keys)
        assertTrue(fleet.calls.none { it == "POST v1/chains/verify" }, "it never signs in")
    }
}
