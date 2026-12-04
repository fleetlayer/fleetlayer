package ai.fleetlayer.mobile.ui

import androidx.compose.foundation.ScrollState
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Modifier
import androidx.compose.ui.composed
import kotlinx.coroutines.launch

/**
 * A tap on a screen's title bar takes its list back to the top, as a tap on the status bar does in the system's own
 * apps (which Compose on iOS doesn't get). Each screen has one: the list registers how to scroll ([ScrollsToTop]) and
 * the title bar runs it ([tapsToTop]).
 */
class TopTap internal constructor() {
    /** The newest wins (a sheet's form over the screen's list); the one under it comes back when it goes. */
    private val scrolls = mutableListOf<suspend () -> Unit>()
    internal val scroll: (suspend () -> Unit)? get() = scrolls.lastOrNull()
    internal fun add(go: suspend () -> Unit) { scrolls += go }
    internal fun remove(go: suspend () -> Unit) { scrolls.remove(go) }
}

internal val LocalTopTap = staticCompositionLocalOf<TopTap?> { null }

/** One screen's [TopTap]: around each screen of a stack and each tab's own screen. */
@Composable
fun TopTapScope(content: @Composable () -> Unit) {
    CompositionLocalProvider(LocalTopTap provides remember { TopTap() }, content = content)
}

@Composable
private fun Registers(key: Any, go: suspend () -> Unit) {
    val tap = LocalTopTap.current ?: return
    DisposableEffect(tap, key) {
        tap.add(go)
        onDispose { tap.remove(go) }
    }
}

/** This list is the screen's: a tap on the title bar scrolls it to its first item. */
@Composable
fun ScrollsToTop(list: LazyListState) = Registers(list) { list.animateScrollToItem(0) }

/** This scroll is the screen's: a tap on the title bar scrolls it to its top. */
@Composable
fun ScrollsToTop(scroll: ScrollState) = Registers(scroll) { scroll.animateScrollTo(0) }

/**
 * A list drawn bottom up (a transcript): its top is the oldest of what's held, the last item. [leave] runs first, so
 * a list that follows its newest item stops (older history loading on the way up would pull it back down).
 */
@Composable
fun ScrollsToOldest(list: LazyListState, leave: () -> Unit = {}) = Registers(list) {
    leave()
    val last = list.layoutInfo.totalItemsCount - 1
    if (last >= 0) list.animateScrollToItem(last)
}

/** The title bar's tap, which runs the screen's [ScrollsToTop]. Buttons in the bar keep their own taps. */
fun Modifier.tapsToTop(): Modifier = composed {
    val tap = LocalTopTap.current
    val scope = rememberCoroutineScope()
    if (tap == null) this else clickable(remember { MutableInteractionSource() }, indication = null) {
        tap.scroll?.let { go -> scope.launch { go() } }
    }
}
