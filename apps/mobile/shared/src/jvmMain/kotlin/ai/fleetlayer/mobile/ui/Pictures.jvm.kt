package ai.fleetlayer.mobile.ui

import ai.fleetlayer.mobile.app.SharedItem
import ai.fleetlayer.mobile.core.imageType
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.toComposeImageBitmap
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import org.jetbrains.skia.Codec
import org.jetbrains.skia.Data
import org.jetbrains.skia.EncodedImageFormat
import org.jetbrains.skia.Image
import org.jetbrains.skia.Rect
import org.jetbrains.skia.Surface

// The JVM build runs the tests (and a desktop app later): pictures are drawn with Skia, as Compose draws there.

internal actual suspend fun drawPicture(bytes: ByteArray, side: Int): ImageBitmap? = withContext(Dispatchers.Default) {
    if (imageType(bytes) == null) return@withContext null
    fitted(bytes, side)?.toComposeImageBitmap()
}

actual suspend fun shrinkPicture(bytes: ByteArray, most: Int): ByteArray? = withContext(Dispatchers.Default) {
    for ((side, quality) in SHRINK_STEPS) {
        val image = fitted(bytes, side) ?: return@withContext null
        val jpeg = image.encodeToData(EncodedImageFormat.JPEG, (quality * 100).toInt())?.bytes ?: return@withContext null
        if (jpeg.size <= most) return@withContext jpeg
    }
    null
}

actual suspend fun shrinkIcon(bytes: ByteArray): ByteArray? = withContext(Dispatchers.Default) {
    if (imageType(bytes) == null) return@withContext null
    fitted(bytes, 192)?.encodeToData(EncodedImageFormat.PNG)?.bytes
}

private fun fitted(bytes: ByteArray, side: Int): Image? = runCatching {
    val codec = Codec.makeFromData(Data.makeFromBytes(bytes))
    if (codec.width <= 0 || codec.height <= 0 || codec.width.toLong() * codec.height > PIXELS_MAX) return@runCatching null
    val image = Image.makeFromEncoded(bytes)
    val longest = maxOf(image.width, image.height)
    if (longest <= side) return@runCatching image
    val scale = side.toFloat() / longest
    val w = maxOf(1, (image.width * scale).toInt())
    val h = maxOf(1, (image.height * scale).toInt())
    val surface = Surface.makeRasterN32Premul(w, h)
    surface.canvas.drawImageRect(image, Rect.makeWH(w.toFloat(), h.toFloat()))
    surface.makeImageSnapshot()
}.getOrNull()

@Composable
internal actual fun rememberPicturePicker(most: Int, anyFile: Boolean, fileLimit: Int, picked: (List<SharedItem>) -> Unit): PicturePicker =
    remember { PicturePicker(library = {}, files = {}, camera = null) }
