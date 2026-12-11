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

class ImagesInAMessageTest {
    private val shown = ShownImage(caption = "", path = "/tmp/a.png")

    private companion object {
        val png = byteArrayOf(0x89.toByte(), 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 1, 2)

        /** Pieces of four bytes of `whole`, as a fleet that says the image is `type` and `size(offset)` long. */
        fun fleet(whole: ByteArray, type: String = "png", size: (Int) -> Int): Client<Scripted> = Client(
            Scripted { request ->
                val query = request.query.associate { it.name to (it.value ?: "") }
                assertEquals("v1/sessions/image", request.path)
                assertEquals("4096", query["at"])
                assertEquals("/tmp/a.png", query["path"])
                val from = (query["offset"] ?: "0").toInt()
                val piece = whole.copyOfRange(from, minOf(from + 4, whole.size))
                200 to """{"sessionId":"s","type":"$type","size":${size(from)},"offset":$from,"next":${from + piece.size},"data":"${Base64.Default.encode(piece)}"}"""
            },
        )
    }

    @Test
    fun anImageIsALineOfItsOwnWithAnAbsolutePath() {
        val text = "Here it is:\r\n\r\n![the page](/tmp/shot one.png)\r\n\nand ![x](/tmp/b.png) inline\n```\n![in code](/tmp/c.png)\n```\n![](~/shots/d.jpg)"
        assertEquals(
            listOf(
                MessagePart.Text("Here it is:"),
                MessagePart.Image(ShownImage(caption = "the page", path = "/tmp/shot one.png")),
                MessagePart.Text("and ![x](/tmp/b.png) inline\n```\n![in code](/tmp/c.png)\n```"),
                MessagePart.Image(ShownImage(caption = "", path = "~/shots/d.jpg")),
            ),
            ShownImage.parts(text),
        )
        assertEquals(listOf<MessagePart>(MessagePart.Text("plain")), ShownImage.parts("plain"))
    }

    /** The lines the node's own rule is tested with: the app draws exactly the images a node serves. */
    @Test
    fun theAppAndTheNodeAgreeOnWhichLinesAreImages() {
        val cases = readJson(IMAGE_LINES_JSON) { list ->
            list.asList { c ->
                val o = c.asObject()
                o.required("text") { it.asString() } to o.required("paths") { p -> p.asList { it.asString() } }
            }
        }
        assertTrue(cases.size > 10)
        for ((text, paths) in cases) {
            val found = ShownImage.parts(text).mapNotNull { (it as? MessagePart.Image)?.image?.path }
            assertEquals(paths, found, text)
        }
    }

    @Test
    fun anImageIsReadInPiecesUntilItsWhole() = runTest {
        val image = fleet(png) { 10 }.image("api@laptop", shown, ItemID(offset = 4096, index = 0))
        assertEquals(LoadedImage(type = "png", data = png), image)
    }

    @Test
    fun onlyAnImageThatIsWhatItSaysIsKept() = runTest {
        val tiff = byteArrayOf(0x49, 0x49, 0x2A, 0x00, 1, 2, 3, 4, 5, 6)
        val item = ItemID(offset = 4096, index = 0)
        // Other bytes under a type the app shows, a type it doesn't, a length that changes, more than it said.
        for (client in listOf(
            fleet(tiff) { 10 }, fleet(png, type = "tiff") { 10 },
            fleet(png) { if (it == 0) 10 else 9 }, fleet(png) { 6 },
        )) {
            assertEquals(APIError.Unreadable, apiError { client.image("api@laptop", shown, item) })
        }
    }

    @Test
    fun anImageThatNeverArrivesOrIsRefusedPartWayIsGivenUpOn() = runTest {
        val item = ItemID(offset = 0, index = 0)
        val empty = Client(Scripted { 200 to """{"sessionId":"s","type":"png","size":10,"offset":0,"next":0,"data":""}""" })
        assertEquals(APIError.Unreadable, apiError { empty.image("api@laptop", shown, item) })
        val limited = Client(
            Scripted { request ->
                if (request.query.any { it.name == "offset" }) {
                    429 to "too many images this minute"
                } else {
                    200 to """{"sessionId":"s","type":"png","size":10,"offset":0,"next":4,"data":"${Base64.Default.encode(png.copyOf(4))}"}"""
                }
            },
        )
        apiError { limited.image("api@laptop", shown, item) }
    }
}

class PicturesWithAMessageTest {
    private val png = byteArrayOf(0x89.toByte(), 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 1, 2, 3, 4)

