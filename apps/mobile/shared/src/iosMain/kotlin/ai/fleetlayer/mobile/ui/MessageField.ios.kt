package ai.fleetlayer.mobile.ui

import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.ExperimentalComposeUiApi
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.focusTarget
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.Color
import androidx.compose.foundation.layout.height
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.UIKitInteropInteractionMode
import androidx.compose.ui.viewinterop.UIKitInteropProperties
import androidx.compose.ui.viewinterop.UIKitView
import kotlinx.cinterop.BetaInteropApi
import kotlinx.cinterop.CValue
import kotlinx.cinterop.ExperimentalForeignApi
import kotlinx.cinterop.ObjCSignatureOverride
import kotlinx.cinterop.readValue
import kotlinx.cinterop.useContents
import platform.CoreGraphics.CGRectMake
import platform.CoreGraphics.CGRectZero
import platform.CoreGraphics.CGPointMake
import platform.CoreGraphics.CGSizeMake
import platform.UIKit.UIColor
import platform.UIKit.UIEdgeInsetsMake
import platform.UIKit.UIFont
import platform.UIKit.UIFontTextStyleBody
import platform.UIKit.UILabel
import platform.UIKit.UITextView
import platform.UIKit.UITextViewDelegateProtocol
import platform.UIKit.UIView
import platform.UIKit.setAccessibilityLabel
import platform.UIKit.setIsAccessibilityElement
import platform.Foundation.NSRange
import platform.Foundation.setValue
import platform.darwin.NSObject
import platform.darwin.dispatch_async
import platform.darwin.dispatch_get_main_queue
import kotlin.math.abs
import kotlin.math.max
import kotlin.math.min

/** The most lines the box grows to before it scrolls. */
private const val LINES = 6

/** The space around the words inside the rounded box: the text view's own, so a tap anywhere in the box lands in it. */
private const val INSET_V = 8.0
private const val INSET_H = 14.0
private const val CORNER = 19.0

/**
 * The message box as a UIKit text view (sc-10158). Compose draws its own text and re-implements iOS's text input over
 * it, and on iOS 27 pasting into that put nothing in the box; a `UITextView` gets paste, the edit menu, dictation,
 * autocorrect and selection from iOS itself. Compose still decides its height (as many lines as are typed, up to
 * six) and its focus: the app's "a tap outside hides the keyboard" clears Compose's focus, which ends the editing here.
 */
@OptIn(ExperimentalForeignApi::class, ExperimentalComposeUiApi::class)
@Composable
internal actual fun MessageField(text: String, change: (String) -> Unit, modifier: Modifier, hint: String, diverts: (String, String) -> Boolean, bare: Boolean) {
    val changed by rememberUpdatedState(change)
    val diverted by rememberUpdatedState(diverts)
    val focusManager = LocalFocusManager.current
    val focus = remember { FocusRequester() }
    var focused by remember { mutableStateOf(false) }
    val box = remember { MessageBox() }
    var height by remember { mutableStateOf(box.least) }
    val typing = remember { Typing(box) }
    typing.changed = { changed(it) }
    typing.diverts = { old, new -> diverted(old, new) }
    typing.began = {
        // Tapped into: Compose's focus follows, so a tap outside the box ends the editing.
        if (!focused) {
            // Not yet attached to the layout (the first frame): the next tap catches up.
            try {
                focus.requestFocus()
            } catch (_: IllegalStateException) {
            }
        }
    }
    typing.ended = { if (focused) focusManager.clearFocus() }
    box.onHeight = { height = it }
    // Bare: the box around it draws the fill and the corners.
    val look = Look(if (bare) Color.Transparent else colours.field, colours.label, colours.tertiary, colours.accent)
    UIKitView(
        factory = {
            box.words.delegate = typing
            box
        },
        modifier = modifier
            .height(height.dp)
            .focusRequester(focus)
            .onFocusChanged {
                if (focused && !it.isFocused) box.words.resignFirstResponder()
                focused = it.isFocused
            }
            .focusTarget(),
        update = { it.show(text, look, hint) },
        // Above Compose's drawing, not under a hole cut in it: the rounded box's corners then show the bar around it,
        // not the window behind the app.
        // Touches go straight to the text view (no wait to see whether they scroll the chat): its own selection
        // dragging, caret moves and scrolling.
        properties = UIKitInteropProperties(
            interactionMode = UIKitInteropInteractionMode.NonCooperative,
            isNativeAccessibilityEnabled = true,
            placedAsOverlay = true,
        ),
    )
}

/** The colours the box takes from the app's, which change with dark mode. */
private data class Look(val field: Color, val label: Color, val hint: Color, val accent: Color)

internal fun Color.ui(): UIColor = UIColor.colorWithRed(red.toDouble(), green.toDouble(), blue.toDouble(), alpha.toDouble())

/** What the text view tells: each change of its words, and when editing starts and ends. */
@OptIn(ExperimentalForeignApi::class)
private class Typing(val box: MessageBox) : NSObject(), UITextViewDelegateProtocol {
    var changed: (String) -> Unit = {}
    var began: () -> Unit = {}
    var ended: () -> Unit = {}
    var diverts: (String, String) -> Boolean = { _, _ -> false }

    /** A change that goes elsewhere (a long paste, as a file) is told and never made: the box keeps its words. */
    @ObjCSignatureOverride
    override fun textView(textView: UITextView, shouldChangeTextInRange: CValue<NSRange>, replacementText: String): Boolean {
        val old = textView.text
        val new = shouldChangeTextInRange.useContents {
            val from = location.toInt().coerceIn(0, old.length)
            old.substring(0, from) + replacementText + old.substring((from + length.toInt()).coerceAtMost(old.length))
        }
        if (!diverts(old, new)) return true
        changed(new)
        return false
    }

