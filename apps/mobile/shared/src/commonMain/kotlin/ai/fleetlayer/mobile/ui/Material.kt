package ai.fleetlayer.mobile.ui

import androidx.compose.foundation.layout.Box
import androidx.compose.ui.window.Dialog
import androidx.compose.material3.Shapes
import androidx.compose.material3.Surface
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Button
import androidx.compose.material3.Checkbox
import androidx.compose.material3.RadioButton
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.OutlinedTextFieldDefaults
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.Typography
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.window.DialogProperties

/**
 * Whether this platform draws the app in Material: Android does (DESIGN.md: "Material, designed for Android rather
 * than ported from iOS, with the same words and states"); the iPhone keeps its own controls. Screens that differ ask
 * this, so one shared screen serves both.
 */
internal expect val material: Boolean

/**
 * Material's theme from the app's own tokens, on Android only: our faces (Space Grotesk for display, headline and title
 * roles, Inter for body and label), our paper, ink and rules, and no dynamic colour, so the app looks the same on every
 * phone.
 *
 * `primary` is the accent as text and marks (text buttons, a focused field's label and cursor), which reads on the
 * dark paper. A filled button sets its own container to the accent fill, which white reads on (DESIGN.md: text on the
 * accent blue is always white). In light the two are the same blue.
 */
@Composable
internal fun FleetMaterialTheme(content: @Composable () -> Unit) {
    if (!material) return content()
    val p = colours
    val scheme = (if (p.dark) darkColorScheme() else lightColorScheme()).copy(
        primary = p.accent,
        onPrimary = Color.White,
        primaryContainer = p.accentWash,
        onPrimaryContainer = p.label,
        secondaryContainer = p.accentWash,
        onSecondaryContainer = p.label,
        background = p.background,
        onBackground = p.label,
        surface = p.background,
        onSurface = p.label,
        surfaceVariant = p.fillTertiary,
        onSurfaceVariant = p.secondary,
        surfaceContainerLowest = p.card,
        surfaceContainerLow = p.card,
        surfaceContainer = p.card,
        surfaceContainerHigh = p.card,
        surfaceContainerHighest = p.card,
        outline = p.secondary,
        outlineVariant = p.separator,
        error = p.red,
        onError = Color.White,
    )
    // Fields round to the cards' 14 dp: Material's 4 dp field looked like another app's under our cards (sc-11022).
    MaterialTheme(colorScheme = scheme, typography = materialType(), shapes = Shapes(extraSmall = RoundedCornerShape(14.dp)), content = content)
}

/** Material's type roles in our faces. */
private fun materialType(): Typography {
    val t = Typography()
    fun TextStyle.display() = copy(fontFamily = Faces.display)
    // Material's tracking was set for Roboto: on Inter it spreads the words out next to our untracked text.
    fun TextStyle.text() = copy(fontFamily = Faces.text, letterSpacing = 0.sp)
    return t.copy(
        displayLarge = t.displayLarge.display(),
        displayMedium = t.displayMedium.display(),
        displaySmall = t.displaySmall.display(),
        headlineLarge = t.headlineLarge.display(),
        headlineMedium = t.headlineMedium.display(),
        headlineSmall = t.headlineSmall.display(),
        titleLarge = t.titleLarge.display().copy(fontWeight = FontWeight.SemiBold),
        titleMedium = t.titleMedium.display(),
        titleSmall = t.titleSmall.display(),
        bodyLarge = t.bodyLarge.text(),
        bodyMedium = t.bodyMedium.text(),
        bodySmall = t.bodySmall.text(),
        labelLarge = t.labelLarge.text(),
        labelMedium = t.labelMedium.text(),
        labelSmall = t.labelSmall.text(),
    )
}

/**
 * [BigButton] in Material: filled in the accent fill for the screen's one primary action, tonal for a weighty
 * secondary one. `content` is told the colour its words take.
 */
@Composable
internal fun MaterialBigButton(enabled: Boolean, prominent: Boolean, modifier: Modifier, height: Dp, go: () -> Unit, content: @Composable (Color) -> Unit) {
    val sized = modifier.heightIn(min = height)
    val padding = PaddingValues(horizontal = 24.dp)
    if (prominent) {
        Button(go, sized, enabled, colors = ButtonDefaults.buttonColors(containerColor = colours.accentFill, contentColor = Color.White), contentPadding = padding) {
            content(LocalContentColor.current)
        }
    } else {
        FilledTonalButton(go, sized, enabled, contentPadding = padding) { content(LocalContentColor.current) }
    }
}

/** A quiet action under a form (Join with a code, Use a device token): Material's text button, centred. */
@Composable
internal fun MaterialTextLink(title: String, top: Dp, bottom: Dp, enabled: Boolean = true, go: () -> Unit) {
    Box(Modifier.fillMaxWidth().padding(top = top, bottom = bottom), contentAlignment = Alignment.Center) {
        TextButton(go, enabled = enabled) { Text(typeset(title), style = MaterialTheme.typography.labelLarge, maxLines = 1) }
    }
}

/**
 * Material's text button for a quiet action in a row of them (Snooze, Dismiss): its words, or a spinner in their place
 * while what it did is on its way (`said` names it for a screen reader).
 */
