@file:OptIn(ExperimentalForeignApi::class, BetaInteropApi::class)

package ai.fleetlayer.mobile.ui

import ai.fleetlayer.mobile.core.imageType
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asComposeImageBitmap
import kotlinx.cinterop.BetaInteropApi
import kotlinx.cinterop.ExperimentalForeignApi
import kotlinx.cinterop.addressOf
import kotlinx.cinterop.alloc
import kotlinx.cinterop.memScoped
import kotlinx.cinterop.ptr
import kotlinx.cinterop.reinterpret
import kotlinx.cinterop.usePinned
import kotlinx.cinterop.value
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.IO
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import org.jetbrains.skia.Bitmap
import org.jetbrains.skia.ColorAlphaType
import org.jetbrains.skia.ColorType
import org.jetbrains.skia.ImageInfo
import platform.CoreFoundation.CFDataRef
import platform.CoreFoundation.CFDictionaryCreateMutable
import platform.CoreFoundation.CFDictionaryGetValue
import platform.CoreFoundation.CFDictionaryRef
import platform.CoreFoundation.CFDictionarySetValue
import platform.CoreFoundation.CFNumberGetValue
import platform.CoreFoundation.CFNumberRef
import platform.CoreFoundation.CFRelease
import platform.CoreFoundation.CFRetain
import platform.CoreFoundation.CFStringRef
import platform.CoreFoundation.CFTypeRef
import platform.CoreFoundation.kCFBooleanFalse
import platform.CoreFoundation.kCFBooleanTrue
import platform.CoreFoundation.kCFNumberLongType
import platform.CoreFoundation.kCFTypeDictionaryKeyCallBacks
import platform.CoreFoundation.kCFTypeDictionaryValueCallBacks
import platform.CoreGraphics.CGBitmapContextCreate
import platform.CoreGraphics.CGColorSpaceCreateDeviceRGB
import platform.CoreGraphics.CGColorSpaceRelease
import platform.CoreGraphics.CGContextDrawImage
import platform.CoreGraphics.CGContextRelease
import platform.CoreGraphics.CGImageAlphaInfo
import platform.CoreGraphics.CGImageGetHeight
import platform.CoreGraphics.CGImageGetWidth
import platform.CoreGraphics.CGImageRef
import platform.CoreGraphics.CGImageRelease
import platform.CoreGraphics.CGRectMake
import platform.Foundation.CFBridgingRelease
import platform.Foundation.CFBridgingRetain
import platform.Foundation.NSData
import platform.Foundation.NSNumber
import platform.Foundation.NSURL
import platform.Foundation.create
import platform.Foundation.dataWithContentsOfURL
import platform.ImageIO.CGImageSourceCopyPropertiesAtIndex
import platform.ImageIO.CGImageSourceCreateThumbnailAtIndex
import platform.ImageIO.CGImageSourceCreateWithData
import platform.ImageIO.CGImageSourceGetCount
import platform.ImageIO.CGImageSourceGetType
import platform.ImageIO.CGImageSourceRef
import platform.ImageIO.kCGImagePropertyPixelHeight
import platform.ImageIO.kCGImagePropertyPixelWidth
import platform.ImageIO.kCGImageSourceCreateThumbnailFromImageAlways
import platform.ImageIO.kCGImageSourceCreateThumbnailWithTransform
import platform.ImageIO.kCGImageSourceShouldCache
import platform.ImageIO.kCGImageSourceShouldCacheImmediately
import platform.ImageIO.kCGImageSourceThumbnailMaxPixelSize
import platform.ImageIO.kCGImageSourceTypeIdentifierHint
import platform.PhotosUI.PHPickerConfiguration
import platform.PhotosUI.PHPickerFilter
import platform.PhotosUI.PHPickerResult
import platform.PhotosUI.PHPickerViewController
import platform.PhotosUI.PHPickerViewControllerDelegateProtocol
import platform.UIKit.UIApplication
import platform.UIKit.UIDocumentPickerDelegateProtocol
import platform.UIKit.UIDocumentPickerViewController
import platform.UIKit.UIImage
import platform.UIKit.UIImageJPEGRepresentation
import platform.UIKit.UIImagePNGRepresentation
import platform.UIKit.UIImagePickerController
import platform.UIKit.UIImagePickerControllerDelegateProtocol
import platform.UIKit.UIImagePickerControllerOriginalImage
import platform.UIKit.UIImagePickerControllerSourceType
import platform.UIKit.UINavigationControllerDelegateProtocol
import platform.UIKit.UIViewController
import platform.UIKit.UIWindow
import platform.UIKit.UIWindowScene
import platform.UniformTypeIdentifiers.UTTypeImage
import platform.darwin.NSObject
import platform.darwin.dispatch_async
import platform.darwin.dispatch_get_main_queue
import platform.posix.memcpy

