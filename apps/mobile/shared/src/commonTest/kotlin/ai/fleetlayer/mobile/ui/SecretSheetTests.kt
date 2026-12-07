package ai.fleetlayer.mobile.ui

import kotlin.test.Test
import kotlin.test.assertEquals

/** What the Send a secret sheet says when it's done (sc-10610): where it went, or that it wasn't sent and why. */
class SecretSheetTests {
    @Test
    fun aSentSecretSaysWhereItWent() {
        assertEquals("Sent to server, and planning was told.", sentWords("server", "planning", told = true))
        assertEquals("Sent to server, and the session was told.", sentWords("server", null, told = true))
        assertEquals("Sent to server.", sentWords("server", "planning", told = false))
    }

    @Test
    fun aRefusalSaysItWasntSentThenWhy() {
        assertEquals(
            "Not sent: the sign-in service doesn't know this phone's approver key. Set approvals up again in Settings.",
            notSent("The sign-in service doesn't know this phone's approver key. Set approvals up again in Settings."),
        )
        assertEquals("Not sent: server's keys at the sign-in service aren't signed by its key.", notSent("server's keys at the sign-in service aren't signed by its key."))
        assertEquals("Not sent: Face ID didn't match.", notSent("Face ID didn't match"))
        assertEquals("Not sent: SAML refused it.", notSent("SAML refused it."))
        assertEquals("Not sent. Try again.", notSent("  "))
        assertEquals("Not sent. Try again.", notSent(null))
    }
}
