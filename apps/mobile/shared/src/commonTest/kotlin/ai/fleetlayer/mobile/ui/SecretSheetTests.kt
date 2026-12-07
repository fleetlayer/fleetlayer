package ai.fleetlayer.mobile.ui

import kotlin.test.Test
import kotlin.test.assertEquals

/** What the Send a secret sheet says when it's refused (sc-10610): that it wasn't sent, and why. */
class SecretSheetTests {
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