/** One image is decoded at a time: a large one's working memory is never doubled by its neighbour's. */
private val turn = Mutex()

private val KINDS = mapOf("png" to "public.png", "jpeg" to "public.jpeg", "gif" to "com.compuserve.gif", "webp" to "org.webmproject.webp")

internal actual suspend fun drawPicture(bytes: ByteArray, side: Int): ImageBitmap? = withContext(Dispatchers.IO) {
    turn.withLock { draw(bytes, side) }
}

private fun draw(bytes: ByteArray, side: Int): ImageBitmap? {
    val kind = imageType(bytes) ?: return null
    val uti = KINDS[kind] ?: return null
    return withSource(bytes, uti) { source ->
        // The decoder is told the one kind to try, and must agree that's what it found.
        val found = CGImageSourceGetType(source)?.let { CFBridgingRelease(CFRetain(it)) as? String }
        if (found != uti) return@withSource null
        val (width, height) = pixels(source) ?: return@withSource null
        if (width <= 0 || height <= 0 || width > 30_000 || height > 30_000 || width.toLong() * height > PIXELS_MAX) return@withSource null
        thumbnail(source, side)?.let { image ->
            try {
                bitmap(image)
            } finally {
                CGImageRelease(image)
            }
        }
    }
}

actual suspend fun shrinkPicture(bytes: ByteArray, most: Int): ByteArray? = withContext(Dispatchers.IO) {
    turn.withLock {
        withSource(bytes, hint = null) { source ->
            if (CGImageSourceGetCount(source) == 0uL) return@withSource null
            for ((side, quality) in SHRINK_STEPS) {
                val image = thumbnail(source, side) ?: return@withSource null
                val jpeg = try {
                    UIImageJPEGRepresentation(UIImage.imageWithCGImage(image), quality)?.toByteArray()
                } finally {
                    CGImageRelease(image)
                }
                if (jpeg == null) return@withSource null
                if (jpeg.size <= most) return@withSource jpeg
            }
            null
        }
    }
}

actual suspend fun shrinkIcon(bytes: ByteArray): ByteArray? = withContext(Dispatchers.IO) {
    if (imageType(bytes) == null) return@withContext null
    turn.withLock {
        withSource(bytes, hint = null) { source ->
            if (CGImageSourceGetCount(source) == 0uL) return@withSource null
            val (width, height) = pixels(source) ?: return@withSource null
            if (width <= 0 || height <= 0 || width.toLong() * height > PIXELS_MAX) return@withSource null
            val image = thumbnail(source, 192) ?: return@withSource null
            try {
                UIImagePNGRepresentation(UIImage.imageWithCGImage(image))?.toByteArray()
            } finally {
                CGImageRelease(image)
            }
        }
    }
}

private fun <T> withSource(bytes: ByteArray, hint: String?, use: (CGImageSourceRef) -> T?): T? {
    if (bytes.isEmpty()) return null
    val data = bytes.toNSData()
    @Suppress("UNCHECKED_CAST")
    val cfData = CFBridgingRetain(data) as CFDataRef?
    val options = dictionary(
        buildList {
            add(kCGImageSourceShouldCache to kCFBooleanFalse)
            if (hint != null) add(kCGImageSourceTypeIdentifierHint to CFBridgingRetain(hint))
        },
    )
    val source = CGImageSourceCreateWithData(cfData, options)
    CFRelease(options)
    cfData?.let { CFRelease(it) }
    source ?: return null
    return try {
        use(source)
    } finally {
        CFRelease(source)
    }
}

