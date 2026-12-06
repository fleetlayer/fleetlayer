package ai.fleetlayer.mobile.app

import kotlin.test.Test
import kotlin.test.assertContentEquals
import kotlin.test.assertEquals
import kotlin.test.assertNotEquals
import kotlin.test.assertNotNull
import kotlin.test.assertNull

/**
 * The iPhone's sealing key (sc-9683), with a stand-in for the X-Wing part (CryptoKit's, in the app): its "recipient" is
 * the seed in hex, and it "opens" a file by putting the seed's first byte in front. The seed is kept in memory here (a
 * test executable on the simulator has no Keychain); [KeychainSeed] is the phone's.
 */
class IosSealingKeyTests {
    private class Memory : SeedStore {
        var kept: ByteArray? = null
        var adds = 0

        /** Another first call keeping its own seed between this one's read and its add. */
        var before: (() -> Unit)? = null

        override fun read(): ByteArray? = kept

        override fun add(seed: ByteArray): SeedStore.Added {
            before?.invoke()?.also { before = null }
            adds++
            if (kept != null) return SeedStore.Added.TAKEN
            kept = seed
            return SeedStore.Added.KEPT
        }

        override fun delete() {
            kept = null
        }
    }

    private fun hex(b: ByteArray) = b.joinToString("") { (it.toInt() and 0xff).toString(16).padStart(2, '0') }

    private fun key(store: SeedStore) = IosSealingKey(store, recipientOf = { "r:" + hex(it) }, openWith = { seed, file -> byteArrayOf(seed[0]) + file })

    @Test
    fun theKeyIsMadeOnceAndKeptOnThisPhone() {
        val store = Memory()
        val first = key(store)
        val recipient = assertNotNull(first.recipient())
        assertEquals("r:" + hex(store.kept!!), recipient)
        assertEquals(recipient, first.recipient())
        assertEquals(1, store.adds)
        // Another run of the app reads the same key back and makes none.
        val again = key(store)
        assertEquals(recipient, again.recipient())
        assertContentEquals(byteArrayOf(store.kept!![0], 7, 8), again.open(byteArrayOf(7, 8)))
        assertEquals(1, store.adds)
        // Removed, the next one is a new key.
        again.forget()
        assertNull(store.kept)
        assertNotEquals(recipient, key(store).recipient())
    }

    @Test
    fun twoFirstUsesAtOnceEndWithTheOneKeyKept() {
        val store = Memory()
        val other = ByteArray(32) { 9 }
        store.before = { store.kept = other }
        assertEquals("r:" + hex(other), key(store).recipient())
    }

    @Test
    fun aKeyThatCantBeKeptIsntUsed() {
        val refusing = object : SeedStore {
            override fun read(): ByteArray? = null

            override fun add(seed: ByteArray) = SeedStore.Added.FAILED

            override fun delete() = Unit
        }
        val key = key(refusing)
        assertNull(key.recipient())
        assertNull(key.open(byteArrayOf(1)))
        // Nor a kept value that isn't a seed.
        assertNull(key(Memory().also { it.kept = byteArrayOf(1, 2, 3) }).recipient())
    }

    @Test
    fun withNoXWingThereIsNoKeyAndNoneIsMade() {
        // Before iOS 26 the bridge is never set.
        IosSealingBridge.recipient = null
        IosSealingBridge.open = null
        val store = Memory()
        val none = IosSealingKey(store)
        assertNull(none.recipient())
        assertNull(none.open(byteArrayOf(1)))
        assertEquals(0, store.adds)
    }
}
