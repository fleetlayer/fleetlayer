package ai.fleetlayer.mobile.ui

import ai.fleetlayer.mobile.app.Folder
import ai.fleetlayer.mobile.core.ItemID
import ai.fleetlayer.mobile.core.Session
import ai.fleetlayer.mobile.core.ShownImage
import ai.fleetlayer.mobile.core.sha256
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.gestures.detectTransformGestures
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Popup
import androidx.compose.ui.window.PopupProperties
import androidx.navigationevent.NavigationEventInfo
import androidx.navigationevent.compose.NavigationBackHandler
import androidx.navigationevent.compose.rememberNavigationEventState
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.IO
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/**
 * Images the chat has drawn, kept while the app runs (at most 64 MB of them), and the bytes they came from, so an
 * image is fetched from the fleet once: held here (at most 32 MB of them) and kept in the phone's cache folder
 * ([disk], `images/<SHA-256 of its key>`, which the system may empty), as the iPhone app's `ImageShelf` keeps them.
 */
object ImageShelf {
    private val drawn = LinkedHashMap<String, ImageBitmap>()
    private var drawnCost = 0L
    private val bytes = LinkedHashMap<String, ByteArray>()
    private var bytesCost = 0L

    /** Where the bytes are kept on the phone, once the app has said (none for the made-up fleet's launch). */
    var disk: Folder? = null

    /** Writes to the disk, one at a time, off the main thread. */
    private val writing = CoroutineScope(SupervisorJob() + Dispatchers.IO.limitedParallelism(1))

    fun image(key: String): ImageBitmap? = drawn[key]?.also {
        drawn.remove(key)
        drawn[key] = it
    }

    fun keep(image: ImageBitmap, key: String) {
        drawn.remove(key)?.let { drawnCost -= cost(it) }
        drawn[key] = image
        drawnCost += cost(image)
        while (drawnCost > 64L shl 20 && drawn.size > 1) {
            val oldest = drawn.keys.first()
            drawnCost -= cost(drawn.remove(oldest)!!)
        }
    }

    /** An image's bytes, held here or kept on the phone; null when it hasn't been fetched yet. */
    suspend fun bytes(key: String): ByteArray? {
        bytes[key]?.let { return it }
        val disk = disk ?: return null
        val data = withContext(Dispatchers.IO) { disk.read(file(key)) } ?: return null
        hold(data, key)
        return data
    }

    /** Keeps an image's bytes, as just fetched. */
    fun keepBytes(data: ByteArray, key: String) {
        hold(data, key)
        val disk = disk ?: return
        writing.launch { disk.write(file(key), data) }
    }

    /** Forgets every image: the fleet that showed them was signed out of. */
    fun forget() {
        drawn.clear()
        drawnCost = 0
        bytes.clear()
        bytesCost = 0
        val disk = disk ?: return
        writing.launch { disk.delete() }
    }

    private fun hold(data: ByteArray, key: String) {
        bytes.remove(key)?.let { bytesCost -= it.size }
        bytes[key] = data
        bytesCost += data.size
        while (bytesCost > 32L shl 20 && bytes.size > 1) {
            val oldest = bytes.keys.first()
            bytesCost -= bytes.remove(oldest)!!.size
        }
    }

    private fun file(key: String): String = sha256(key.encodeToByteArray()).joinToString("") { (it.toInt() and 0xff).toString(16).padStart(2, '0') }

    private fun cost(image: ImageBitmap): Long = image.width.toLong() * image.height * 4
}

/** An image an agent shows in its message. Its place is a fixed height, so the chat doesn't jump when it arrives. */
@Composable
fun ChatImage(session: Session, agent: String?, item: ItemID, shown: ShownImage) {
    val chats = LocalModel.current.chats ?: return
    // The session by its ID as well as its tab: a new session in the same tab never shows an old one's image.
    val key = "${session.address}|${session.sessionId}|${agent ?: ""}|${item.offset}|${shown.path}"
    var image by remember(key) { mutableStateOf(ImageShelf.image(key)) }
    var failed by remember(key) { mutableStateOf(false) }
    var tries by remember(key) { mutableStateOf(0) }
    var open by remember { mutableStateOf(false) }
    LaunchedEffect(key, tries) {
        if (image != null) return@LaunchedEffect
        failed = false
        val data = ImageShelf.bytes(key) ?: chats.image(session, shown, item, agent)?.also { ImageShelf.keepBytes(it, key) }
        val drawnImage = data?.let { drawPicture(it, 1600) }
        if (drawnImage == null) {
            failed = true
            return@LaunchedEffect
        }
        ImageShelf.keep(drawnImage, key)
        image = drawnImage
    }
    Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(5.dp)) {
        val shape = RoundedCornerShape(12.dp)
        val current = image
        if (current != null) {
            BoxWithConstraints(Modifier.fillMaxWidth().height(220.dp)) {
                val ratio = current.width.toFloat() / current.height
                val width = minOf(maxWidth, maxHeight * ratio)
                val height = width / ratio
                Image(
                    current,
                    contentDescription = shown.caption.ifEmpty { "Image" },
                    contentScale = ContentScale.Fit,
                    modifier = Modifier
                        .size(width, height)
                        .clip(shape)
                        .clickable(remember { MutableInteractionSource() }, indication = null) { open = true },
                )
            }
        } else {
            Box(Modifier.fillMaxWidth().height(220.dp).background(colours.fillQuaternary, shape), contentAlignment = Alignment.Center) {
                if (failed) {
                    Row(
                        Modifier.clickable(remember { MutableInteractionSource() }, indication = null) { tries += 1 },
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Symbol(Symbols.arrowClockwise, colours.secondary, 15.dp)
                        Txt("Can't show this image", Type.footnote, colours.secondary, Modifier.padding(start = 6.dp))
                    }
                } else {
                    Spinner()
                }
            }
        }
        if (shown.caption.isNotEmpty()) Txt(shown.caption, Type.caption, colours.secondary)
    }
    val current = image
    if (open && current != null) {
        // The chat's small picture at once, a sharper one for zooming when it's ready.
        var large by remember { mutableStateOf<ImageBitmap?>(null) }
        LaunchedEffect(Unit) { large = ImageShelf.bytes(key)?.let { drawPicture(it, 4096) } }
        ImageLook(large ?: current, close = { open = false })
    }
}

