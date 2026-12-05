package ai.fleetlayer.mobile.core

import kotlin.io.encoding.Base64
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertIs
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue
import kotlinx.coroutines.test.runTest

class FilesInAMessageTest {
    private val png = byteArrayOf(0x89.toByte(), 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 1, 2)

    private fun message(files: List<OutboxFile>? = null, images: List<String>? = null) = OutboxMessage(
        id = "m-12345678", to = "planning@server", text = "look", createdAt = DisplayClock.now, ifStatusChangedAt = null,
        images = images, files = files,
    )

    /** The control plane's `link::file_name` cases: the phone shows the name the agent gets. */
    @Test
    fun aFileIsNamedAsTheControlPlaneNamesIt() {
        assertEquals("plan.md", sayFileName("plan.md"))
        assertEquals("passwd", sayFileName("../../etc/passwd"))
        assertEquals("report.pdf", sayFileName("C:\\Users\\sam\\report.pdf"))
        assertEquals("env", sayFileName(".env"))
        assertEquals("a_b.txt", sayFileName("a\u202Eb.txt"))
        assertEquals("my notes (2).txt", sayFileName("my   notes (2).txt"))
        assertEquals("résumé.pdf", sayFileName("résumé.pdf"))
        assertNull(sayFileName("..."))
        assertNull(sayFileName("/"))
        assertNull(sayFileName("\u202E\u202E"))
        val long = sayFileName("a".repeat(300) + ".csv")!!
        assertEquals(100, long.encodeToByteArray().size)
        assertTrue(long.endsWith(".csv"))
        // Cut at a character, never in the middle of one.
        val wide = sayFileName("é".repeat(80))!!
        assertTrue(wide.encodeToByteArray().size <= 100)
        assertEquals(wide, wide.encodeToByteArray().decodeToString())
    }

    @Test
    fun aFileGoesAsItIsUnderItsSafeName() {
        val file = assertNotNull(SayFile.from("../notes.txt", "hello".encodeToByteArray()))
        assertEquals("notes.txt", file.name)
        assertEquals("""{"name":"notes.txt","data":"${Base64.Default.encode("hello".encodeToByteArray())}"}""", file.toJson().toString())
        assertNull(SayFile.from("big.bin", ByteArray(SayFile.MAX_BYTES + 1)))
        assertNull(SayFile.from("...", byteArrayOf(1)))
    }

    @Test
    fun aSayCarriesItsFilesBesideItsPictures() {
        val m = message(files = listOf(OutboxFile("notes.txt", "a.file", 5)), images = listOf("a.jpg"))
        val body = assertNotNull(APIRequest.say(m, listOf(SayImage.from(png)!!), listOf(SayFile.from("notes.txt", "hello".encodeToByteArray())!!)).body).decodeToString()
        assertTrue(body.contains(""""files":[{"data":"${Base64.Default.encode("hello".encodeToByteArray())}","name":"notes.txt"}]"""), body)
        assertTrue(body.contains(""""images":["""), body)
        assertFalse(assertNotNull(APIRequest.say(m).body).decodeToString().contains("files"))
    }