    @ObjCSignatureOverride
    override fun textViewDidChange(textView: UITextView) {
        box.typed()
        changed(textView.text)
    }

    @ObjCSignatureOverride
    override fun textViewDidBeginEditing(textView: UITextView) = began()

    @ObjCSignatureOverride
    override fun textViewDidEndEditing(textView: UITextView) = ended()

    @ObjCSignatureOverride
    override fun textViewDidChangeSelection(textView: UITextView) {
        dispatch_async(dispatch_get_main_queue()) { box.settle() }
    }
}

/** The rounded box, the text view in it, and the hint shown while it's empty. */
@OptIn(ExperimentalForeignApi::class, BetaInteropApi::class)
private class MessageBox : UIView(frame = CGRectZero.readValue()) {
    val words = UITextView(frame = CGRectZero.readValue(), textContainer = null)
    val hint = UILabel(frame = CGRectZero.readValue())
    var onHeight: (Double) -> Unit = {}
    private var reported = 0.0
    private var look: Look? = null

    init {
        val font = UIFont.preferredFontForTextStyle(UIFontTextStyleBody)
        words.font = font
        words.adjustsFontForContentSizeCategory = true
        words.backgroundColor = UIColor.clearColor
        words.textContainerInset = UIEdgeInsetsMake(INSET_V, INSET_H, INSET_V, INSET_H)
        words.textContainer.lineFragmentPadding = 0.0
        words.scrollEnabled = false
        // Nothing of the words shows outside the box, however many lines there are.
        words.clipsToBounds = true
        // What the UI tests find it by, as the Swift app's was.
        // (Kotlin/Native gives UIView no accessibilityIdentifier, and won't cast it to the protocol that has it.)
        words.setValue("Message", forKey = "accessibilityIdentifier")
        // What VoiceOver calls it, the hint itself being hidden from it.
        words.setAccessibilityLabel("Message")
        hint.text = "Message"
        hint.font = font
        hint.adjustsFontForContentSizeCategory = true
        hint.setIsAccessibilityElement(false)
        words.addSubview(hint)
        layer.cornerRadius = CORNER
        clipsToBounds = true
        addSubview(words)
    }

    private val line: Double get() = words.font?.lineHeight ?: 20.0

    /** One line's height. */
    val least: Double get() = line + 2 * INSET_V

    fun show(text: String, look: Look, placeholder: String) {
        if (hint.text != placeholder) hint.text = placeholder
        if (this.look != look) {
            this.look = look
            backgroundColor = look.field.ui()
            words.textColor = look.label.ui()
            words.tintColor = look.accent.ui()
            hint.textColor = look.hint.ui()
        }
        if (words.text != text) {
            // Whatever the keyboard was still composing goes too: it must not come back into an emptied box.
            if (text.isEmpty() && words.markedTextRange != null) words.unmarkText()
            words.text = text
            if (text.isEmpty()) words.inputDelegate?.textDidChange(words)
            typed()
        }
        hint.hidden = words.text.isNotEmpty()
    }

    /** The words changed: the hint, the height, and where they sit once the box has its new height. */
    fun typed() {
        hint.hidden = words.text.isNotEmpty()
        measure()
        dispatch_async(dispatch_get_main_queue()) { settle() }
    }

    override fun layoutSubviews() {
        super.layoutSubviews()
        words.setFrame(bounds)
        bounds.useContents { hint.setFrame(CGRectMake(INSET_H, INSET_V, max(0.0, size.width - 2 * INSET_H), line)) }
        measure()
        settle()
    }

    /** As tall as the words, from one line to [LINES], then it scrolls; told to Compose, which sizes the box. */
    private fun measure() {
        val width = bounds.useContents { size.width }
        if (width <= 0.0) return
        val wanted = words.sizeThatFits(CGSizeMake(width, Double.MAX_VALUE)).useContents { height }
        val most = line * LINES + 2 * INSET_V
        val scrolls = wanted > most + 1
        if (words.scrollEnabled != scrolls) words.scrollEnabled = scrolls
        val height = min(max(wanted, least), most)
        if (abs(height - reported) > 0.5) {
            reported = height
            onHeight(height)
        }
    }

    /**
     * Puts the words where they belong in the box. A text view scrolls itself to its cursor before the box has grown
     * for the new line, and is then left scrolled part of a line down: the words sit low and the cursor's line is cut.
     */
    fun settle() {
        val shown = words.bounds.useContents { size.height }
        if (shown <= 0.0 || words.tracking || words.decelerating) return
        words.layoutIfNeeded()
        val most = max(0.0, words.contentSize.useContents { height } - shown)
        var y = min(max(0.0, words.contentOffset.useContents { y }), most)
        val range = words.selectedTextRange
        if (most < 1.0) {
            y = 0.0
        } else if (range != null) {
            // The cursor's line whole, with the box's own space above or under it.
            words.caretRectForPosition(range.end).useContents {
                val top = origin.y - INSET_V
                val bottom = origin.y + size.height + INSET_V
                if (top.isFinite() && bottom.isFinite()) {
                    if (bottom > y + shown) y = bottom - shown
                    if (top < y) y = top
                    y = min(max(0.0, y), most)
                }
            }
        }
        if (abs(words.contentOffset.useContents { this.y } - y) > 0.5) words.setContentOffset(CGPointMake(0.0, y), animated = false)
    }
}
