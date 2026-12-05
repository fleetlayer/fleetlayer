package ai.fleetlayer.mobile.ui

import ai.fleetlayer.mobile.app.picturesOffered
import ai.fleetlayer.mobile.core.SayProblem
import ai.fleetlayer.mobile.core.Sayable
import ai.fleetlayer.mobile.core.Session
import ai.fleetlayer.mobile.core.Status
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.launch

/** The space around the words inside the message box, and the box's least height. */
private val FIELD_PADDING_H = 14.dp
private val FIELD_PADDING_V = 8.dp
private val CONTROL = 38.dp

/**
 * The message box. A composable of its own, holding what's typed: a keystroke redraws this and nothing else, however
 * long the conversation above it is. `sent`: called as a message is sent, so the conversation goes back to its end.
 */
@Composable
fun Composer(session: Session, sent: () -> Unit) {
    val model = LocalModel.current
    val chats = model.chats ?: return
    val key = session.address
    // Typed but not sent: the session's own, kept by the model so it's still here after leaving.
    var draft by remember(key) { mutableStateOf(chats.drafts[key] ?: "") }
    var stopping by remember(key) { mutableStateOf(false) }
    var stopProblem by remember(key) { mutableStateOf<String?>(null) }
    // The pictures going with the message, by the names they're kept under.
    var attached by remember(key) { mutableStateOf(listOf<String>()) }
    var reading by remember(key) { mutableIntStateOf(0) }
    var choosing by remember { mutableStateOf(false) }
    val scope = rememberCoroutineScope()

    fun type(text: String) {
        draft = text
        chats.draft(key, text)
    }

    val picker = rememberPicturePicker(maxOf(1, session.mostPictures - attached.size)) { picked ->
        scope.launch {
            for (bytes in picked) {
                reading += 1
                val name = chats.pictures.keep(bytes, session.pictureBytes)
                reading -= 1
                if (name != null && attached.size < session.mostPictures) attached = attached + name else stopProblem = "That picture can't be sent."
            }
        }
    }

    // A waiting message taken back to be changed: above whatever was being typed.
    val edit = chats.edits[key]
    LaunchedEffect(edit) {
        if (edit == null) return@LaunchedEffect
        chats.edits = chats.edits - key
        type(if (draft.isEmpty()) edit else edit + "\n" + draft)
    }

    val trouble = if (draft.isEmpty()) null else Sayable.problem(draft)
    val sendable = when {
        reading > 0 -> false
        attached.isEmpty() -> trouble == null && draft.isNotEmpty()
        else -> trouble == null || trouble == SayProblem.Empty
    }
    Column(Modifier.fillMaxWidth().padding(top = 8.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
        val problem = trouble?.takeIf { it != SayProblem.Empty }?.let(::explain) ?: stopProblem
        if (problem != null) Txt(problem, Type.caption, colours.red, Modifier.padding(horizontal = 20.dp))
        if (attached.isNotEmpty() || reading > 0) {
            Row(Modifier.padding(start = 16.dp, end = 16.dp, top = 6.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                for (name in attached) {
                    Box {
                        OutgoingThumb(name)
                        RemoveBadge(
                            Modifier.align(Alignment.TopEnd).offset(x = 6.dp, y = (-6).dp),
                        ) {
                            attached = attached - name
                            chats.pictures.remove(name)
                        }
                    }
                }
                if (reading > 0) Box(Modifier.size(64.dp), contentAlignment = Alignment.Center) { Spinner() }
            }
        }
        Row(Modifier.fillMaxWidth().padding(start = 12.dp, end = 12.dp, bottom = 8.dp), verticalAlignment = Alignment.Bottom, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            val offered = session.takesPictures ?: picturesOffered(model.fleet.nodes.firstOrNull { it.name == session.node }?.version)
            if (offered) {
                val full = attached.size >= session.mostPictures
                Box {
                    Box(
                        Modifier
                            .size(CONTROL)
                            .graphicsLayer { alpha = if (full) 0.4f else 1f }
                            .background(colours.field, CircleShape)
                            .clickable(remember { MutableInteractionSource() }, indication = null, enabled = !full) { choosing = true },
                        contentAlignment = Alignment.Center,
                    ) { Symbol(Symbols.plus, colours.label, 17.dp) }
                    if (choosing) {
                        Menu(
                            buildList {
                                add(MenuItem("Photo Library", Symbols.photoOnRectangle) { picker.library() })
                                picker.camera?.let { add(MenuItem("Take Photo", Symbols.camera) { it() }) }
                                add(MenuItem("Choose File", Symbols.folder) { picker.files() })
                            },
                            dismiss = { choosing = false },
                            place = MenuPlace.ABOVE,
                        )
                    }
                }
            }
            if (session.takesMessages) {
                MessageField(draft, ::type, Modifier.weight(1f))
            } else {
                // Its node can't type into this kind of session yet: said here, not found out by a refused message.
                Box(Modifier.weight(1f).heightIn(min = CONTROL), contentAlignment = Alignment.CenterStart) {
                    Txt("Messages go to this session from its terminal.", Type.footnote, colours.secondary)
                }
            }
            if (session.status == Status.WORKING && session.canBeStopped) {
                Box(
                    Modifier
                        .size(CONTROL)
                        .background(colours.gray, CircleShape)
                        .clickable(remember { MutableInteractionSource() }, indication = null, enabled = !stopping) {
                            stopping = true
                            stopProblem = null
                            scope.launch {
                                stopProblem = chats.stop(session)
                                stopping = false
                            }
                        },
                    contentAlignment = Alignment.Center,
                ) { Symbol(Symbols.stopFill, Color.Black, 15.dp) }
            }
            // Kept in its place where messages can't be typed, so the row doesn't move.
            val shows = session.takesMessages
            Box(
                Modifier
                    .size(CONTROL)
                    .graphicsLayer { alpha = if (shows) 1f else 0f }
                    .background(if (sendable) colours.accent else colours.sendOff, CircleShape)
                    .clickable(remember { MutableInteractionSource() }, indication = null, enabled = sendable && shows) {
                        val text = draft
                        type("")
                        chats.say(text, session, attached)
                        attached = emptyList()
                        sent()
                    },
                contentAlignment = Alignment.Center,
            ) { Symbol(Symbols.arrowUp, if (sendable) Color.White else colours.chatBar, 20.dp) }
        }
    }
}

/** The message box itself: as many lines as are typed, up to six, then it scrolls. */
@Composable
private fun MessageField(text: String, change: (String) -> Unit, modifier: Modifier = Modifier) {
    val style = Type.body.copy(color = colours.label)
    BasicTextField(
        text,
        change,
        modifier.heightIn(min = CONTROL),
        textStyle = style,
        cursorBrush = SolidColor(colours.accent),
        keyboardOptions = KeyboardOptions(capitalization = KeyboardCapitalization.Sentences, autoCorrectEnabled = true, platformImeOptions = nativeTextInput),
        minLines = 1,
        maxLines = 6,
        decorationBox = { inner ->
            Box(
                Modifier
                    .background(colours.field, RoundedCornerShape(19.dp))
                    .heightIn(min = CONTROL)
                    .padding(horizontal = FIELD_PADDING_H, vertical = FIELD_PADDING_V),
                contentAlignment = Alignment.CenterStart,
            ) {
                if (text.isEmpty()) Txt("Message", Type.body, colours.tertiary, maxLines = 1)
                inner()
            }
        },
    )
}

/** The mark on a picked picture that takes it off the message. */
@Composable
private fun RemoveBadge(modifier: Modifier, remove: () -> Unit) {
    Canvas(
        modifier
            .size(20.dp)
            .clickable(remember { MutableInteractionSource() }, indication = null, onClick = remove),
    ) {
        drawCircle(Color.Black.copy(alpha = 0.6f))
        val r = size.minDimension * 0.2f
        val w = 1.8.dp.toPx()
        drawLine(Color.White, Offset(center.x - r, center.y - r), Offset(center.x + r, center.y + r), w, StrokeCap.Round)
        drawLine(Color.White, Offset(center.x + r, center.y - r), Offset(center.x - r, center.y + r), w, StrokeCap.Round)
    }
}

private fun explain(problem: SayProblem): String = when (problem) {
    SayProblem.Empty -> ""
    SayProblem.TooLong -> "Too long to send."
    SayProblem.UnsayableCharacter -> "It holds a character that can't be typed."
    is SayProblem.CommandLine -> "Line ${problem.line} starts with / or !, which would run as a command."
}
