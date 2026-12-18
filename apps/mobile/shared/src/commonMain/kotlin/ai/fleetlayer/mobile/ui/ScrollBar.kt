package ai.fleetlayer.mobile.ui

import ai.fleetlayer.mobile.core.DisplayClock
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.ScrollState
import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.detectDragGesturesAfterLongPress
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

/**
 * Where a scroll is and how much of it shows, as the bar draws it: `at` from 0 (the top) to 1 (the end), `shown` the
 * share of the whole that's on screen. Null when everything fits.
 */
internal data class ScrollPlace(val at: Float, val shown: Float)

/**
 * The system's scroll indicator (sc-11427), which Compose doesn't draw on the iPhone: a thin bar at the right edge
 * while the screen scrolls, fading a moment after it stops. While it shows, a press held on it grabs it, and dragging
 * then moves through the whole page at once (Nathan, 8 Dec 2026: "I can't tap and hold it to scroll up and down the
 * page quickly"). Until it's grabbed, a touch there scrolls the page as ever.
 */
@Composable
private fun BoxScope.ScrollBar(
    place: () -> ScrollPlace?,
    scrolling: Boolean,
    top: Dp,
    bottom: Dp,
    /** Moves the page to a place from 0 to 1, as the bar is dragged. */
    go: suspend (Float) -> Unit,
) {
    var grabbed by remember { mutableStateOf(false) }
    var lingering by remember { mutableStateOf(false) }
    LaunchedEffect(scrolling, grabbed) {
        if (scrolling || grabbed) {
            lingering = true
        } else {
            delay(LINGER_MS)
            lingering = false
        }
    }
    // The pictures of the app (`-frozen`) never show it: it lingers 0.9 s and then fades, and a picture taken in that
    // time had it (iPhone build 6427's composer-long, sc-12932). It shows only while a finger moves the page anyway.
    if (DisplayClock.fixed != null) return
    val now = place()
    val visible = now != null && (scrolling || grabbed || lingering)
    val alpha by animateFloatAsState(if (visible) 1f else 0f, tween(if (visible) 120 else 300))
    val width by animateDpAsState(if (grabbed) 7.dp else 3.dp, tween(120))
    if (now == null) return
    val scope = rememberCoroutineScope()
    val haptics = LocalHapticFeedback.current
    val density = LocalDensity.current
    BoxWithConstraints(
        Modifier
            .align(Alignment.TopEnd)
            .fillMaxHeight()
            .padding(top = top, bottom = bottom)
            .width(TOUCH_WIDTH),
    ) {
        val track = with(density) { maxHeight.toPx() }
        // A track too short for the bar's shortest has none (sc-13335): the screen is mostly keyboard or header then.
        val (thumb, thumbTop) = thumbOn(track, with(density) { MIN_THUMB.toPx() }, now) ?: return@BoxWithConstraints
        // The gesture reads them as they are now: restarting it as the page moves would drop the drag.
        val sizes by rememberUpdatedState(Triple(track, thumb, thumbTop))
        Box(
            Modifier
                .fillMaxHeight()
                .width(TOUCH_WIDTH)
                // Only a bar that shows can be grabbed: a still screen's right edge is the rows' as ever.
                .then(
                    if (!visible) {
                        Modifier
                    } else {
                        Modifier.pointerInput(Unit) {
                            var start = 0f
                            var from = 0f
                            detectDragGesturesAfterLongPress(
                                onDragStart = { offset ->
                                    val (track, thumb, thumbTop) = sizes
                                    grabbed = true
                                    haptics.performHapticFeedback(HapticFeedbackType.LongPress)
                                    start = offset.y
                                    // A press beside the bar takes it there, as the system's does.
                                    val current = place()?.at ?: 0f
                                    from = if (offset.y in thumbTop..(thumbTop + thumb)) current else ((offset.y - thumb / 2) / (track - thumb).coerceAtLeast(1f)).coerceIn(0f, 1f)
                                    scope.launch { go(from) }
                                },
                                onDragEnd = { grabbed = false },
                                onDragCancel = { grabbed = false },
                                onDrag = { change, _ ->
                                    val (track, thumb, _) = sizes
                                    change.consume()
                                    val room = (track - thumb).coerceAtLeast(1f)
                                    val to = (from + (change.position.y - start) / room).coerceIn(0f, 1f)
                                    scope.launch { go(to) }
                                },
                            )
                        }
                    },
                ),
        ) {
            Box(
                Modifier
                    .align(Alignment.TopEnd)
                    .padding(end = 3.dp)
                    .offset { androidx.compose.ui.unit.IntOffset(0, thumbTop.toInt()) }
                    .width(width)
                    .height(with(density) { thumb.toDp() })
                    .graphicsLayer { this.alpha = alpha }
                    .background(colours.label.copy(alpha = 0.35f), RoundedCornerShape(50)),
            )
        }
    }
}

