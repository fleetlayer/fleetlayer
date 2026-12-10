package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.Grouping
import ai.fleetlayer.mobile.core.Theme
import ai.fleetlayer.mobile.core.ViewSettings
import kotlin.test.AfterTest
import kotlin.test.Test
import kotlin.test.assertContentEquals
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue
import kotlin.time.Duration.Companion.days
import kotlin.time.Duration.Companion.hours
import kotlin.time.Instant
import kotlin.uuid.ExperimentalUuidApi
import kotlin.uuid.Uuid
import kotlinx.coroutines.test.runTest

/** The phone's storage, on each platform's own files: what's written reads back, and lies where the iPhone app's did. */
@OptIn(ExperimentalUuidApi::class)
class StorageTests {
    private val root = Folder(temporaryPath() + "/fleetlayer-test-" + Uuid.random().toString())

    @AfterTest
    fun clean() = root.delete()

    @Test
    fun aFileReadsBackAndIsReplacedWhole() {
        assertNull(root.read("a.json"))
        assertTrue(root.write("a.json", "first".encodeToByteArray()))
        assertTrue(root.write("a.json", "second".encodeToByteArray()))
        assertEquals("second", root.read("a.json")?.decodeToString())
        // Nothing is left beside it: the temporary file was renamed over it.
        assertEquals(listOf("a.json"), root.names())
        assertNotNull(root.modified("a.json"))
        assertTrue(root.write("empty", ByteArray(0)))
        assertContentEquals(ByteArray(0), root.read("empty"))
        root.remove("a.json")
        assertNull(root.read("a.json"))
        assertNull(root.modified("a.json"))
    }

    @Test
    fun aNameIsNeverAPath() {
        assertFalse(root.write("../escape", "x".encodeToByteArray()))
        assertFalse(root.write(".hidden", "x".encodeToByteArray()))
        assertNull(root.read("../escape"))
        assertTrue(root.names().isEmpty())
    }

    @Test
    fun eachFleetsFilesAreNamedAsTheIPhoneAppNamedThem() {
        val first = FileStore(root, Account(id = "", address = "https://fleet.example.com", handle = "sam").scope)
        val work = FileStore(root, Account(id = "work", address = "https://work.example.com", handle = "sam").scope)
        first.write("outbox", """{"messages":[]}""")
        first.write("t-planning1server-1a2b", "[]")
        work.write("outbox", """{"messages":[1]}""")
        work.write("drafts", "{}")
        Saved.keepSettings(root, ViewSettings())
        assertEquals(
            setOf("outbox.json", "t-planning1server-1a2b.json", "fwork-outbox.json", "fwork-drafts.json", "settings.json"),
            root.names().toSet(),
        )
        assertEquals("""{"messages":[]}""", first.read("outbox"))
        assertEquals("""{"messages":[1]}""", work.read("outbox"))
        // A store made afresh (the app opened again) reads what was kept.
        assertEquals("{}", FileStore(root, "fwork-").read("drafts"))
        first.write("outbox", null)
        assertNull(first.read("outbox"))
    }

    @Test
    fun signingOutOfAFleetRemovesOnlyItsFiles() {
        val first = FileStore(root, "")
        val work = FileStore(root, "fwork-")
        for (name in listOf("outbox", "sent", "drafts", "draft-files", "form-answers", "say-tries", "approver", "t-a-1")) {
            first.write(name, "1")
            work.write(name, "2")
        }
        Saved.keepSettings(root, ViewSettings())
        Saved.keepAccounts(root, emptyList())
        // A file the first fleet's app wrote before (an old one's `connection.json`) goes with it.
        root.write("connection.json", "{}".encodeToByteArray())
        first.clear()
        assertEquals(
            setOf("settings.json", "accounts.json", "fwork-outbox.json", "fwork-sent.json", "fwork-drafts.json", "fwork-draft-files.json", "fwork-form-answers.json", "fwork-say-tries.json", "fwork-approver.json", "fwork-t-a-1.json"),
            root.names().toSet(),
        )
        work.clear()
        assertEquals(setOf("settings.json", "accounts.json"), root.names().toSet())
    }

