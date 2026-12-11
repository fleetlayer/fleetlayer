package ai.fleetlayer.mobile.ui

import ai.fleetlayer.mobile.app.SharedItem
import ai.fleetlayer.mobile.core.iconType
import ai.fleetlayer.mobile.core.imageType
import ai.fleetlayer.mobile.core.pictureLike
import android.content.ContentResolver
import android.content.Context
import android.net.Uri
import android.provider.OpenableColumns
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Matrix
import android.media.ExifInterface
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.PickVisualMediaRequest
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.platform.LocalContext
import java.io.ByteArrayInputStream
import java.io.ByteArrayOutputStream
import java.io.InputStream
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext

/** One image is decoded at a time: a large one's working memory is never doubled by its neighbour's. */
private val turn = Mutex()

private val MIME = mapOf("png" to "image/png", "jpeg" to "image/jpeg", "gif" to "image/gif", "webp" to "image/webp")

internal actual suspend fun drawPicture(bytes: ByteArray, side: Int): ImageBitmap? = withContext(Dispatchers.IO) {
    turn.withLock {
        val kind = imageType(bytes) ?: return@withLock null
        val bounds = bounds(bytes) ?: return@withLock null
        // The decoder must agree on what it found.
        if (bounds.outMimeType != MIME[kind]) return@withLock null
        val (w, h) = bounds.outWidth to bounds.outHeight
        if (w <= 0 || h <= 0 || w > 30_000 || h > 30_000 || w.toLong() * h > PIXELS_MAX) return@withLock null
        decode(bytes, w, h, side)?.asImageBitmap()
    }
}

actual suspend fun shrinkIcon(bytes: ByteArray): ByteArray? {
    val bitmap = when (iconType(bytes)) {
        "ico" -> drawIco(bytes)
        // A drawing (SVG) needs a web view to draw it, as the iPhone app does: sc-12539.
        null, "svg" -> null
        else -> drawPicture(bytes, 192)?.asAndroidBitmap()
    } ?: return null
    return withContext(Dispatchers.IO) {
        val out = ByteArrayOutputStream()
        bitmap.compress(Bitmap.CompressFormat.PNG, 100, out)
        out.toByteArray()
    }
}

/** A Windows icon at most 192 pixels a side: Android's decoder reads the largest size the file holds. */
private suspend fun drawIco(bytes: ByteArray): Bitmap? = withContext(Dispatchers.IO) {
    turn.withLock {
        val bounds = bounds(bytes) ?: return@withLock null
        val (w, h) = bounds.outWidth to bounds.outHeight
        if (w <= 0 || h <= 0 || w > 1_024 || h > 1_024) return@withLock null
        decode(bytes, w, h, 192)
    }
}

actual suspend fun shrinkPicture(bytes: ByteArray, most: Int): ByteArray? = withContext(Dispatchers.IO) {
    turn.withLock {
        val bounds = bounds(bytes) ?: return@withLock null
        if (bounds.outWidth <= 0 || bounds.outHeight <= 0 || bounds.outWidth.toLong() * bounds.outHeight > 200_000_000) return@withLock null
        val turned = orientation(bytes)
        for ((side, quality) in SHRINK_STEPS) {
            val bitmap = decode(bytes, bounds.outWidth, bounds.outHeight, side)?.let { turn(it, turned) } ?: return@withLock null
            val out = ByteArrayOutputStream()
            // Drawn afresh as a JPEG: none of the original's metadata goes with it.
            bitmap.compress(Bitmap.CompressFormat.JPEG, (quality * 100).toInt(), out)
            bitmap.recycle()
            if (out.size() <= most) return@withLock out.toByteArray()
        }
        null
    }
}

private fun bounds(bytes: ByteArray): BitmapFactory.Options? {
    val options = BitmapFactory.Options().apply { inJustDecodeBounds = true }
    BitmapFactory.decodeByteArray(bytes, 0, bytes.size, options)
    return options.takeIf { it.outWidth > 0 }
}

/** Decoded at the smallest power-of-two step that still covers `side`, then scaled to fit it. */
private fun decode(bytes: ByteArray, width: Int, height: Int, side: Int): Bitmap? {
    var sample = 1
    while (maxOf(width, height) / (sample * 2) >= side) sample *= 2
    val decoded = BitmapFactory.decodeByteArray(bytes, 0, bytes.size, BitmapFactory.Options().apply { inSampleSize = sample }) ?: return null
    val longest = maxOf(decoded.width, decoded.height)
    if (longest <= side) return decoded
    val scale = side.toFloat() / longest
    val scaled = Bitmap.createScaledBitmap(decoded, maxOf(1, (decoded.width * scale).toInt()), maxOf(1, (decoded.height * scale).toInt()), true)
    if (scaled !== decoded) decoded.recycle()
    return scaled
}

