package ai.fleetlayer.mobile.ui

import ai.fleetlayer.mobile.core.SealMark
import ai.fleetlayer.mobile.app.SharedItem
import ai.fleetlayer.mobile.app.picturesOffered
import ai.fleetlayer.mobile.core.AttachLimits
import ai.fleetlayer.mobile.core.DisplayClock
import ai.fleetlayer.mobile.core.DraftFiles
import ai.fleetlayer.mobile.core.OutboxFile
import ai.fleetlayer.mobile.core.SayProblem
import ai.fleetlayer.mobile.core.Sayable
import ai.fleetlayer.mobile.core.Session
import ai.fleetlayer.mobile.core.Status
import ai.fleetlayer.mobile.core.fileSize
import ai.fleetlayer.mobile.core.pictureFileName
import ai.fleetlayer.mobile.core.sayFileName
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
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
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.foundation.layout.Spacer
import kotlinx.coroutines.launch

/** The space around the words inside the message box, and the box's least height. */
private val FIELD_PADDING_H = 14.dp
private val FIELD_PADDING_V = 8.dp
private val CONTROL = 38.dp

/** The message box's corners: round ends while it's one line. */
private val FIELD_CORNER = 19.dp

/** The most lines the box grows to before it scrolls: about 15rem, as the reference chat's (sc-12056). */
internal const val LINES = 10

/** The send button inside the box, with as much room around it as keeps it round in the box's round end. */
private val SEND = 32.dp

/**
 * The message box. A composable of its own, holding what's typed: a keystroke redraws this and nothing else, however
 * long the conversation above it is. `closed`: the session has ended, so nothing is sent from here. `sent`: called as a
 * message is sent, so the conversation goes back to its end.
 */
