package ai.fleetlayer.mobile.ui

import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.ui.Modifier
import androidx.compose.ui.composed
import androidx.compose.ui.focus.FocusManager
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.platform.SoftwareKeyboardController

/**
 * A tap on a blank spot of what this is put on hides the keyboard, anywhere in the app (Nathan, 6 Dec 2026: "I have to
 * be able to tap somewhere else like in a blank spot to hide the keyboard"). It hears only taps nothing inside took: a
 * text field, a row, a button or a scroll keeps its own. Put on the app's frame, each sheet and the share sheet's
 * screen, each its own window.
 */
fun Modifier.hidesKeyboard(): Modifier = composed {
    val focus = LocalFocusManager.current
    val keyboard = LocalSoftwareKeyboardController.current
    pointerInput(focus, keyboard) { detectTapGestures { hideKeyboard(focus, keyboard) } }
}

/** Takes the focus from the text field that has it, and the keyboard down with it. */
fun hideKeyboard(focus: FocusManager, keyboard: SoftwareKeyboardController?) {
    focus.clearFocus()
    keyboard?.hide()
}

/**
 * Takes the focus from every text field, even one that would keep it, and the keyboard down: before the lock covers
 * the app, since on iOS a focused field is the system's own text view, drawn above anything Compose draws (sc-13466).
 */
fun letGoOfText(focus: FocusManager, keyboard: SoftwareKeyboardController?) {
    focus.clearFocus(force = true)
    keyboard?.hide()
}
