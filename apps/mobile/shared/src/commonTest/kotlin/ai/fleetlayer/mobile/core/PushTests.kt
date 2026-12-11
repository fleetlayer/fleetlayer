package ai.fleetlayer.mobile.core

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNull
import kotlin.test.assertTrue
import kotlinx.coroutines.test.runTest

/** A platform with a push token, whose recipient is the seed's first byte (the real one is X-Wing's). */
private class FakePlatform(var token: String? = "aa".repeat(32), override val badges: Boolean = false) : PushPlatform {
    val kept = mutableMapOf<String, PushRegistration>()
    override val app = "ai.example.app"
    override val platform = "apns"
    override suspend fun token() = token
    override fun newSeed() = ByteArray(32) { 7 }
    override fun recipient(seed: ByteArray) = "age1pq1seed${seed[0]}"
    override fun load(fleet: String) = kept[fleet]
    override fun save(fleet: String, registration: PushRegistration?) {
        if (registration == null) kept.remove(fleet) else kept[fleet] = registration
    }
}

/** A relay and a control plane, each answering from a function; every request is written down with its key. */
private class World {
    val asked = mutableListOf<String>()
    var relayAnswer: (APIRequest) -> Pair<Int, String> = { r ->
        when (r.method) {
            "POST" -> 201 to """{"handle":"ph_one","key":"k1"}"""
            else -> 200 to "{}"
        }
    }

    fun relay(address: String, key: String?) = Client(Scripted { r -> asked += "${r.method} $address/${r.path} key=$key"; relayAnswer(r) })

    val plane = Client(Scripted { r -> asked += "${r.method} plane/${r.path} ${body(r)}"; 200 to "{}" })
}

class PushTests {
    private val offer = PushOffer(relays = listOf("https://push.example.com"), on = false)

    @Test
    fun aFleetThatOffersPushGetsARegistrationAndItsHandleAndRecipient() = runTest {
        val p = FakePlatform()
        val w = World()
        refreshPush("fleet", offer, p, w.plane, w::relay)
        assertEquals(
            listOf(
                "POST https://push.example.com/v1/devices key=null",
                """PUT plane/v1/me/push {"handle":"ph_one","recipient":"age1pq1seed7","relay":"https://push.example.com"}""",
            ),
            w.asked,
        )
        val kept = p.kept.getValue("fleet")
        assertEquals(listOf("ph_one", "k1", true), listOf(kept.handle, kept.key, kept.given))

        // Nothing changed and the control plane has it: nothing is sent.
        w.asked.clear()
        refreshPush("fleet", offer.copy(on = true), p, w.plane, w::relay)
        assertEquals(emptyList(), w.asked)
    }

    @Test
    fun aPhoneThatOpensBadgeUpdatesSaysSoAndAnUpgradedOneSaysItOnce() = runTest {
        val w = World()
        val p = FakePlatform(badges = true)
        refreshPush("fleet", offer, p, w.plane, w::relay)
        assertEquals(
            """PUT plane/v1/me/push {"badge":true,"handle":"ph_one","recipient":"age1pq1seed7","relay":"https://push.example.com"}""",
            w.asked.last(),
        )
        assertTrue(p.kept.getValue("fleet").badges)

        // Given before this app opened badge updates: given again, once.
        p.kept["fleet"] = p.kept.getValue("fleet").copy(badges = false)
        w.asked.clear()
        refreshPush("fleet", offer.copy(on = true), p, w.plane, w::relay)
        assertTrue(w.asked.single().startsWith("""PUT plane/v1/me/push {"badge":true"""), "${w.asked}")
        w.asked.clear()
        refreshPush("fleet", offer.copy(on = true), p, w.plane, w::relay)
        assertEquals(emptyList(), w.asked)

        // Kept across a restart.
        assertTrue(PushRegistration.read(p.kept.getValue("fleet").toJson().toString())!!.badges)
    }

    @Test
    fun aNewSystemTokenGoesToTheRelayWithTheKey() = runTest {
        val p = FakePlatform()
        val w = World()
        refreshPush("fleet", offer, p, w.plane, w::relay)
        w.asked.clear()
        p.token = "bb".repeat(32)
        refreshPush("fleet", offer.copy(on = true), p, w.plane, w::relay)
        assertEquals(listOf("PUT https://push.example.com/v1/devices/ph_one key=k1"), w.asked)
        assertEquals("bb".repeat(32), p.kept.getValue("fleet").token)
    }

    @Test
    fun aRelayThatForgotThePhoneGetsAFreshRegistration() = runTest {
        val p = FakePlatform()
        val w = World()
        refreshPush("fleet", offer, p, w.plane, w::relay)
        p.token = "cc".repeat(32)
        w.relayAnswer = { r -> if (r.method == "PUT") 404 to """{"error":"not_found"}""" else 201 to """{"handle":"ph_two","key":"k2"}""" }
        w.asked.clear()
        refreshPush("fleet", offer.copy(on = true), p, w.plane, w::relay)
        assertEquals("ph_two", p.kept.getValue("fleet").handle)
        assertTrue(w.asked.last().startsWith("PUT plane/v1/me/push"), "${w.asked}")
    }

    @Test
    fun aFleetThatStopsOfferingItsRelayHasTheRegistrationTakenAway() = runTest {
        val p = FakePlatform()
        val w = World()
        refreshPush("fleet", offer, p, w.plane, w::relay)
        w.asked.clear()
        refreshPush("fleet", PushOffer(relays = emptyList(), on = true), p, w.plane, w::relay)
        assertEquals(listOf("DELETE https://push.example.com/v1/devices/ph_one key=k1"), w.asked)
        assertNull(p.kept["fleet"])
    }

    @Test
    fun noTokenNoRegistration() = runTest {
        val p = FakePlatform(token = null)
        val w = World()
        refreshPush("fleet", offer, p, w.plane, w::relay)
        assertEquals(emptyList(), w.asked)
    }

    @Test
    fun aRegistrationKeptReadsBack() {
        val r = PushRegistration("https://push.example.com", "ph_one", "k1", "aa", "apns", "BwcH", given = true)
        assertEquals(r, PushRegistration.read(r.toJson().toString()))
        assertEquals(PushOffer(listOf("https://push.example.com"), true), readJson("""{"relays":["https://push.example.com"],"on":true}""") { PushOffer.fromJson(it) })
    }
}