/** An image's size in pixels, as its file says, without decoding it. */
private fun pixels(source: CGImageSourceRef): Pair<Int, Int>? {
    val properties: CFDictionaryRef = CGImageSourceCopyPropertiesAtIndex(source, 0uL, null) ?: return null
    try {
        fun number(key: CFStringRef?): Int? {
            val value: CFNumberRef = CFDictionaryGetValue(properties, key)?.reinterpret() ?: return null
            return memScoped {
                val out = alloc<kotlinx.cinterop.LongVar>()
                if (CFNumberGetValue(value, kCFNumberLongType, out.ptr)) out.value.toInt() else null
            }
        }
        val width = number(kCGImagePropertyPixelWidth) ?: return null
        val height = number(kCGImagePropertyPixelHeight) ?: return null
        return width to height
    } finally {
        CFRelease(properties)
    }
}

/** The image made to fit `side` pixels a side, turned the way its file says, decoded now. */
private fun thumbnail(source: CGImageSourceRef, side: Int): CGImageRef? {
    val number = CFBridgingRetain(NSNumber(int = side))
    val options = dictionary(
        listOf(
            kCGImageSourceCreateThumbnailFromImageAlways to kCFBooleanTrue,
            kCGImageSourceCreateThumbnailWithTransform to kCFBooleanTrue,
            kCGImageSourceShouldCacheImmediately to kCFBooleanTrue,
            kCGImageSourceThumbnailMaxPixelSize to number,
        ),
    )
    val image = CGImageSourceCreateThumbnailAtIndex(source, 0uL, options)
    CFRelease(options)
    return image
}

/** A CoreFoundation dictionary of these keys and values; values made with `CFBridgingRetain` are released into it. */
private fun dictionary(pairs: List<Pair<CFStringRef?, CFTypeRef?>>): CFDictionaryRef? {
    val dictionary = CFDictionaryCreateMutable(null, pairs.size.toLong(), kCFTypeDictionaryKeyCallBacks.ptr, kCFTypeDictionaryValueCallBacks.ptr)
    for ((key, value) in pairs) {
        CFDictionarySetValue(dictionary, key, value)
        // The dictionary holds its own reference now; a retained bridge is let go (the CF constants aren't counted).
        if (value != null && value != kCFBooleanTrue && value != kCFBooleanFalse) CFRelease(value)
    }
    return dictionary
}

/** A decoded image's pixels, as a bitmap Compose draws. */
private fun bitmap(image: CGImageRef): ImageBitmap? {
    val width = CGImageGetWidth(image).toInt()
    val height = CGImageGetHeight(image).toInt()
    if (width <= 0 || height <= 0) return null
    val pixels = ByteArray(width * height * 4)
    val drawn = pixels.usePinned { pinned ->
        val space = CGColorSpaceCreateDeviceRGB()
        val context = CGBitmapContextCreate(
            pinned.addressOf(0), width.toULong(), height.toULong(), 8u, (width * 4).toULong(), space,
            CGImageAlphaInfo.kCGImageAlphaPremultipliedLast.value,
        )
        CGColorSpaceRelease(space)
        if (context == null) return@usePinned false
        CGContextDrawImage(context, CGRectMake(0.0, 0.0, width.toDouble(), height.toDouble()), image)
        CGContextRelease(context)
        true
    }
    if (!drawn) return null
    val bitmap = Bitmap()
    bitmap.allocPixels(ImageInfo(width, height, ColorType.RGBA_8888, ColorAlphaType.PREMUL))
    bitmap.installPixels(pixels)
    bitmap.setImmutable()
    return bitmap.asComposeImageBitmap()
}

internal fun ByteArray.toNSData(): NSData = usePinned { NSData.create(bytes = it.addressOf(0), length = size.toULong()) }

internal fun NSData.toByteArray(): ByteArray {
    val out = ByteArray(length.toInt())
    if (out.isNotEmpty()) out.usePinned { memcpy(it.addressOf(0), bytes, length) }
    return out
}

// Picking

