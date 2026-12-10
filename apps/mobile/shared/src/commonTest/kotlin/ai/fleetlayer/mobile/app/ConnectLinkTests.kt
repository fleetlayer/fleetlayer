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

    private val code = "flp_abcdefghijklmnopqrstuvwxyz234567"

    @Test
    fun theQrCodeFromUpCarriesTheHostAndCodeInItsFragment() {
        assertEquals(
            Invite("https://laptop.tail1234.ts.net:8443", code),
            ConnectLink.read("https://fleetlayer.ai/connect#fleet=laptop.tail1234.ts.net:8443&pair=$code"),
        )
        assertEquals(Invite("https://laptop.tail1234.ts.net", code), ConnectLink.read("https://fleetlayer.ai/connect/#fleet=Laptop.tail1234.ts.net&pair=$code"))
        assertEquals(Invite("https://fleet.example.com", code), ConnectLink.read("ai.fleetlayer.mobile:/connect?fleet=https%3A%2F%2Ffleet.example.com&pair=$code"))
        assertEquals(Invite("https://fleet.example.com"), ConnectLink.read("https://fleetlayer.ai/connect#fleet=fleet.example.com"))
    }

    @Test
    fun aBareHostCarriesNothingElseAndOnlyFleetlayerAiIsRead() {
        for (fleet in listOf("https://laptop.t.ts.net", "laptop.t.ts.net/x", "user@laptop.t.ts.net", "laptop.t.ts.net%3Fx", "laptop.t.ts.net%23x", "laptop.t.ts.net%5Cx", "")) {
            assertNull(ConnectLink.read("https://fleetlayer.ai/connect#fleet=$fleet&pair=$code"), fleet)
        }
        assertNull(ConnectLink.read("https://evil.example/connect#fleet=laptop.t.ts.net&pair=$code"))
        assertNull(ConnectLink.read("https://fleetlayer.ai.evil.example/connect#fleet=laptop.t.ts.net"))
        assertNull(ConnectLink.read("https://fleetlayer.ai/connect?fleet=laptop.t.ts.net"), "the query would reach the server: refused")
    }

    @Test
    fun aRepeatedFieldOrABadCodeRefusesTheLink() {
        assertNull(ConnectLink.read("https://fleetlayer.ai/connect#fleet=a.example.com&fleet=b.example.com&pair=$code"))
        assertNull(ConnectLink.read("https://fleetlayer.ai/connect#fleet=a.example.com&pair=$code&pair=$code"))
        assertNull(ConnectLink.read("ai.fleetlayer.mobile:/connect?fleet=https%3A%2F%2Fa.example.com&fleet=https%3A%2F%2Fb.example.com"))
        for (bad in listOf("fld_abcdefghijklmnopqrstuvwxyz234567", "flp_short", "flp_ABCDEFGHIJKLMNOPQRSTUVWXYZ234567", "")) {
            assertNull(ConnectLink.read("https://fleetlayer.ai/connect#fleet=a.example.com&pair=$bad"), bad)
        }
    }

    /** A pin of the control plane's TLS key (sc-11359): 43 characters of base64url. */
    private val pin = "q1-v_Z8KdRgXh0bN3cWm4yTfLpA2sE7uJiO9xYz6Hk0"

    @Test
    fun theQrCodesPinIsReadInBothForms() {
        assertEquals(
            Invite("https://laptop.tail1234.ts.net:8443", code, pin),
            ConnectLink.read("https://fleetlayer.ai/connect#fleet=laptop.tail1234.ts.net:8443&pair=$code&pin=$pin"),
        )
        assertEquals(
            Invite("https://laptop.tail1234.ts.net:8443", code, pin),
            ConnectLink.read("ai.fleetlayer.mobile:/connect?fleet=https%3A%2F%2Flaptop.tail1234.ts.net%3A8443&pair=$code&pin=$pin"),
        )
        // Percent-encoded, as a page forwarding it may write it.
        assertEquals(pin, ConnectLink.read("ai.fleetlayer.mobile:/connect?fleet=https%3A%2F%2Fa.example.com&pin=${pin.replace("-", "%2D")}")?.pin)
        assertNull(ConnectLink.read("https://fleetlayer.ai/connect#fleet=a.example.com&pair=$code")?.pin, "no pin: as before")
    }

    @Test
    fun aBadOrRepeatedPinRefusesTheLink() {
        for (bad in listOf(pin.dropLast(1), pin + "A", pin.dropLast(1) + "+", pin.dropLast(1) + "/", pin.dropLast(1) + "=", "$pin=", "", "sha256/$pin")) {
            assertNull(ConnectLink.read("https://fleetlayer.ai/connect#fleet=a.example.com&pair=$code&pin=$bad"), bad)
            assertNull(ConnectLink.read("ai.fleetlayer.mobile:/connect?fleet=https%3A%2F%2Fa.example.com&pair=$code&pin=$bad"), bad)
        }
        assertNull(ConnectLink.read("https://fleetlayer.ai/connect#fleet=a.example.com&pair=$code&pin=$pin&pin=$pin"))
        assertNull(ConnectLink.read("ai.fleetlayer.mobile:/connect?fleet=https%3A%2F%2Fa.example.com&pin=$pin&pin=${pin.reversed()}"))
    }
}