@Composable
fun Composer(session: Session, closed: Boolean = false, sent: () -> Unit) {
    val model = LocalModel.current
    val chats = model.chats ?: return
    val key = session.address
    // Typed but not sent: the session's own, kept by the model so it's still here after leaving.
    val startDraft = LocalStartDraft.current
    var draft by remember(key) { mutableStateOf(chats.drafts[key] ?: startDraft ?: "") }
    // The draft has more than one line (it wrapped, or has a line break): the words take the box's whole width and the
    // buttons go on a row under them, until the box is emptied, so it doesn't flip back and forth as the words wrap.
    var wrapped by remember(key) { mutableStateOf(false) }
    var stopping by remember(key) { mutableStateOf(false) }
    var stopProblem by remember(key) { mutableStateOf<String?>(null) }
    // The pictures and files going with the message: kept with the draft, so leaving doesn't lose them (sc-10161).
    fun held() = chats.draftFiles[key] ?: DraftFiles()
    fun hold(files: DraftFiles) = chats.draftFiles(key, files)
    val kept = held()
    val attached = kept.pictures.map { it.stored }
    val files = kept.files
    var reading by remember(key) { mutableIntStateOf(0) }
    var choosing by remember { mutableStateOf(false) }
    // A long paste that went as a file: said above the box until the next edit.
    var pasteNote by remember(key) { mutableStateOf<String?>(null) }
    val scope = rememberCoroutineScope()

    fun keep(text: String) {
        if (text != draft) pasteNote = null
        if (text.isEmpty()) wrapped = false
        draft = text
        chats.draft(key, text)
    }

    val picturesTaken = session.takesPictures ?: picturesOffered(model.fleet.nodes.firstOrNull { it.name == session.node }?.version)
    val limits = AttachLimits.of(session, picturesTaken)

    /** Adds one picked item as a picture or a file, as the session takes them; the reason when it can't go. */
    suspend fun add(item: SharedItem): String? {
        val shown = item.name?.let(::sayFileName)
        val bytes = item.bytes ?: return "${shown ?: "That file"} is too big to send: at most ${fileSize(limits.fileBytes.toLong())} a file."
        // Read afresh for each: several picked at once are added one after another.
        val now = held()
        if (item.picture && limits.pictures > 0) {
            if (now.pictures.size >= limits.pictures) return if (limits.pictures == 1) "One picture at a time here." else "At most ${limits.pictures} pictures with one message."
            val name = chats.pictures.keep(bytes, limits.pictureBytes) ?: return "That picture can't be sent."
            val picture = OutboxFile(name, name, chats.pictures.read(name)?.size ?: 0)
            if (now.size + picture.size > limits.total) {
                chats.pictures.remove(name)
                return "Those come to over ${fileSize(limits.total.toLong())} together: send some in another message."
            }
            hold(now.copy(pictures = now.pictures + picture))
        } else {
            if (limits.files == 0) return if (limits.pictures > 0) "This session takes pictures, not other files." else "This session takes words only."
            if (now.files.size >= limits.files) return if (limits.files == 1) "One file at a time here." else "At most ${limits.files} files with one message."
            val file = if (item.picture) {
                // A picture to a session that takes files but not pictures is still drawn afresh, so its metadata stays here.
                val stored = chats.pictures.keep(bytes, limits.fileBytes) ?: return "That picture can't be sent."
                OutboxFile(sayFileName(pictureFileName(item.name)) ?: "picture.jpg", stored, chats.pictures.read(stored)?.size ?: 0)
            } else {
                if (bytes.size > limits.fileBytes) return "${shown ?: "That file"} is too big to send: at most ${fileSize(limits.fileBytes.toLong())} a file."
                val stored = chats.pictures.keepFile(bytes) ?: return "That file couldn't be kept to send."
                OutboxFile(shown ?: "file", stored, bytes.size)
            }
            if (now.size + file.size > limits.total) {
                chats.pictures.remove(file.stored)
                return "Those come to over ${fileSize(limits.total.toLong())} together: send some in another message."
            }
            hold(now.copy(files = now.files + file))
        }
        return null
    }

    // Words past the limit go as a .txt file, where the session takes one more file (sc-10555).
    val takesText = limits.files > 0 && files.size < limits.files

    /** Puts `text` on the message as a file named `name`; the reason when it can't go. */
    suspend fun attachText(text: String, name: String): String? {
        val bytes = text.encodeToByteArray()
        reading += 1
        try {
            return add(SharedItem(name, bytes, bytes.size.toLong()))
        } finally {
            reading -= 1
        }
    }

    /**
     * The box's words changed to `text`. A long paste that takes the message past the limit isn't put in: it goes as
     * a file, or into the box after all when it can't (never cut short).
     */
    fun type(text: String) {
        val pasted = if (takesText) Sayable.spill(draft, text) else null
        if (pasted == null) return keep(text)
        val name = "pasted-text-${fileStamp(DisplayClock.now)}.txt"
        scope.launch {
            val problem = attachText(pasted, name)
            if (problem == null) {
                pasteNote = "Your paste of ${grouped(Sayable.codePoints(pasted))} characters is attached as $name."
            } else {
                keep(text)
                stopProblem = problem
            }
        }
    }

    /** The whole message, typed past the limit, moved into a file; the box empties. */
    fun sendAsFile() {
        val text = draft
        keep("")
        scope.launch {
            attachText(text, "message-${fileStamp(DisplayClock.now)}.txt")?.let {
                keep(text)
                stopProblem = it
            }
        }
    }

    val room = maxOf(0, limits.pictures - attached.size) + maxOf(0, limits.files - files.size)
    val picker = rememberPicturePicker(maxOf(1, room), anyFile = session.takesFiles, fileLimit = limits.fileBytes) { picked ->
        scope.launch {
            stopProblem = null
            for (item in picked) {
                reading += 1
                val problem = add(item)
                reading -= 1
                if (problem != null) stopProblem = problem
            }
        }
    }

    // A waiting message taken back to be changed: above whatever was being typed.
    val edit = chats.edits[key]
    LaunchedEffect(edit) {
        if (edit == null) return@LaunchedEffect
        chats.edits = chats.edits - key
        keep(if (draft.isEmpty()) edit else edit + "\n" + draft)
    }

    // Taller than one line by more than half a line: the words wrapped.
    val wrapsAt = with(LocalDensity.current) { (CONTROL + 10.dp).roundToPx() }
    val trouble = if (draft.isEmpty()) null else Sayable.problem(draft)
    // More than this session takes: a draft moved here from one that takes more.
    val tooMany = when {
        kept.isEmpty -> null
        attached.size > limits.pictures || files.size > limits.files || kept.size > limits.total ->
            when {
                limits.pictures == 0 && limits.files == 0 -> "This session takes words only: remove the pictures and files."
                limits.files == 0 && files.isNotEmpty() -> "This session takes pictures, not other files: remove the files."
                else -> "More than this session takes with one message: remove some."
            }
        else -> null
    }
    // Whether this message goes sealed, in the clear, or not at all (sc-10486): one that can't go can't be sent.
    val sealMark = model.sealMark(session)
    val sendable = when {
        // An ended session: what's typed stays, and goes elsewhere from the bar above.
        closed -> false
        sealMark is SealMark.Blocked -> false
        reading > 0 -> false
        tooMany != null -> false
        attached.isEmpty() && files.isEmpty() -> trouble == null && draft.isNotEmpty()
        else -> trouble == null || trouble == SayProblem.Empty
    }
    Column(Modifier.fillMaxWidth().padding(top = 8.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
        val over = trouble == SayProblem.TooLong || trouble == SayProblem.TooManyLines
        val problem = trouble?.takeIf { it != SayProblem.Empty && !over }?.let(::explain) ?: stopProblem ?: tooMany
        if (problem != null) Txt(problem, Type.caption, colours.red, Modifier.padding(horizontal = 20.dp))
        val length = lengthLine(draft, trouble, takesText)
        when {
            pasteNote != null -> Txt(pasteNote!!, Type.caption, colours.secondary, Modifier.padding(horizontal = 20.dp))
            over && length != null -> Row(
                Modifier.fillMaxWidth().padding(horizontal = 20.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                Txt(length, Type.caption, colours.red, Modifier.weight(1f))
                if (takesText && !closed) MiniButton("Send as a file", enabled = reading == 0) { sendAsFile() }
            }
            length != null -> Txt(length, Type.caption.copy(fontFeatureSettings = "tnum"), colours.secondary, Modifier.padding(horizontal = 20.dp))
        }
        // This phone seals what it sends where it can (sc-10486): one going in the clear is said while it's written.
        if (draft.isNotEmpty() && !closed) SealLine(sealMark, Modifier.padding(horizontal = 20.dp))
        if (attached.isNotEmpty() || files.isNotEmpty() || reading > 0) {
            Row(
                // Each with room for its mark at the top right, which the scrolling would otherwise cut off.
                Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()).padding(start = 16.dp, end = 10.dp),
                horizontalArrangement = Arrangement.spacedBy(2.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                for (name in attached) {
                    Box(Modifier.padding(top = 6.dp, end = 6.dp)) {
                        OutgoingThumb(name)
                        RemoveBadge(
                            Modifier.align(Alignment.TopEnd).offset(x = 6.dp, y = (-6).dp),
                        ) {
                            hold(held().let { it.copy(pictures = it.pictures.filter { p -> p.stored != name }) })
                            chats.pictures.remove(name)
                        }
                    }
                }
                for (file in files) {
                    Box(Modifier.padding(top = 6.dp, end = 6.dp)) {
                        FileChip(file.name, file.size.toLong())
                        RemoveBadge(
                            Modifier.align(Alignment.TopEnd).offset(x = 6.dp, y = (-6).dp),
                        ) {
                            hold(held().let { it.copy(files = it.files - file) })
                            chats.pictures.remove(file.stored)
                        }
                    }
                }
                if (reading > 0) Box(Modifier.size(64.dp), contentAlignment = Alignment.Center) { Spinner() }
            }
        }
        val stoppable = session.status == Status.WORKING && session.canBeStopped
        val stacked = draft.isNotEmpty() && (wrapped || '\n' in draft)
        val canAttach = limits.pictures > 0 || limits.files > 0

        // + for pictures and files: beside the box on one line, on the box's own row of buttons under the words.
        @Composable
        fun Plus(size: Dp) {
            val full = attached.size >= limits.pictures && files.size >= limits.files
            Box {
                Box(
                    Modifier
                        .size(size)
                        .graphicsLayer { alpha = if (full) 0.4f else 1f }
                        .background(if (stacked) Color.Transparent else colours.field, CircleShape)
                        .clickable(remember { MutableInteractionSource() }, indication = null, enabled = !full) { choosing = true }
                        .semantics { contentDescription = "Add pictures or files" },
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

        // Stop while the agent works; with words typed, Send beside it. Both inside the box.
        @Composable
        fun Buttons() {
            if (stoppable) {
                Box(
                    Modifier
                        .padding((CONTROL - SEND) / 2)
                        .size(SEND)
                        .background(colours.label, CircleShape)
                        .clickable(remember { MutableInteractionSource() }, indication = null, enabled = !stopping) {
                            stopping = true
                            stopProblem = null
                            scope.launch {
                                stopProblem = chats.stop(session)
                                stopping = false
                            }
                        }
                        .semantics { contentDescription = "Stop" },
                    contentAlignment = Alignment.Center,
                ) { Symbol(Symbols.stopFill, colours.background, 13.dp) }
            }
            if (!stoppable || draft.isNotEmpty() || !kept.isEmpty) {
                Box(
                    Modifier
                        .padding((CONTROL - SEND) / 2)
                        .size(SEND)
                        .background(if (sendable) colours.accentFill else colours.sendOff, CircleShape)
                        .clickable(remember { MutableInteractionSource() }, indication = null, enabled = sendable) {
                            val text = draft
                            keep("")
                            chats.say(text, session, attached, files)
                            hold(DraftFiles())
                            sent()
                        }
                        .semantics { contentDescription = "Send" },
                    contentAlignment = Alignment.Center,
                ) { Symbol(Symbols.arrowUp, if (sendable) Color.White else colours.field, 17.dp) }
            }
        }

        Row(Modifier.fillMaxWidth().padding(start = 12.dp, end = 12.dp, bottom = 8.dp), verticalAlignment = Alignment.Bottom, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            if (canAttach && !stacked) Plus(CONTROL)
            if (session.takesMessages) {
                // One box: the words, and on one line the buttons at its trailing end. The words stay in the same place
                // in the tree whichever way it's laid out, so the box keeps its focus and the keyboard as it changes.
                Column(Modifier.weight(1f).background(colours.field, RoundedCornerShape(FIELD_CORNER))) {
                    Row(verticalAlignment = Alignment.Bottom) {
                        MessageField(
                            draft,
                            ::type,
                            Modifier.weight(1f).onSizeChanged { if (draft.isNotEmpty() && it.height > wrapsAt) wrapped = true },
                            diverts = { old, new -> takesText && Sayable.spill(old, new) != null },
                            bare = true,
                        )
                        if (!stacked) Buttons()
                    }
                    if (stacked) {
                        Row(Modifier.fillMaxWidth().padding(start = (CONTROL - SEND) / 2), verticalAlignment = Alignment.CenterVertically) {
                            if (canAttach) Plus(SEND)
                            Spacer(Modifier.weight(1f))
                            Buttons()
                        }
                    }
                }
            } else {
                // Its node can't type into this kind of session yet: said here, not found out by a refused message.
                Box(Modifier.weight(1f).heightIn(min = CONTROL), contentAlignment = Alignment.CenterStart) {
                    Txt("Messages go to this session from its terminal.", Type.footnote, colours.secondary)
                }
                if (stoppable) Buttons()
            }
        }
    }
}

/**
 * The message box itself: as many lines as are typed, up to [LINES], then it scrolls. On iOS a UIKit text view
 * (`MessageField.ios.kt`), so paste, the edit menu, dictation and selection are iOS's own (sc-10158); elsewhere
 * [ComposeMessageField]. `diverts`: whether a change from the first text to the second goes somewhere else than the
 * box (a long paste, as a file): `change` hears it, and the box keeps what it had. Compose's field shows only what
 * `change` keeps, so it needs no telling; the text view is told before it changes. `bare`: no box of its own, for a box
 * that holds it and more (the composer's, with the send button inside).
 */
@Composable
internal expect fun MessageField(
    text: String,
    change: (String) -> Unit,
    modifier: Modifier = Modifier,
    hint: String = "Message",
    diverts: (String, String) -> Boolean = { _, _ -> false },
    bare: Boolean = false,
)

/** Compose's own text field as the message box: Android's and the desktop build's. */
@Composable
internal fun ComposeMessageField(text: String, change: (String) -> Unit, modifier: Modifier = Modifier, hint: String = "Message", bare: Boolean = false) {
    val style = Type.body.copy(color = colours.label)
    BasicTextField(
        text,
        change,
        modifier.heightIn(min = CONTROL),
        textStyle = style,
        cursorBrush = SolidColor(colours.accent),
        keyboardOptions = KeyboardOptions(capitalization = KeyboardCapitalization.Sentences, autoCorrectEnabled = true, platformImeOptions = nativeTextInput),
        minLines = 1,
        maxLines = LINES,
        decorationBox = { inner ->
            Box(
                Modifier
                    .then(if (bare) Modifier else Modifier.background(colours.field, RoundedCornerShape(FIELD_CORNER)))
                    .heightIn(min = CONTROL)
                    .padding(horizontal = FIELD_PADDING_H, vertical = FIELD_PADDING_V),
                contentAlignment = Alignment.CenterStart,
            ) {
                if (text.isEmpty()) Txt(hint, Type.body, colours.tertiary, maxLines = 1)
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

/** "9,412": a count with its thousands marked, as the pages chat shows it. */
internal fun grouped(n: Int): String = n.toString().reversed().chunked(3).joinToString(",").reversed()

/**
 * What shows above the message box about its length (sc-10555): its count from [Sayable.COUNT_FROM] characters, and
 * past the limit what to do about it; null while it's short. `asFile`: the session takes it as a file.
 */
internal fun lengthLine(text: String, problem: SayProblem?, asFile: Boolean): String? {
    val then = if (asFile) "shorten it, or send it as a file." else "shorten it to send."
    return when (problem) {
        SayProblem.TooLong -> "Over the ${grouped(Sayable.MAX_CHARS)}-character limit: $then"
        SayProblem.TooManyLines -> "Over the ${grouped(Sayable.MAX_LINES)}-line limit: $then"
        else -> Sayable.length(text).takeIf { it >= Sayable.COUNT_FROM }?.let { "${grouped(it)} / ${grouped(Sayable.MAX_CHARS)} characters" }
    }
}

internal fun explain(problem: SayProblem): String = when (problem) {
    SayProblem.Empty -> ""
    SayProblem.TooLong, SayProblem.TooManyLines -> "Too long to send."
    SayProblem.UnsayableCharacter -> "It holds a character that can't be typed."
    is SayProblem.CommandLine -> "Line ${problem.line} starts with / or !, which would run as a command."
}

/** Said under a message being written that will go in the clear: `node` doesn't take sealed messages, or null for this phone. */
/** The line under words being written that says they'll go unsealed, or won't go; nothing when they'll be sealed. */
@Composable
internal fun SealLine(mark: SealMark?, modifier: Modifier = Modifier) {
    when (mark) {
        is SealMark.Clear -> Txt(clearNote(mark.node), Type.caption, colours.secondary, modifier)
        is SealMark.Blocked -> Txt(blockedNote(mark.node), Type.caption, colours.red, modifier)
        SealMark.Sealed, null -> {}
    }
}

internal fun clearNote(node: String?) = "Not sealed: your fleet's server can read this message. " +
    if (node != null) "$node doesn't take sealed messages yet." else "This phone can't seal messages right now."

/** Said under a message being written to a machine sealed to before that can't be sealed to now: it won't be sent. */
internal fun blockedNote(node: String) = "This won't be sent. Messages to $node are always sealed, and sealing isn't working right now."
