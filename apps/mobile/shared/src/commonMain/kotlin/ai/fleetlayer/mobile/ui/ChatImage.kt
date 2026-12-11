package ai.fleetlayer.mobile.ui

import ai.fleetlayer.mobile.app.Folder
import ai.fleetlayer.mobile.core.ItemID
import ai.fleetlayer.mobile.core.Session
import ai.fleetlayer.mobile.core.ShownImage
import ai.fleetlayer.mobile.core.sha256
import androidx.compose.foundation.Image
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.VectorConverter
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.calculatePan
import androidx.compose.foundation.gestures.calculateZoom
import androidx.compose.foundation.layout.offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.geometry.lerp
import androidx.compose.ui.input.pointer.positionChange
import androidx.compose.ui.input.pointer.positionChanged
import androidx.compose.ui.input.pointer.util.VelocityTracker
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.positionOnScreen
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.toSize
import kotlin.math.hypot
import kotlin.math.roundToInt
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectTapGestures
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
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Popup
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
    val place = remember { PicturePlace() }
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
                        .picturePlace(place)
                        .graphicsLayer { alpha = if (open) 0f else 1f }
                        .clip(shape)
                        .clickable(remember { MutableInteractionSource() }, indication = null) { open = true },
                )
                // Inside the picture's own box, so opening it adds nothing to the column around it (sc-12545).
                if (open) {
                    // The chat's small picture at once, a sharper one for zooming when it's ready.
                    var large by remember { mutableStateOf<ImageBitmap?>(null) }
                    LaunchedEffect(Unit) { large = ImageShelf.bytes(key)?.let { drawPicture(it, 4096) } }
                    ImageLook(large ?: current, from = place.rect, corner = 12.dp, close = { open = false })
                }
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
}

/** Where a picture sits on the screen, so a look at it can grow from there and go back. */
class PicturePlace {
    var rect by mutableStateOf<Rect?>(null)
}

/** Keeps [place] up to date with where this picture is drawn on the screen. */
fun Modifier.picturePlace(place: PicturePlace): Modifier = onGloballyPositioned { place.rect = Rect(it.positionOnScreen(), it.size.toSize()) }

/**
 * An image on the whole screen. It grows from [from], its place in the chat (with [corner]'s rounding), over a background
 * that darkens, and goes back there when it closes. Pinch or double tap to zoom; drag it away (at its own size) or use
 * the back gesture to close it. With Reduce Motion it fades in and out in place.
 */
