package ai.fleetlayer.mobile.app

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNull
import kotlin.test.assertTrue

class AgePqSealingKeyTests {
    @Test
    fun theKeyIsMadeOnceKeptAndTheSameAfterARestart() {
        var kept: ByteArray? = null
        var keeps = 0
        val first = AgePqSealingKey({ kept }, { kept = it; keeps++; true })
        val recipient = first.recipient()!!
        assertTrue(recipient.startsWith("age1pq1"))
        assertEquals(recipient, first.recipient())
        assertEquals(1, keeps)
        // The app started again: the same key, read back.
        assertEquals(recipient, AgePqSealingKey({ kept }, { error("not made again") }).recipient())
        assertNull(first.open("not an age file".encodeToByteArray()))
    }

    @Test
    fun aKeyThatCantBeKeptIsNotUsed() {
        val key = AgePqSealingKey({ null }, { false })
        assertNull(key.recipient())
        assertNull(key.open(ByteArray(0)))
    }
}
