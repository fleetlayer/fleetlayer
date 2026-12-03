package ai.fleetlayer.mobile.ui

import ai.fleetlayer.mobile.core.imageType
import androidx.compose.runtime.Composable
import androidx.compose.ui.graphics.ImageBitmap

/** The most pixels an image may say it has: past this it isn't drawn at all. */
internal const val PIXELS_MAX = 40_000_000

/** Whether an image's bytes are of a kind the chat draws: a PNG, JPEG, GIF or WebP by its first bytes. */
internal fun drawable(bytes: ByteArray): Boolean = imageType(bytes) != null

/**
 * An image's bytes drawn safely: only a PNG, JPEG, GIF or WebP by its first bytes and by what the decoder itself says
 * it is, never one that says it has more than [PIXELS_MAX] pixels, and never the whole bitmap when one of at most
 * `side` pixels a side will do. Null when it can't be drawn. Runs off the main thread.
 */
internal expect suspend fun drawPicture(bytes: ByteArray, side: Int): ImageBitmap?

/**
 * A picked picture as a JPEG of at most 2,048 pixels a side and `most` bytes, smaller and plainer until it fits.
 * Drawn afresh, so nothing of the original's metadata (where it was taken, the camera) goes with it. Null when it isn't
 * a picture. Runs off the main thread.
 */
expect suspend fun shrinkPicture(bytes: ByteArray, most: Int): ByteArray?

/**
 * A picture saved to use as an icon: a PNG of at most 192 pixels a side, its shape and transparency kept, drawn afresh
 * so none of the original's metadata stays with it. Null when it isn't a picture. Runs off the main thread.
 */
expect suspend fun shrinkIcon(bytes: ByteArray): ByteArray?

/** The sizes and qualities a picture is tried at, until one is small enough. */
internal val SHRINK_STEPS = listOf(2048 to 0.85, 2048 to 0.7, 1600 to 0.7, 1280 to 0.6, 1024 to 0.5, 768 to 0.5)

/**
 * What the message box's + offers: the phone's photo library, its files, and its camera where it has one. Each opens
 * the platform's own picker; what's picked arrives as each picture's bytes.
 */
class PicturePicker(val library: () -> Unit, val files: () -> Unit, val camera: (() -> Unit)?)

/** The platform's pickers, for at most `most` pictures at a time. */
@Composable
internal expect fun rememberPicturePicker(most: Int, picked: (List<ByteArray>) -> Unit): PicturePicker