/** The bar for a list ([LazyListState]); `reversed` for one drawn bottom up, as a conversation is. */
@Composable
fun BoxScope.ScrollBar(list: LazyListState, top: Dp = 0.dp, bottom: Dp = 0.dp, reversed: Boolean = false) {
    ScrollBar(
        place = { list.place()?.let { if (reversed) it.copy(at = 1f - it.at) else it } },
        scrolling = list.isScrollInProgress,
        top = top,
        bottom = bottom,
    ) { to -> list.scrollToFraction(if (reversed) 1f - to else to) }
}

/** The bar for a page that scrolls as one ([ScrollState]). */
@Composable
fun BoxScope.ScrollBar(scroll: ScrollState, top: Dp = 0.dp, bottom: Dp = 0.dp) {
    ScrollBar(
        place = { scrollPlace(scroll.value, scroll.maxValue, scroll.viewportSize) },
        scrolling = scroll.isScrollInProgress,
        top = top,
        bottom = bottom,
    ) { to -> scroll.scrollTo((to * scroll.maxValue).toInt()) }
}

/**
 * The bar's length and top on a track `track` px tall: its share of the track, never shorter than `min` px. Null when
 * the track is shorter than that: no bar fits (sc-13335, where `coerceIn(min, track)` threw mid-layout and closed the
 * app).
 */
internal fun thumbOn(track: Float, min: Float, place: ScrollPlace): Pair<Float, Float>? {
    if (track < min || track <= 0f) return null
    val thumb = (track * place.shown).coerceIn(min, track)
    return thumb to (track - thumb) * place.at
}

/** A page's place from how far it's scrolled, how far it can, and how tall its window is. Null when it all fits. */
internal fun scrollPlace(value: Int, max: Int, viewport: Int): ScrollPlace? =
    if (max <= 0 || viewport <= 0) null else ScrollPlace((value.toFloat() / max).coerceIn(0f, 1f), viewport.toFloat() / (viewport + max))

/**
 * A list's place, from the rows on screen: their average height stands for the rest, which aren't measured. Null when
 * everything fits.
 */
internal fun LazyListState.place(): ScrollPlace? {
    val info = layoutInfo
    val rows = info.visibleItemsInfo
    if (rows.isEmpty() || info.totalItemsCount == 0) return null
    val viewport = (info.viewportEndOffset - info.viewportStartOffset).toFloat()
    val average = rows.sumOf { it.size }.toFloat() / rows.size
    val whole = average * info.totalItemsCount + info.beforeContentPadding + info.afterContentPadding
    if (whole <= viewport + 1f) return null
    val scrolled = firstVisibleItemIndex * average + firstVisibleItemScrollOffset
    return ScrollPlace((scrolled / (whole - viewport)).coerceIn(0f, 1f), (viewport / whole).coerceIn(0f, 1f))
}

/** Scrolls a list to a place from 0 to 1, by the same average the bar is drawn with. */
internal suspend fun LazyListState.scrollToFraction(to: Float) {
    val info = layoutInfo
    val rows = info.visibleItemsInfo
    if (rows.isEmpty() || info.totalItemsCount == 0) return
    val viewport = (info.viewportEndOffset - info.viewportStartOffset).toFloat()
    val average = (rows.sumOf { it.size }.toFloat() / rows.size).coerceAtLeast(1f)
    val whole = average * info.totalItemsCount + info.beforeContentPadding + info.afterContentPadding
    val target = (to * (whole - viewport)).coerceAtLeast(0f)
    val index = (target / average).toInt().coerceIn(0, info.totalItemsCount - 1)
    scrollToItem(index, (target - index * average).toInt())
}

/** How long the bar stays after the page stops, as the system's does. */
private const val LINGER_MS = 900L

/** The strip at the right edge a held press grabs the bar in. */
private val TOUCH_WIDTH = 28.dp

/** The bar's shortest, however long the page. */
private val MIN_THUMB = 36.dp
