package ai.fleetlayer.mobile.core

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue

/**
 * A key log binding's bytes and who vouches (sc-12411): the vector `fleetlayer_plane::key_log`'s
 * `the_signed_bytes_match_the_phone_apps` pins on the Rust side. Change them together.
 */
class KeyLogTests {
    private val crypto = BouncyCastlePlaneRootCrypto
    private val key = "fleetlayer-keys-v2/0123456789abcdef+1a2b3c4d+AbCdEfGhIjKlMnOpQrStUvWxYz0123456789+/AbCdEfG="

    private fun seed(n: Int) = ByteArray(32) { n.toByte() }
    private fun ed(n: Int) = PlaneRootAdmin.of(PlaneRootAlg.EdDSA, crypto.ed25519Public(seed(n)))
    private fun state(vararg admins: PlaneRootAdmin) =
        PlaneRootState("fr_x", "fp_x", 2, "h", 0, "r", admins.toList(), recovered = false)
    private fun binding(n: Int, root: String = "fr_x", key: String = this.key, at: Long = 100) =
        KeyLog.json(root, key, ed(n), at, crypto.ed25519Sign(seed(n), KeyLog.bytes(root, key, ed(n), at)))

    @Test
    fun theSignedBytesMatchRusts() {
        val signer = PlaneRootAdmin("gr2q7gf5lh6pzfdn", PlaneRootAlg.EdDSA, "iojj3XQJ8ZX9UtstPLpdcspnCb8dlBIb83SIAbQPb1w")
        assertEquals(
            "666c6565746c61796572206b6579206c6f672076310a726f6f742032393a66725f6b7863716a686c336c756336787a74726b6a79756632687675680a6b65792039313a666c6565746c617965722d6b6579732d76322f303132333435363738396162636465662b31613262336334642b4162436445664768496a4b6c4d6e4f705172537455765778597a303132333435363738392b2f416243644566473d0a7369676e65722036363a67723271376766356c6836707a66646e20456444534120696f6a6a3358514a385a583955747374504c70646373706e436238646c42496238335349416251506231770a61742031303a313736353030303030300a",
            PlaneRoot.hex(KeyLog.bytes("fr_kxcqjhl3luc6xztrkjyuf2hvuh", key, signer, 1_765_000_000)),
        )
    }

    @Test
    fun aBindingCountsOnlyFromAnAdminNowForTheKeyServed() {
        val s = state(ed(1))
        assertTrue(KeyLog.vouched(key, listOf(binding(1)), s, crypto))
        // Its signer no longer an admin, another root, another key, a forged signature
        assertFalse(KeyLog.vouched(key, listOf(binding(1)), state(ed(2)), crypto))
        assertFalse(KeyLog.vouched(key, listOf(binding(1, root = "fr_y")), s, crypto))
        assertFalse(KeyLog.vouched(key.replace("1a2b", "2b1a"), listOf(binding(1)), s, crypto))
        val forged = KeyLog.json("fr_x", key, ed(1), 100, crypto.ed25519Sign(seed(2), KeyLog.bytes("fr_x", key, ed(1), 100)))
        assertFalse(KeyLog.vouched(key, listOf(forged), s, crypto))
        // Something that isn't a binding is skipped, not a failure
        assertTrue(KeyLog.vouched(key, listOf(kotlinx.serialization.json.JsonObject(emptyMap()), binding(1)), s, crypto))
    }

    @Test
    fun theUnkeyedKeyAndOddKeysAreRefused() {
        assertNotNull(KeyLog.refusal(KeyLog.UNKEYED_KEY))
        assertNotNull(KeyLog.refusal("two words"))
        assertNotNull(KeyLog.refusal(""))
        assertNull(KeyLog.refusal(key))
        assertFalse(KeyLog.vouched(KeyLog.UNKEYED_KEY, listOf(binding(1, key = KeyLog.UNKEYED_KEY)), state(ed(1)), crypto))
    }
}
