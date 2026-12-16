package ai.fleetlayer.mobile.ui

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.CubicBezierEasing
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.unit.dp
import androidx.navigationevent.NavigationEventInfo
import androidx.navigationevent.NavigationEventTransitionState
import androidx.navigationevent.compose.NavigationBackHandler
import androidx.navigationevent.compose.rememberNavigationEventState
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.launch

/**
 * One tab's stack of screens over its first one, as a navigation stack has them: a screen is pushed in from the
 * trailing edge and goes back the same way, by its back button, the edge swipe on iOS (which follows the finger) or
 * the system back on Android. Reduce Motion doesn't change it: turning off the app's own Animations does.
 */
@Stable
class Navigator<R : Any>(private val scope: CoroutineScope) {
    /** The screens over the first one, bottom to top. */
    val entries = mutableStateListOf<R>()

    /** How far the top screen has slid off towards the trailing edge, from 0 to 1. */
    internal val offset = Animatable(0f)

    /** No sliding: the app's own setting for no animations. */
    var still by mutableStateOf(false)

    val top: R? get() = entries.lastOrNull()

    fun push(entry: R) {
        scope.launch {
            if (still) {
                entries += entry
                return@launch
            }
            offset.snapTo(1f)
            entries += entry
            offset.animateTo(0f, tween(420, easing = SLIDE))
        }
    }

    fun pop() {
        if (entries.isEmpty()) return
        scope.launch {
            if (!still) offset.animateTo(1f, tween(320, easing = SLIDE))
            entries.removeAt(entries.lastIndex)
            offset.snapTo(0f)
        }
    }

    /** Puts `entry` in place of the top screen, sliding it in as a push does (the next item after an answer). */
    fun replace(entry: R) {
        if (entries.isEmpty()) return push(entry)
        scope.launch {
            if (!still) offset.snapTo(1f)
            entries[entries.lastIndex] = entry
            if (!still) offset.animateTo(0f, tween(420, easing = SLIDE))
        }
    }

    /** Back to the first screen at once. */
    fun clear() {
        entries.clear()
        scope.launch { offset.snapTo(0f) }
    }

    internal suspend fun follow(progress: Float) = offset.snapTo(progress.coerceIn(0f, 1f))

    internal fun settle(back: Boolean) {
        scope.launch {
            if (back) {
                offset.animateTo(1f, tween(220, easing = SLIDE))
                if (entries.isNotEmpty()) entries.removeAt(entries.lastIndex)
                offset.snapTo(0f)
            } else {
                offset.animateTo(0f, tween(220, easing = SLIDE))
            }
        }
    }

    private companion object {
        val SLIDE = CubicBezierEasing(0.2f, 0.9f, 0.25f, 1f)
    }
}

@Composable
fun <R : Any> rememberNavigator(): Navigator<R> {
    val scope = rememberCoroutineScope()
    return remember { Navigator(scope) }
}

/** Draws a navigator's first screen and the ones pushed over it, and takes the back gesture while there are any. */
@Composable
fun <R : Any> NavigationStack(navigator: Navigator<R>, root: @Composable () -> Unit, screen: @Composable (R) -> Unit) {
    val state = rememberNavigationEventState(currentInfo = NavigationEventInfo.None)
    NavigationBackHandler(
        state = state,
        isBackEnabled = navigator.entries.isNotEmpty(),
        onBackCancelled = { navigator.settle(back = false) },
        onBackCompleted = { navigator.settle(back = true) },
    )
    LaunchedEffect(state) {
        snapshotFlow { state.transitionState }.collect { transition ->
            if (transition is NavigationEventTransitionState.InProgress) navigator.follow(transition.latestEvent.progress)
        }
    }
    BoxWithConstraints(Modifier.fillMaxSize()) {
        val width = constraints.maxWidth.toFloat()
        val layers: List<R?> = listOf<R?>(null) + navigator.entries
        val offset = navigator.offset.value
        layers.forEachIndexed { index, entry ->
            val depth = layers.lastIndex - index
            val modifier = when (depth) {
                // The top screen slides with the gesture, with a shadow along its leading edge.
                0 -> if (index == 0) {
                    Modifier
                } else {
                    Modifier.graphicsLayer { translationX = offset * width }.shadow(if (offset > 0f) 12.dp else 0.dp, clip = false)
                }
                // The one under it moves a third as far and is dimmed until it's uncovered.
                1 -> Modifier.graphicsLayer { translationX = -(1 - offset) * width * 0.3f }
                // Kept, so each screen comes back as it was left, but not drawn.
                else -> Modifier.graphicsLayer { alpha = 0f }
            }
            // A pushed screen takes every touch on it, so a tap on a spot with nothing to press (the strip under the
            // message box) can't reach the list underneath and open one of its rows.
            Box(modifier.fillMaxSize().then(if (index > 0) Modifier.takesTouches() else Modifier)) {
                TopTapScope(showing = depth == 0) { if (entry == null) root() else screen(entry) }
                if (depth == 1) Box(Modifier.fillMaxSize().background(Color.Black.copy(alpha = 0.1f * (1 - offset))))
            }
        }
    }
}

/** Joins every touch on it without consuming any, so the screen's own controls still get them and none goes past. */
private fun Modifier.takesTouches(): Modifier = pointerInput(Unit) {
    awaitPointerEventScope { while (true) awaitPointerEvent() }
}