    /** SayImage's part of aSayCarriesItsPicturesAsBase64WithTheirKind; the request's part is below. */
    @Test
    fun aPictureIsAPngOrAJpegUnderItsSizeAsBase64() {
        val image = assertNotNull(SayImage.from(png))
        assertEquals("image/png", image.mediaType)
        assertEquals("iVBORw0KGgoBAgME", image.data)
        assertEquals("""{"mediaType":"image/png","data":"iVBORw0KGgoBAgME"}""", image.toJson().toString())
        assertNull(SayImage.from("#!/bin/sh".encodeToByteArray()))
        assertNull(SayImage.from(png + ByteArray(SayImage.MAX_BYTES)))
        assertEquals("jpeg", imageType(byteArrayOf(0xFF.toByte(), 0xD8.toByte(), 0xFF.toByte(), 0)))
        assertEquals("gif", imageType("GIF89a...".encodeToByteArray()))
        assertEquals("webp", imageType("RIFF\u0000\u0000\u0000\u0000WEBPVP8 ".encodeToByteArray()))
        assertNull(imageType("RIFF".encodeToByteArray()))
    }

    /** The request's part of aSayCarriesItsPicturesAsBase64WithTheirKind (Swift's encoder also wrote `image\/png`). */
    @Test
    fun aSayCarriesItsPicturesAsBase64WithTheirKind() {
        val message = OutboxMessage(
            id = "m-12345678", to = "planning@server", text = "", createdAt = DisplayClock.now, ifStatusChangedAt = null, images = listOf("a.png"),
        )
        val image = assertNotNull(SayImage.from(png))
        val body = assertNotNull(APIRequest.say(message, listOf(image)).body).decodeToString()
        assertTrue(body.contains(""""images":[{"""))
        assertTrue(body.contains(""""mediaType":"image/png"""))
        assertTrue(body.contains(Base64.Default.encode(png)))
        assertFalse(assertNotNull(APIRequest.say(message).body).decodeToString().contains("images"))
    }

    @Test
    fun aMessageWhosePictureIsGoneIsNotSentWithoutIt() = runTest {
        var asked = 0
        val client = Client(
            Scripted {
                asked += 1
                200 to """{"done":"typed"}"""
            },
        )
        val outbox = Outbox()
        outbox.enqueue(
            OutboxMessage(
                id = "m-12345678", to = "planning@server", text = "look", createdAt = DisplayClock.now, ifStatusChangedAt = null,
                images = listOf("gone.png"),
            ),
        )
        val sender = Sender(client, outbox = outbox) {}
        sender.pictures { null }
        sender.drain()
        assertEquals(0, asked)
        val state = assertIs<OutboxMessage.State.Failed>(sender.outbox.messages.first().state)
        assertTrue(state.why.contains("picture"))
    }

    @Test
    fun anOutboxSavedBeforePicturesStillLoads() {
        val old = """{"id":"m-12345678","to":"a@b","text":"hi","createdAt":0,"state":{"queued":{}},"unanswered":false}"""
        val message = readJson(old) { OutboxMessage.fromJson(it) }
        assertNull(message.images)
        assertEquals("hi", message.text)
    }
}

class IconTypeTest {
    private fun bytes(vararg b: Int) = ByteArray(b.size) { b[it].toByte() }

    @Test
    fun aPictureIsItsOwnType() {
        assertEquals("png", iconType(bytes(0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 1)))
        assertEquals("jpeg", iconType(bytes(0xFF, 0xD8, 0xFF, 0xE0)))
    }

    @Test
    fun aWindowsIconIsIco() {
        assertEquals("ico", iconType(bytes(0, 0, 1, 0, 3, 0, 16, 16)))
        // A cursor (type 2), and an icon that says it holds nothing, aren't.
        assertNull(iconType(bytes(0, 0, 2, 0, 1, 0)))
        assertNull(iconType(bytes(0, 0, 1, 0, 0, 0)))
    }

    @Test
    fun aDrawingIsSvgWhateverComesBeforeIt() {
        assertEquals("svg", iconType("<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 32 32\"></svg>".encodeToByteArray()))
        assertEquals(
            "svg",
            iconType(
                "﻿<?xml version=\"1.0\"?>\n<!-- made by hand -->\n<!DOCTYPE svg PUBLIC \"-//W3C//DTD SVG 1.1//EN\" \"x\">\n<svg>\n</svg>"
                    .encodeToByteArray(),
            ),
        )
    }

    @Test
    fun anythingElseIsntAnIcon() {
        assertNull(iconType("<!doctype html><html><body>Not found</body></html>".encodeToByteArray()))
        assertNull(iconType("<svgx></svgx>".encodeToByteArray()))
        assertNull(iconType("<?xml version=\"1.0\"?><rss></rss>".encodeToByteArray()))
        assertNull(iconType(ByteArray(0)))
        // A drawing too big to be an icon.
        assertNull(iconType(("<svg>" + " ".repeat(SVG_MOST) + "</svg>").encodeToByteArray()))
    }
}