    @Test
    fun theSenderReadsAMessagesFilesAndSendsThem() = runTest {
        var sent = ""
        val client = Client(Scripted { request -> sent = body(request); 200 to """{"done":"typed"}""" })
        val outbox = Outbox()
        outbox.enqueue(message(files = listOf(OutboxFile("plan.md", "k1.file", 3))))
        val sender = Sender(client, outbox = outbox) {}
        sender.pictures { name -> if (name == "k1.file") "abc".encodeToByteArray() else null }
        sender.drain()
        assertTrue(sent.contains(""""name":"plan.md""""), sent)
        assertTrue(sent.contains(Base64.Default.encode("abc".encodeToByteArray())), sent)
        assertTrue(sender.outbox.messages.isEmpty())
    }

    @Test
    fun aMessageWhoseFileIsGoneIsNotSentWithoutIt() = runTest {
        var asked = 0
        val client = Client(Scripted { asked += 1; 200 to """{"done":"typed"}""" })
        val outbox = Outbox()
        // A shared message's file whose bytes never came: kept under no name at all.
        outbox.enqueue(message(files = listOf(OutboxFile("plan.md", "", 3))))
        val sender = Sender(client, outbox = outbox) {}
        sender.pictures { null }
        sender.drain()
        assertEquals(0, asked)
        val state = assertIs<OutboxMessage.State.Failed>(sender.outbox.messages.first().state)
        assertTrue(state.why.contains("file"))
    }

    @Test
    fun anOutboxKeepsItsFilesAndOneFromBeforeFilesStillLoads() {
        val m = message(files = listOf(OutboxFile("plan.md", "k1.file", 3)))
        assertEquals(m.files, readJson(m.toJson().toString()) { OutboxMessage.fromJson(it) }.files)
        val old = """{"id":"m-12345678","to":"a@b","text":"hi","createdAt":0,"state":{"queued":{}},"unanswered":false,"images":["a.jpg"]}"""
        assertNull(readJson(old) { OutboxMessage.fromJson(it) }.files)
        val sent = SentMessage("m-1", "a@b", "hi", after = null, at = DisplayClock.now, files = m.files)
        assertEquals(m.files, readJson(sent.toJson().toString()) { SentMessage.fromJson(it) }.files)
    }

    @Test
    fun theLinesANodeTypesForFilesAreShownAsTheFiles() {
        val inbox = "/home/sam/.local/state/fleetlayer/inbox/s1"
        val said = "Look at these\nFile: $inbox/3f9a1c2e7b4d8a60-f1-plan.md\nFile: $inbox/3f9a1c2e7b4d8a60-f2-log (1).txt"
        assertEquals("Look at these", spoken(said))
        assertEquals(listOf("plan.md", "log (1).txt"), sentFiles(said))
        // Before the line of pictures, and files alone.
        assertEquals("Both", spoken("Both\nFile: $inbox/3f9a1c2e7b4d8a60-f1-a.csv\nPicture:[Image #2]"))
        assertEquals("", spoken("File: $inbox/1733470000-ab12cd-f1-a.csv"))
        assertEquals(listOf("a.csv"), sentFiles("File: $inbox/1733470000-ab12cd-f1-a.csv"))
        // Only at the end, and only a path a node keeps a file under.
        assertEquals("File: /etc/passwd", spoken("File: /etc/passwd"))
        assertEquals("File: notes.md is wrong", spoken("File: notes.md is wrong"))
        val middle = "File: $inbox/3f9a1c2e7b4d8a60-f1-a.csv\nand then this"
        assertEquals(middle, spoken(middle))
        assertTrue(sentFiles(middle).isEmpty())
        // A line typed to look like one: outside an inbox, with a reordering character, or numbered from nought.
        for (typed in listOf("File: /tmp/x/3f9a1c2e7b4d8a60-f1-a.csv", "File: $inbox/3f9a1c2e7b4d8a60-f1-a\u202Evsc.exe", "File: $inbox/3f9a1c2e7b4d8a60-f0-a.csv")) {
            assertTrue(sentFiles(typed).isEmpty(), typed)
            assertEquals(typed, spoken(typed))
        }
        // A sent message pairs with the session's copy that has its file lines.
        val item = TimelineItem(id = ItemID(5, 0), kind = TimelineItem.Kind.USER, at = null, text = said)
        val sent = SentMessage("m-1", "s1@server", "Look at these", after = null, at = DisplayClock.now)
        assertEquals("m-1", pair(listOf(sent), listOf(item))[item.id])
    }

    @Test
    fun whatASessionTakesComesFromItsNode() {
        val caps = """{"say":{"pictures":{"max":4},"files":{"max":2,"maxBytes":1000,"totalBytes":3000}}}"""
        val session = Session(node = "server", sessionId = "s1", tab = "s1", capabilities = readJson(caps) { Capabilities.fromJson(it) })
        assertTrue(session.takesFiles)
        assertEquals(2, session.mostFiles)
        assertEquals(1000, session.fileBytes)
        assertEquals(3000, session.attachedBytes)
        val limits = AttachLimits.of(session, pictures = true)
        assertEquals(AttachLimits(pictures = 4, pictureBytes = session.pictureBytes, files = 2, fileBytes = 1000, total = 3000), limits)
        // An older node, or one that doesn't say: no files.
        val old = Session(node = "server", sessionId = "s2", tab = "s2")
        assertFalse(old.takesFiles)
        assertEquals(0, old.mostFiles)
        assertEquals(0, AttachLimits.of(old, pictures = true).files)
    }

    @Test
    fun aPictureIsToldByItsFirstBytesHeicIncluded() {
        assertTrue(pictureLike(png))
        assertTrue(pictureLike(byteArrayOf(0, 0, 0, 0x18) + "ftypheic".encodeToByteArray()))
        assertFalse(pictureLike(byteArrayOf(0, 0, 0, 0x18) + "ftypisom".encodeToByteArray()))
        assertFalse(pictureLike("%PDF-1.7".encodeToByteArray()))
        // TIFF, and the raw photos built on it, and JPEG XL: drawn afresh too, never sent with their metadata.
        assertTrue(pictureLike(byteArrayOf(0x49, 0x49, 0x2A, 0, 8, 0, 0, 0)))
        assertTrue(pictureLike(byteArrayOf(0x4D, 0x4D, 0, 0x2A)))
        assertTrue(pictureLike(byteArrayOf(0, 0, 0, 0x0C, 0x4A, 0x58, 0x4C, 0x20, 0x0D, 0x0A, 0x87.toByte(), 0x0A)))
        assertEquals("IMG_1.jpg", pictureFileName("IMG_1.HEIC"))
        assertEquals("picture.jpg", pictureFileName(null))
    }

    @Test
    fun aSizeReadsInKilobytesOrMegabytes() {
        assertEquals("1 KB", fileSize(10))
        assertEquals("812 KB", fileSize(812 * 1024))
        assertEquals("2.4 MB", fileSize((2.4 * (1 shl 20)).toLong()))
        assertEquals("5.0 MB", fileSize(5L shl 20))
    }
}
