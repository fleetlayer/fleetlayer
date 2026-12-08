package ai.fleetlayer.mobile.core

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertIs
import kotlin.test.assertTrue
import kotlinx.coroutines.test.runTest
import kotlinx.serialization.json.jsonPrimitive

/**
 * sc-10755: N's whole run over the relay against a plane and an E played here (E is the vectors' existing device, the
 * plane relays and keeps the chain), as the command line's join would meet them.
 */
class EnrolJoinTests {
    private val v = EnrolVectors()
    private val crypto = v.crypto
    private val person = v.person
    private val now = v.now
    private val newDevice = v.newDevice
    private val plane = v.plane
    private val root = v.root

    /** The fleet, with N's sign-in checked: signed with the new key, over the device's own pins. */
    private fun fleet(mismatch: Boolean = false, eAdds: Boolean = true) = PlayedFleet(v, mismatch, eAdds) { o ->
        val bytes = DeviceChain.loginBytes(plane, root, o.getValue("chain").jsonPrimitive.content, newDevice.key.kid, "ch1", newDevice.label)
        assertEquals(PlaneRoot.base64url(crypto.ed25519Sign(v.newSeed, bytes)), o.getValue("sig").jsonPrimitive.content, "signed in with the new key, over the device's own pins")
    }

    private fun run(p: PlayedFleet) = EnrolJoinRun(
        p, plane, root, v.roots, newDevice, { crypto.ed25519Sign(v.newSeed, it) }, null, crypto, { now }, retryEvery = 1,
    )

    @Test
    fun aPhoneJoinsAndChecksTheChainItself() = runTest {
        val p = fleet()
        val person = PlayedPerson(p)
        val out = run(p).run("abcde-fghij", person)
        val joined = assertIs<JoinOutcome.Joined>(out)
        assertEquals(this@EnrolJoinTests.person to "lee", person.asked)
        assertEquals("fld_new", joined.token)
        assertTrue(joined.joined.state.device(newDevice.key.kid) != null)
        assertTrue("fld_new" !in out.toString(), "the token isn't logged")
    }

    @Test
    fun noJoinSendsNothing() = runTest {
        val p = fleet()
        val out = run(p).run("abcde-fghij", PlayedPerson(p, says = false))
        assertIs<JoinOutcome.NotJoined>(out)
        assertTrue(p.calls.none { it.endsWith("/messages") && it.startsWith("POST") })
        assertTrue("DELETE v1/chains/enrolments/e1" in p.calls)
    }

    @Test
    fun aMismatchOnEEndsItWithOurWords() = runTest {
        val p = fleet(mismatch = true)
        val out = assertIs<JoinOutcome.NotJoined>(run(p).run("abcde-fghij", PlayedPerson(p)))
        assertTrue(out.words.startsWith("Stopped."), out.words)
        assertTrue("DELETE v1/chains/enrolments/e1" in p.calls)
    }

    @Test
    fun aRelayThatSaysJoinedDoesntDecideIt() = runTest {
        val p = fleet(eAdds = false)
        val out = assertIs<JoinOutcome.NotJoined>(run(p).run("abcde-fghij", PlayedPerson(p)))
        assertEquals(false, out.keep, out.words)
    }

    @Test
    fun aCodeThatIsntOneSendsNothing() = runTest {
        val p = fleet()
        assertIs<JoinOutcome.NotJoined>(run(p).run("nope", PlayedPerson(p)))
        assertTrue(p.calls.isEmpty())
    }

    @Test
    fun aRefusedJoinIsOurWords() = runTest {
        val refusing = object : Transport {
            override suspend fun send(request: APIRequest) = TransportResponse(409, "someone else used this code".encodeToByteArray())
        }
        val out = EnrolJoinRun(refusing, plane, root, v.roots, newDevice, { null }, null, crypto, { now }).run("abcde-fghij", PlayedPerson(fleet()))
        assertTrue(assertIs<JoinOutcome.NotJoined>(out).words.startsWith("Someone else used this code"))
    }

    @Test
    fun knownEndingsAreOurOwnWords() {
        assertTrue(EnrolJoinRun.cancelWords("m.mismatched_sas", "anything").startsWith("The numbers didn't match"))
        assertEquals("Stopped: the person said no", EnrolJoinRun.cancelWords("x.custom", "the person said no"))
        assertEquals("Stopped. Nothing was added. Start again.", EnrolJoinRun.cancelWords("x.custom", "hidden​text"))
    }
}