    @Test
    fun theFleetsAndSettingsReadBack() {
        assertEquals(emptyList(), Saved.accounts(root))
        assertNull(Saved.settings(root))
        val accounts = listOf(
            Account(id = "", address = "https://fleet.example.com", handle = "sam"),
            Account(id = "1a2b3c4d", address = "https://work.example.com", handle = "sam", pins = listOf("q1-v_Z8KdRgXh0bN3cWm4yTfLpA2sE7uJiO9xYz6Hk0")),
        )
        Saved.keepAccounts(root, accounts)
        assertEquals(accounts, Saved.accounts(root))
        // A fleet with no pins is written as before, so an older app reads the file too.
        assertTrue("pins" !in root.read("accounts.json")!!.decodeToString().substringBefore("1a2b3c4d"))
        val settings = ViewSettings(grouping = Grouping.CUSTOM, theme = Theme.DARK, pictures = listOf("a.png"))
        Saved.keepSettings(root, settings)
        assertEquals(settings, Saved.settings(root))
    }

    @Test
    fun theIPhoneAppsFilesRead() {
        // As Swift's JSONEncoder writes them, slashes escaped.
        root.write("accounts.json", """[{"id":"","address":"https:\/\/fleet.example.com","handle":"sam"}]""".encodeToByteArray())
        assertEquals(listOf(Account(id = "", address = "https://fleet.example.com", handle = "sam")), Saved.accounts(root))
    }

    @Test
    fun theOneFleetOfAnAppFromBeforeSeveralBecomesTheFirst() {
        root.write("connection.json", """{"address":"https:\/\/fleet.example.com","handle":"sam"}""".encodeToByteArray())
        val expected = listOf(Account(id = "", address = "https://fleet.example.com", handle = "sam"))
        assertEquals(expected, Saved.accounts(root))
        assertTrue("accounts.json" in root.names())
        assertEquals(expected, Saved.accounts(root))
    }

    @Test
    fun picturesAreKeptUntilNoMessageHoldsThemAndTheyreADayOld() = runTest {
        var now = Instant.fromEpochSeconds(4_000_000_000)
        val folder = root.folder("outgoing")
        val pictures = FilePictures(folder, shrink = { bytes, _ -> bytes.reversedArray() }, now = { now })
        val held = pictures.keep(byteArrayOf(1, 2, 3), 1000)!!
        val loose = pictures.keep(byteArrayOf(4, 5), 1000)!!
        assertTrue(held.endsWith(".jpg"))
        assertContentEquals(byteArrayOf(3, 2, 1), pictures.read(held))
        assertNull(pictures.read("../$held"))
        // Written just now: kept however long the clock says it's been.
        now = folder.modified(held)!! + 2.hours
        pictures.tidy(keeping = setOf(held))
        assertNotNull(pictures.read(loose))
        now += 2.days
        pictures.tidy(keeping = setOf(held))
        assertNull(pictures.read(loose))
        assertNotNull(pictures.read(held))
        pictures.forget()
        assertNull(pictures.read(held))
    }

    @Test
    fun iconPicturesReadBack() = runTest {
        val folder = root.folder("icon-pictures")
        val icons = FileIconPictures(folder, shrink = { it + 0 })
        val name = icons.keep(byteArrayOf(9, 8))!!
        assertTrue(name.endsWith(".png"))
        assertContentEquals(byteArrayOf(9, 8, 0), FileIconPictures(folder, shrink = { it }).read(name))
        icons.remove(name)
        assertNull(FileIconPictures(folder, shrink = { it }).read(name))
        assertNull(icons.favicon("example.com"))
    }

    @Test
    fun preferencesReadBack() {
        val preferences = FilePreferences(root)
        assertNull(preferences.string(Preferences.FLEET))
        preferences.set(Preferences.FLEET, "work")
        preferences.set(Preferences.CRASH_REPORTS, false)
        val again = FilePreferences(root)
        assertEquals("work", again.string(Preferences.FLEET))
        assertEquals(false, again.bool(Preferences.CRASH_REPORTS))
        assertNull(again.bool(Preferences.FLEET))
        again.set(Preferences.FLEET, null)
        assertNull(FilePreferences(root).string(Preferences.FLEET))
    }

    @Test
    fun secureBytesDiffer() {
        assertEquals(32, secureBytes(32).size)
        assertFalse(secureBytes(32).contentEquals(secureBytes(32)))
    }
}