private fun orientation(bytes: ByteArray): Int =
    runCatching { ExifInterface(ByteArrayInputStream(bytes)).getAttributeInt(ExifInterface.TAG_ORIENTATION, ExifInterface.ORIENTATION_NORMAL) }
        .getOrDefault(ExifInterface.ORIENTATION_NORMAL)

/** Turned the way the camera held it. */
private fun turn(bitmap: Bitmap, orientation: Int): Bitmap {
    val matrix = Matrix()
    when (orientation) {
        ExifInterface.ORIENTATION_ROTATE_90 -> matrix.postRotate(90f)
        ExifInterface.ORIENTATION_ROTATE_180 -> matrix.postRotate(180f)
        ExifInterface.ORIENTATION_ROTATE_270 -> matrix.postRotate(270f)
        ExifInterface.ORIENTATION_FLIP_HORIZONTAL -> matrix.postScale(-1f, 1f)
        ExifInterface.ORIENTATION_FLIP_VERTICAL -> matrix.postScale(1f, -1f)
        else -> return bitmap
    }
    val turned = Bitmap.createBitmap(bitmap, 0, 0, bitmap.width, bitmap.height, matrix, true)
    if (turned !== bitmap) bitmap.recycle()
    return turned
}

/** Android's photo picker and its file picker. No camera: taking a photo needs a file to put it in, for stage 4. */
@Composable
internal actual fun rememberPicturePicker(most: Int, anyFile: Boolean, fileLimit: Int, picked: (List<SharedItem>) -> Unit): PicturePicker {
    val context = LocalContext.current
    val latest = rememberUpdatedState(picked)
    val limit = rememberUpdatedState(fileLimit)
    val scope = rememberCoroutineScope()
    // Read off the main thread: a file may come from a cloud drive, over the network.
    val read = { uris: List<android.net.Uri>, named: Boolean ->
        scope.launch {
            val items = withContext(Dispatchers.IO) { uris.take(maxOf(1, most)).mapNotNull { sharedItem(context, it, limit.value, named) } }
            if (items.isNotEmpty()) latest.value(items)
        }
        Unit
    }
    // The photo picker takes at least two at a time; one more than room is left trimmed off.
    val library = rememberLauncherForActivityResult(ActivityResultContracts.PickMultipleVisualMedia(maxOf(2, most))) { read(it, false) }
    val files = rememberLauncherForActivityResult(ActivityResultContracts.OpenMultipleDocuments()) { read(it, true) }
    val any = rememberUpdatedState(anyFile)
    return remember(library, files) {
        PicturePicker(
            library = { library.launch(PickVisualMediaRequest(ActivityResultContracts.PickVisualMedia.ImageOnly)) },
            files = { files.launch(if (any.value) arrayOf("*/*") else arrayOf("image/*")) },
            camera = null,
        )
    }
}

/**
 * What a content URI holds, as something to send: its name when `named` (a document's display name), its size, and
 * its bytes, read only when it's a picture by its first bytes (up to [PICTURE_READ_MAX], and only when `pictures`) or a
 * file of at most `limit` bytes. Never opened as anything but bytes. Null when it can't be read at all, or isn't
 * another app's content. Blocks: call it off the main thread.
 */
fun sharedItem(context: Context, uri: Uri, limit: Int, named: Boolean = true, pictures: Boolean = true): SharedItem? = runCatching {
    // Only another app's content: a file:// URI read in this process could name the app's own private files.
    if (uri.scheme != ContentResolver.SCHEME_CONTENT || uri.authority?.startsWith(context.packageName) == true) return@runCatching null
    val resolver = context.contentResolver
    var name: String? = null
    var size = -1L
    if (named) {
        resolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE), null, null, null)?.use { c ->
            if (c.moveToFirst()) {
                if (!c.isNull(0)) name = c.getString(0)
                if (!c.isNull(1)) size = c.getLong(1)
            }
        }
    }
    resolver.openInputStream(uri)?.use { input ->
        // What it is by its first bytes, never by the type the sending app gave it.
        val head = readAtMost(input, 15)
        val picture = pictureLike(head)
        val most = if (picture) PICTURE_READ_MAX else limit
        if ((picture && !pictures) || size > most) return@runCatching SharedItem(name, null, size, image = picture)
        val rest = if (head.size < 16) ByteArray(0) else readAtMost(input, most - head.size)
        val bytes = head + rest
        if (bytes.size > most) SharedItem(name, null, maxOf(size, bytes.size.toLong()), image = picture) else SharedItem(name, bytes, bytes.size.toLong(), image = picture)
    }
}.getOrNull()

/** Up to `most` + 1 bytes of `input`: one more than `most` says it's bigger, without reading the rest. */
private fun readAtMost(input: InputStream, most: Int): ByteArray {
    val out = ByteArrayOutputStream()
    val buffer = ByteArray(64 * 1024)
    while (out.size() <= most) {
        val n = input.read(buffer, 0, minOf(buffer.size, most + 1 - out.size()))
        if (n < 0) break
        out.write(buffer, 0, n)
    }
    return out.toByteArray()
}
