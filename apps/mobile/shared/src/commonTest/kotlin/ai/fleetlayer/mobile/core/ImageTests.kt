package ai.fleetlayer.mobile.core

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue

class ImagesInAMessageTest {
    // Reading an image from the fleet (anImageIsReadInPiecesUntilItsWhole, onlyAnImageThatIsWhatItSaysIsKept,
    // anImageThatNeverArrivesOrIsRefusedPartWayIsGivenUpOn) comes with the API.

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
}

class PicturesWithAMessageTest {
    private val png = byteArrayOf(0x89.toByte(), 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 1, 2, 3, 4)

    /** SayImage's part of aSayCarriesItsPicturesAsBase64WithTheirKind; the request that carries it comes with the API. */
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
}