@Composable
fun ImageLook(image: ImageBitmap, from: Rect?, corner: Dp, close: () -> Unit) {
    val scope = rememberCoroutineScope()
    val still = remember { reduceMotion() }
    // 0 at its place in the chat, 1 on the whole screen.
    val shown = remember { Animatable(0f) }
    var drag by remember { mutableStateOf(Offset.Zero) }
    var scale by remember { mutableFloatStateOf(1f) }
    var pan by remember { mutableStateOf(Offset.Zero) }
    var closing by remember { mutableStateOf(false) }
    var origin by remember { mutableStateOf<Offset?>(null) }
    fun dismiss() {
        if (closing) return
        closing = true
        scale = 1f
        pan = Offset.Zero
        scope.launch {
            shown.animateTo(0f, if (still) tween(180) else spring(dampingRatio = 0.9f, stiffness = 420f, visibilityThreshold = 0.002f))
            close()
        }
    }
    LaunchedEffect(Unit) {
        shown.animateTo(1f, if (still) tween(200) else spring(dampingRatio = 0.86f, stiffness = 360f, visibilityThreshold = 0.002f))
    }
    val state = rememberNavigationEventState(currentInfo = NavigationEventInfo.None)
    NavigationBackHandler(state = state, isBackEnabled = !closing, onBackCompleted = { dismiss() })
    Popup(onDismissRequest = { dismiss() }, properties = sheetWindow()) {
        BoxWithConstraints(Modifier.fillMaxSize().onGloballyPositioned { origin = it.positionOnScreen() }) {
            val density = LocalDensity.current
            val w = constraints.maxWidth.toFloat()
            val h = constraints.maxHeight.toFloat()
            val ratio = image.width.coerceAtLeast(1).toFloat() / image.height.coerceAtLeast(1)
            val fit = if (w / h > ratio) Size(h * ratio, h) else Size(w, w / ratio)
            val full = Rect(Offset((w - fit.width) / 2, (h - fit.height) / 2), fit)
            // How far a drag has taken it, from none to enough to close; it shrinks a little as it goes.
            val away = (drag.getDistance() / (h * 0.45f)).coerceIn(0f, 1f)
            val shrink = 1f - 0.22f * away
            val dragged = Rect(
                Offset(full.center.x + drag.x - full.width * shrink / 2, full.center.y + drag.y - full.height * shrink / 2),
                Size(full.width * shrink, full.height * shrink),
            )
            // The spring overshoots a little past 1 (and past 0 on the way back): the rect may follow it, but the corner
            // rounding mustn't, since a negative corner throws in the middle of layout and takes the app down.
            val p = shown.value
            val settled = p.coerceIn(0f, 1f)
            val start = from?.let { place -> origin?.let { place.translate(-it) } }
            val grows = start != null && !still
            val rect = if (grows) lerp(start!!, dragged, p) else dragged
            Box(Modifier.fillMaxSize().graphicsLayer { alpha = settled * (1f - away) }.background(Color.Black))
            Box(
                Modifier
                    .offset { IntOffset(rect.left.roundToInt(), rect.top.roundToInt()) }
                    .size(with(density) { rect.width.toDp() }, with(density) { rect.height.toDp() })
                    .graphicsLayer {
                        alpha = if (grows) 1f else settled
                        clip = settled < 1f
                        shape = RoundedCornerShape(corner * (1f - settled))
                    },
            ) {
                Image(
                    image,
                    contentDescription = null,
                    contentScale = ContentScale.Crop,
                    modifier = Modifier.fillMaxSize().graphicsLayer {
                        scaleX = scale
                        scaleY = scale
                        translationX = pan.x
                        translationY = pan.y
                    },
                )
            }
            Box(
                Modifier
                    .fillMaxSize()
                    .semantics {
                        contentDescription = "Image"
                        customActions = listOf(CustomAccessibilityAction("Close") { dismiss(); true })
                    }
                    .pointerInput(Unit) {
                        detectTapGestures(
                            onDoubleTap = { at ->
                                if (closing) return@detectTapGestures
                                if (scale > 1f) {
                                    scale = 1f
                                    pan = Offset.Zero
                                } else {
                                    scale = 3f
                                    pan = (Offset(size.width / 2f, size.height / 2f) - at) * 2f
                                }
                            },
                        )
                    }
                    .pointerInput(Unit) {
                        awaitEachGesture {
                            val down = awaitFirstDown(requireUnconsumed = false)
                            if (closing) return@awaitEachGesture
                            val tracker = VelocityTracker()
                            tracker.addPosition(down.uptimeMillis, down.position)
                            var zooming = false
                            var dragging = false
                            var moved = Offset.Zero
                            do {
                                val event = awaitPointerEvent()
                                if (event.changes.count { it.pressed } > 1) zooming = true
                                when {
                                    zooming -> {
                                        scale = (scale * event.calculateZoom()).coerceIn(1f, 6f)
                                        pan = if (scale <= 1f) Offset.Zero else pan + event.calculatePan()
                                        event.changes.forEach { if (it.positionChanged()) it.consume() }
                                    }
                                    scale > 1f -> {
                                        pan += event.calculatePan()
                                        event.changes.forEach { if (it.positionChanged()) it.consume() }
                                    }
                                    else -> {
                                        val change = event.changes.first()
                                        tracker.addPosition(change.uptimeMillis, change.position)
                                        moved += change.positionChange()
                                        if (!dragging && moved.getDistance() > viewConfiguration.touchSlop) dragging = true
                                        if (dragging) {
                                            drag += change.positionChange()
                                            change.consume()
                                        }
                                    }
                                }
                            } while (event.changes.any { it.pressed })
                            if (scale < 1.02f) {
                                scale = 1f
                                pan = Offset.Zero
                            }
                            if (dragging) {
                                val velocity = tracker.calculateVelocity()
                                val fast = hypot(velocity.x, velocity.y) > 1200.dp.toPx()
                                if (drag.getDistance() > 110.dp.toPx() || fast) {
                                    dismiss()
                                } else {
                                    val back = drag
                                    scope.launch {
                                        Animatable(back, Offset.VectorConverter).animateTo(Offset.Zero, spring(dampingRatio = 0.8f, stiffness = 500f)) { drag = value }
                                    }
                                }
                            }
                        }
                    },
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
    val place = remember { PicturePlace() }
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
            .picturePlace(place)
            .graphicsLayer { alpha = if (open) 0f else 1f }
            .clip(shape)
            .background(colours.fillTertiary)
            .then(if (opens) Modifier.clickable(remember { MutableInteractionSource() }, indication = null) { if (image != null) open = true } else Modifier),
    ) {
        image?.let { Image(it, contentDescription = "Picture", contentScale = ContentScale.Crop, modifier = Modifier.fillMaxSize()) }
        // Inside the thumbnail's own box: beside it, the popup would be one more child of the row of pictures, whose
        // gap before it moved them all as it opened (sc-12545).
        val current = image
        if (open && current != null) {
            var large by remember { mutableStateOf<ImageBitmap?>(null) }
            LaunchedEffect(Unit) { large = chats.pictures.read(name)?.let { drawPicture(it, 4096) } }
            ImageLook(large ?: current, from = place.rect, corner = 10.dp, close = { open = false })
        }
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