/** The screen to present a picker over: the key window's, or what it presents. */
private fun presenter(): UIViewController? {
    var top: UIViewController? = null
    for (scene in UIApplication.sharedApplication.connectedScenes) {
        val windows = (scene as? UIWindowScene)?.windows ?: continue
        for (window in windows) {
            val w = window as? UIWindow ?: continue
            if (w.isKeyWindow()) top = w.rootViewController
        }
        if (top == null) top = (windows.firstOrNull() as? UIWindow)?.rootViewController
    }
    while (top?.presentedViewController != null) top = top.presentedViewController
    return top
}

/** Holds the pickers' delegates, which the pickers themselves only hold weakly. */
private class Pickers(var most: Int, var picked: (List<ByteArray>) -> Unit) {
    private val library = object : NSObject(), PHPickerViewControllerDelegateProtocol {
        override fun picker(picker: PHPickerViewController, didFinishPicking: List<*>) {
            picker.dismissViewControllerAnimated(true, null)
            val results = didFinishPicking.filterIsInstance<PHPickerResult>()
            if (results.isEmpty()) return
            val out = arrayOfNulls<ByteArray>(results.size)
            var left = results.size
            results.forEachIndexed { i, result ->
                // The picture as it's kept (a HEIC stays one): it's made into a JPEG when it's kept for sending.
                result.itemProvider.loadDataRepresentationForTypeIdentifier(UTTypeImage.identifier) { data, _ ->
                    val bytes = data?.toByteArray()
                    dispatch_async(dispatch_get_main_queue()) {
                        out[i] = bytes
                        left -= 1
                        if (left == 0) picked(out.filterNotNull())
                    }
                }
            }
        }
    }

    private val files = object : NSObject(), UIDocumentPickerDelegateProtocol {
        override fun documentPicker(controller: UIDocumentPickerViewController, didPickDocumentsAtURLs: List<*>) {
            val urls = didPickDocumentsAtURLs.filterIsInstance<NSURL>().take(most)
            picked(urls.mapNotNull { NSData.dataWithContentsOfURL(it)?.toByteArray() })
        }
    }

    private val camera = object : NSObject(), UIImagePickerControllerDelegateProtocol, UINavigationControllerDelegateProtocol {
        override fun imagePickerController(picker: UIImagePickerController, didFinishPickingMediaWithInfo: Map<Any?, *>) {
            val image = didFinishPickingMediaWithInfo[UIImagePickerControllerOriginalImage] as? UIImage
            picker.dismissViewControllerAnimated(true, null)
            image?.let { UIImageJPEGRepresentation(it, 0.9) }?.toByteArray()?.let { picked(listOf(it)) }
        }

        override fun imagePickerControllerDidCancel(picker: UIImagePickerController) {
            picker.dismissViewControllerAnimated(true, null)
        }
    }

    fun openLibrary() {
        val configuration = PHPickerConfiguration()
        configuration.selectionLimit = most.toLong()
        configuration.filter = PHPickerFilter.imagesFilter
        val picker = PHPickerViewController(configuration)
        picker.delegate = library
        presenter()?.presentViewController(picker, animated = true, completion = null)
    }

    fun openFiles() {
        val picker = UIDocumentPickerViewController(forOpeningContentTypes = listOf(UTTypeImage), asCopy = true)
        picker.allowsMultipleSelection = most > 1
        picker.delegate = files
        presenter()?.presentViewController(picker, animated = true, completion = null)
    }

    fun openCamera() {
        val picker = UIImagePickerController()
        picker.sourceType = UIImagePickerControllerSourceType.UIImagePickerControllerSourceTypeCamera
        picker.delegate = camera
        presenter()?.presentViewController(picker, animated = true, completion = null)
    }
}

@Composable
internal actual fun rememberPicturePicker(most: Int, picked: (List<ByteArray>) -> Unit): PicturePicker {
    val latest = rememberUpdatedState(picked)
    val pickers = remember { Pickers(most) { latest.value(it) } }
    pickers.most = maxOf(1, most)
    return remember(pickers) {
        val hasCamera = UIImagePickerController.isSourceTypeAvailable(UIImagePickerControllerSourceType.UIImagePickerControllerSourceTypeCamera)
        PicturePicker(library = pickers::openLibrary, files = pickers::openFiles, camera = if (hasCamera) pickers::openCamera else null)
    }
}