/** An image on the whole screen: pinch or double tap to zoom, Done or the back gesture to close. */
@Composable
fun ImageLook(image: ImageBitmap, close: () -> Unit) {
    val state = rememberNavigationEventState(currentInfo = NavigationEventInfo.None)
    NavigationBackHandler(state = state, isBackEnabled = true, onBackCompleted = close)
    var scale by remember { mutableFloatStateOf(1f) }
    var offset by remember { mutableStateOf(Offset.Zero) }
    val scope = rememberCoroutineScope()
    Popup(onDismissRequest = close, properties = PopupProperties(focusable = true)) {
        Box(Modifier.fillMaxSize().background(Color.Black)) {
            Image(
                image,
                contentDescription = "Image",
                contentScale = ContentScale.Fit,
                modifier = Modifier
                    .fillMaxSize()
                    .pointerInput(Unit) {
                        detectTransformGestures { _, pan, zoom, _ ->
                            scale = (scale * zoom).coerceIn(1f, 6f)
                            offset = if (scale == 1f) Offset.Zero else offset + pan
                        }
                    }
                    .pointerInput(Unit) {
                        detectTapGestures(
                            onDoubleTap = { at ->
                                scope.launch {
                                    if (scale > 1f) {
                                        scale = 1f
                                        offset = Offset.Zero
                                    } else {
                                        scale = 3f
                                        offset = (Offset(size.width / 2f, size.height / 2f) - at) * 3f
                                    }
                                }
                            },
                        )
                    }
                    .graphicsLayer {
                        scaleX = scale
                        scaleY = scale
                        translationX = offset.x
                        translationY = offset.y
                    },
            )
            Txt(
                "Done",
                Type.body.copy(fontWeight = FontWeight.SemiBold),
                Color.White,
                Modifier
                    .statusBarsPadding()
                    .padding(start = 8.dp, top = 6.dp)
                    .clickable(remember { MutableInteractionSource() }, indication = null, onClick = close)
                    .padding(horizontal = 12.dp, vertical = 10.dp),
            )
        }
    }
}

/** One of a message's pictures, small. A tap shows it on the whole screen when it `opens`. */
@Composable
fun OutgoingThumb(name: String, side: Dp = 64.dp, opens: Boolean = false) {
    val chats = LocalModel.current.chats ?: return
    var image by remember(name) { mutableStateOf(ImageShelf.image("outgoing|$name")) }
    var open by remember { mutableStateOf(false) }
    LaunchedEffect(name) {
        if (image != null) return@LaunchedEffect
        val drawnImage = chats.pictures.read(name)?.let { drawPicture(it, 480) } ?: return@LaunchedEffect
        ImageShelf.keep(drawnImage, "outgoing|$name")
        image = drawnImage
    }
    val shape = RoundedCornerShape(10.dp)
    Box(
        Modifier
            .size(side)
            .clip(shape)
            .background(colours.fillTertiary)
            .then(if (opens) Modifier.clickable(remember { MutableInteractionSource() }, indication = null) { if (image != null) open = true } else Modifier),
    ) {
        image?.let { Image(it, contentDescription = "Picture", contentScale = ContentScale.Crop, modifier = Modifier.fillMaxSize()) }
    }
    val current = image
    if (open && current != null) {
        var large by remember { mutableStateOf<ImageBitmap?>(null) }
        LaunchedEffect(Unit) { large = chats.pictures.read(name)?.let { drawPicture(it, 4096) } }
        ImageLook(large ?: current, close = { open = false })
    }
}

/** A message's pictures in the conversation, before the session shows its own copy. */
@Composable
fun OutgoingRow(names: List<String>, modifier: Modifier = Modifier) {
    if (names.isEmpty()) return
    Row(modifier, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
        for (name in names) OutgoingThumb(name, side = 96.dp, opens = true)
    }
}
