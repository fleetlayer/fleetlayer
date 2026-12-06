package ai.fleetlayer.mobile.app

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNull
import kotlin.test.assertTrue

/** Links that open the app on a fleet (sc-10202): only a fleet's https address gets through. */
class ConnectLinkTests {
    @Test
    fun aFleetsAddressIsReadFromTheLink() {
        assertEquals("https://fleet.example.com", ConnectLink.fleet("ai.fleetlayer.mobile:/connect?fleet=https%3A%2F%2Ffleet.example.com"))
        assertEquals("https://fleet.example.com", ConnectLink.fleet("ai.fleetlayer.mobile://connect?fleet=https://fleet.example.com/"))
        assertEquals("https://fleet.example.com:8443/plane", ConnectLink.fleet("ai.fleetlayer.mobile:/connect?x=1&fleet=https%3A%2F%2FFleet.Example.com%3A8443%2Fplane"))
    }

    @Test
    fun onlyHttpsGetsThrough() {
        for (fleet in listOf(
            "http%3A%2F%2Ffleet.example.com",
            "javascript%3Aalert(1)",
            "fleet.example.com",
            "https%3A%2F%2Fuser%40evil.example.com",
            "https%3A%2F%2Ffleet.example.com%3Fnext%3Devil",
            "https%3A%2F%2Ffleet.example.com%23x",
            "https%3A%2F%2Ffleet.example.com%3A99999",
            "https%3A%2F%2Ffleet.example.com%3A",
            "https%3A%2F%2Ffl%20eet.example.com",
            "https%3A%2F%2F",
            "https%3A%2F%2F-bad.example.com",
            "https%3A%2F%2Ffleet.example.com%5C%40evil.com",
            "https%3A%2F%2Ffleet.example.com%E0%A4",
            "https%3A%2F%2Ffleet.example.com%G1",
            "https%3A%2F%2Ffleet.example.com%2",
        )) {
            assertNull(ConnectLink.fleet("ai.fleetlayer.mobile:/connect?fleet=$fleet"), fleet)
        }
        assertNull(ConnectLink.fleet("ai.fleetlayer.mobile:/connect"))
        assertNull(ConnectLink.fleet("ai.fleetlayer.mobile:/connect?fleet="))
    }

    @Test
    fun localhostOnlyInDebugBuilds() {
        val link = "ai.fleetlayer.mobile:/connect?fleet=http%3A%2F%2Flocalhost%3A7080"
        assertNull(ConnectLink.fleet(link))
        assertEquals("http://localhost:7080", ConnectLink.fleet(link, local = true))
        assertNull(ConnectLink.fleet("ai.fleetlayer.mobile:/connect?fleet=http%3A%2F%2Ffleet.example.com", local = true))
    }

    @Test
    fun theSignInSheetsAnswersAreNotConnectLinks() {
        assertTrue(ConnectLink.isConnect("ai.fleetlayer.mobile:/connect?fleet=x"))
        assertFalse(ConnectLink.isConnect("ai.fleetlayer.mobile:/signin?code=c1&state=s"))
        assertFalse(ConnectLink.isConnect("ai.fleetlayer.mobile:/stepup"))
        assertFalse(ConnectLink.isConnect("https://fleet.example.com/connect?fleet=x"))
        assertNull(ConnectLink.fleet("other.app:/connect?fleet=https%3A%2F%2Ffleet.example.com"))
        assertNull(ConnectLink.fleet("ai.fleetlayer.mobile:/connected?fleet=https%3A%2F%2Ffleet.example.com"))
    }

    @Test
    fun aLinkThatArrivesBeforeTheAppListensWaits() {
        val heard = mutableListOf<String>()
        Links.arrived("ai.fleetlayer.mobile:/connect?fleet=a")
        Links.listen { heard += it }
        Links.arrived("ai.fleetlayer.mobile:/connect?fleet=b")
        assertEquals(listOf("ai.fleetlayer.mobile:/connect?fleet=a", "ai.fleetlayer.mobile:/connect?fleet=b"), heard)
    }
}
