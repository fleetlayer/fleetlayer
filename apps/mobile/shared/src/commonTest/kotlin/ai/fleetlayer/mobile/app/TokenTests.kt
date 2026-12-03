package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.LaunchTokens
import ai.fleetlayer.mobile.demo.DemoOptions
import kotlin.test.AfterTest
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNull
import kotlin.test.assertTrue
import kotlin.uuid.ExperimentalUuidApi
import kotlin.uuid.Uuid

/** A sealer for tests: a mark, then the bytes turned over; anything without the mark doesn't open. */
private class Flipping(var broken: Boolean = false) : Sealer {
    override fun seal(plain: ByteArray): ByteArray {
        if (broken) throw IllegalStateException("the keystore is locked")
        return MARK + plain.map { (it.toInt() xor 0x5a).toByte() }
    }

    override fun open(sealed: ByteArray): ByteArray? {
        if (sealed.size < MARK.size || !sealed.copyOf(MARK.size).contentEquals(MARK)) return null
        return sealed.copyOfRange(MARK.size, sealed.size).map { (it.toInt() xor 0x5a).toByte() }.toByteArray()
    }

    companion object {
        val MARK = "sealed:".encodeToByteArray()
    }
}

/** A platform store that notes every write. */
private class RecordingTokens : TokenStore {
    val kept = HashMap<String, String>()
    val writes = mutableListOf<Pair<String, String?>>()

    override fun token(name: String): String? = kept[name]

    override fun set(token: String?, name: String) {
        writes += name to token
        if (token == null) kept.remove(name) else kept[name] = token
    }
}

/** The device tokens: kept where the platform keeps secrets, read back after a restart, and never the made-up fleets'. */
@OptIn(ExperimentalUuidApi::class)
class TokenTests {
    private val root = Folder(temporaryPath() + "/fleetlayer-tokens-" + Uuid.random().toString())

    @AfterTest
    fun clean() = root.delete()

    @Test
    fun sealedTokensReadBackAfterARestartAndHoldOnlyCiphertext() {
        val first = SealedTokens(root, Flipping())
        assertNull(first.token("https://fleet.example.com"))
        first.set("fld_one", "https://fleet.example.com")
        first.set("fld_two", "https://work.example.com#work")
        assertEquals(listOf(SealedTokens.FILE), root.names())
        val file = root.read(SealedTokens.FILE)!!.decodeToString()
        assertFalse("fld_one" in file, file)

        val again = SealedTokens(root, Flipping())
        assertEquals("fld_one", again.token("https://fleet.example.com"))
        assertEquals("fld_two", again.token("https://work.example.com#work"))
        again.set(null, "https://fleet.example.com")
        assertNull(SealedTokens(root, Flipping()).token("https://fleet.example.com"))
        // The last one forgotten: no file left.
        again.set(null, "https://work.example.com#work")
        assertTrue(root.names().isEmpty())
    }

    @Test
    fun aFileThisPhoneCantOpenIsTakenAsSignedOut() {
        // Restored from another phone's backup: its key isn't here.
        root.write(SealedTokens.FILE, "someone else's".encodeToByteArray())
        val tokens = SealedTokens(root, Flipping())
        assertNull(tokens.token("https://fleet.example.com"))
        tokens.set("fld_new", "https://fleet.example.com")
        assertEquals("fld_new", SealedTokens(root, Flipping()).token("https://fleet.example.com"))
    }

    @Test
    fun aTokenThatCantBeSealedIsHeldOnlyWhileTheAppRuns() {
        val tokens = SealedTokens(root, Flipping(broken = true))
        tokens.set("fld_one", "https://fleet.example.com")
        assertEquals("fld_one", tokens.token("https://fleet.example.com"))
        assertTrue(root.names().isEmpty(), "nothing unsealed on disk")
    }

    @Test
    fun aSignOutLeavesTheTokensFileAlone() {
        val tokens = SealedTokens(root, Flipping())
        tokens.set("fld_one", "https://fleet.example.com")
        FileStore(root, "").clear()
        assertEquals("fld_one", SealedTokens(root, Flipping()).token("https://fleet.example.com"))
    }

    @Test
    fun aRealFleetsTokenIsKeptAndTheMadeUpFleetsNever() {
        val platform = RecordingTokens()
        val tokens = LaunchTokens(platform)
        tokens.set("fld_real", "https://fleet.example.com")
        tokens.set("demo", DemoOptions.ADDRESS)
        tokens.set("demo", "${DemoOptions.SECOND}#work")
        assertEquals(listOf<Pair<String, String?>>("https://fleet.example.com" to "fld_real"), platform.writes)
        assertEquals("demo", tokens.token(DemoOptions.ADDRESS))

        // The next launch: the real fleet's token from the platform's store, the made-up fleet's always there.
        val again = LaunchTokens(platform)
        assertEquals("fld_real", again.token("https://fleet.example.com"))
        assertEquals("demo", again.token(DemoOptions.ADDRESS))
        again.set(null, "https://fleet.example.com")
        assertNull(again.token("https://fleet.example.com"))
        assertEquals<Pair<String, String?>>("https://fleet.example.com" to null, platform.writes.last())
    }

    @Test
    fun aTokenThePlatformCouldntKeepStillWorksUntilTheAppCloses() {
        val forgetful = object : TokenStore {
            override fun token(name: String): String? = null

            override fun set(token: String?, name: String) {}
        }
        val tokens = LaunchTokens(forgetful)
        tokens.set("fld_real", "https://fleet.example.com")
        assertEquals("fld_real", tokens.token("https://fleet.example.com"))
    }
}