@Composable
internal fun MaterialTextButton(title: String, enabled: Boolean, spinning: Boolean = false, said: String = title, go: () -> Unit) {
    TextButton(go, enabled = enabled && !spinning) {
        if (spinning) {
            Spinner(Modifier.semantics { contentDescription = said }, size = 18.dp)
        } else {
            Text(title, style = MaterialTheme.typography.labelLarge, maxLines = 1)
        }
    }
}

/**
 * An answer's own words in Material ([WordsField] on Android): the outlined field, with the grey words in it until
 * something's typed and no label (the question above says what it's for). It grows to `lines` and then scrolls; chosen
 * with words, its outline takes the accent, as a picked card's does.
 */
@Composable
internal fun MaterialWordsField(
    placeholder: String,
    text: String,
    chosen: Boolean,
    enabled: Boolean,
    lines: Int,
    focus: FocusRequester,
    change: (String) -> Unit,
) {
    val picked = chosen && text.isNotBlank()
    OutlinedTextField(
        text,
        { if (enabled) change(it) },
        Modifier.fillMaxWidth().focusRequester(focus),
        placeholder = { Text(placeholder, color = colours.tertiary) },
        singleLine = lines == 1,
        maxLines = lines,
        keyboardOptions = keyboardFor(FieldKind.MESSAGE, done = false),
        textStyle = MaterialTheme.typography.bodyLarge,
        colors = OutlinedTextFieldDefaults.colors(
            unfocusedContainerColor = colours.card,
            focusedContainerColor = colours.card,
            unfocusedBorderColor = if (picked) colours.accent else colours.separator,
        ),
    )
}

/** A choice's mark in Material, inside its card: the radio for one of several, the checkbox for any of them. */
@Composable
internal fun MaterialPick(picked: Boolean, multi: Boolean) {
    // The card takes the tap: the mark only shows it.
    if (multi) Checkbox(picked, onCheckedChange = null) else RadioButton(picked, onClick = null)
}

/** A form's field in Material: an outlined field with its label on the border and, maybe, a line of help under it. */
@Composable
internal fun MaterialField(
    label: String,
    placeholder: String,
    value: String,
    change: (String) -> Unit,
    kind: FieldKind,
    modifier: Modifier = Modifier,
    help: String? = null,
    focus: FocusRequester? = null,
) {
    OutlinedTextField(
        value,
        change,
        modifier.fillMaxWidth().then(if (focus != null) Modifier.focusRequester(focus) else Modifier),
        label = { Text(typeset(label)) },
        placeholder = { Text(typeset(placeholder), color = colours.tertiary) },
        supportingText = help?.let { { Text(typeset(it)) } },
        singleLine = true,
        visualTransformation = if (kind == FieldKind.SECRET) PasswordVisualTransformation() else VisualTransformation.None,
        keyboardOptions = keyboardFor(kind, done = false),
        textStyle = MaterialTheme.typography.bodyLarge,
        colors = OutlinedTextFieldDefaults.colors(unfocusedContainerColor = colours.card, focusedContainerColor = colours.card),
    )
}

/**
 * Material's dialog, in the same window the app's other dialogs use: the title in the headline role, the message, what
 * saying yes brings (`shows`), and the buttons at the end.
 */
@Composable
private fun MaterialDialog(title: String, message: String, dismiss: () -> Unit, properties: DialogProperties, shows: @Composable () -> Unit = {}, buttons: @Composable RowScope.() -> Unit) {
    Dialog(onDismissRequest = dismiss, properties = properties) {
        Surface(Modifier.padding(horizontal = 24.dp).widthIn(min = 280.dp, max = 560.dp), shape = RoundedCornerShape(28.dp), color = MaterialTheme.colorScheme.surfaceContainerHigh, tonalElevation = 6.dp) {
            Column(Modifier.padding(24.dp)) {
                Text(typeset(title), style = MaterialTheme.typography.headlineSmall, color = colours.label)
                Spacer(Modifier.height(16.dp))
                Text(typeset(message), style = MaterialTheme.typography.bodyMedium, color = colours.secondary)
                shows()
                Spacer(Modifier.height(24.dp))
                Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.End), verticalAlignment = Alignment.CenterVertically, content = buttons)
            }
        }
    }
}

/**
 * [Ask] in Material: a filled button for yes and a text button for no. Only an answer closes it (the back gesture is
 * no), never a tap outside.
 */
@Composable
internal fun MaterialAsk(title: String, message: String, yes: String, no: String, onYes: () -> Unit, onNo: () -> Unit, shows: @Composable () -> Unit) {
    MaterialDialog(title, message, onNo, DialogProperties(usePlatformDefaultWidth = false, dismissOnClickOutside = false), shows) {
        TextButton(onNo) { Text(typeset(no)) }
        Button(onYes, colors = ButtonDefaults.buttonColors(containerColor = colours.accentFill, contentColor = Color.White)) { Text(typeset(yes)) }
    }
}

/** [Alert] in Material: the title, the message and OK. */
@Composable
internal fun MaterialAlert(title: String, message: String, dismiss: () -> Unit) {
    MaterialDialog(title, message, dismiss, DialogProperties(usePlatformDefaultWidth = false)) {
        TextButton(dismiss) { Text("OK") }
    }
}
