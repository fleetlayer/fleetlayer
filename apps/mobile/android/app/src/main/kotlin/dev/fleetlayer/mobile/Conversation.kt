package dev.fleetlayer.mobile

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import dev.fleetlayer.core.CoreError
import dev.fleetlayer.core.FleetlayerCore
import java.util.UUID
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonArray
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.put

/** One row of a conversation, as the shared core laid it out. */
data class ChatRow(
    val id: String,
    /** `user`, `peer`, `assistant`, `thought`, `notice`, `other`, or `fold` and `tool`. */
    val kind: String,
    val text: String,
    val from: String? = null,
    val detail: String? = null,
    val expanded: Boolean = false,
    val failed: Boolean = false,
)

/** A message this phone is still sending, or couldn't. */
data class Waiting(val id: String, val text: String, val state: String)

/** One session's conversation: read from the control plane a page at a time, and said to through the fleet's sender. */
class ConversationModel(
    private val core: FleetlayerCore, val session: SessionRow, private val sender: String, private val scope: CoroutineScope,
) {
    var rows by mutableStateOf<List<ChatRow>?>(null)
        private set
    var waiting by mutableStateOf<List<Waiting>>(emptyList())
        private set
    var problem by mutableStateOf<String?>(null)
        private set

    private var timeline: JsonElement? = null
    private val open = mutableSetOf<String>()
    private val following: Job = scope.launch {
        while (isActive) {
            read()
            delay(3_000)
        }
    }

    fun close() {
        following.cancel()
    }

    private fun asked(): JsonObject = buildJsonObject {
        put("to", session.address)
        val next = timeline?.jsonObject?.get("next")?.jsonPrimitive?.content?.toLongOrNull()
        put("request", buildJsonObject {
            if (next != null) {
                put("kind", "after")
                put("cursor", next)
            } else {
                put("kind", "newest")
            }
        })
        if (next == null) put("tail", 200)
        timeline?.let { put("timeline", it) }
        put("open", buildJsonArray { open.forEach { add(JsonPrimitive(it)) } })
    }

    private suspend fun read() {
        try {
            val answer = core.start("timeline", asked()).jsonObject
            // What's held went stale (the session started over): begin again from the newest.
            if (answer["change"]?.jsonObject?.get("kind")?.jsonPrimitive?.content == "stale") {
                timeline = null
                return read()
            }
            show(answer)
            problem = null
        } catch (error: CoreError) {
            problem = when (error.kind) {
                "nodeOffline" -> "Its machine is offline."
                "notFound" -> "This session has no conversation to show."
                "unreachable" -> "Can't reach the fleet."
                else -> "The conversation couldn't be read."
            }
            if (rows == null) rows = emptyList()
        }
    }

    private fun show(answer: JsonObject) {
        // An answer without its parts is shown as nothing new, never as a crash.
        val held = answer["timeline"]
        if (held == null || answer["rows"] == null) {
            android.util.Log.w("fleetlayer", "a conversation answer without timeline or rows: ${answer.toString().take(300)}")
            return
        }
        timeline = held
        rows = answer.getValue("rows").jsonArray.map { it.jsonObject }.map { row ->
            val item = row["item"]?.jsonObject
            fun text(of: JsonObject?, name: String) = of?.get(name)?.takeIf { it is JsonPrimitive }?.jsonPrimitive?.content
            val id = row.getValue("id").jsonPrimitive.content
            when (row.getValue("type").jsonPrimitive.content) {
                "fold" -> ChatRow(
                    id, "fold", text(row, "summary") ?: "", detail = text(row, "toolCalls"),
                    expanded = text(row, "expanded") == "true")
                "tool" -> ChatRow(
                    id, "tool", text(item?.get("tool")?.jsonObject, "name") ?: "tool",
                    detail = text(item?.get("tool")?.jsonObject, "summary"), failed = text(row, "failed") == "true")
                else -> ChatRow(id, text(item, "kind") ?: "other", text(row, "spoken") ?: text(item, "text") ?: "", from = text(item, "from"))
            }
        }
    }

    /** Opens or closes a fold: the core lays the rows out again from what's held. */
    fun toggle(row: ChatRow) {
        val held = timeline ?: return
        if (!open.add(row.id)) open.remove(row.id)
        runCatching {
            val rows = core.call("timelineRows", buildJsonObject {
                put("timeline", held)
                put("open", buildJsonArray { open.forEach { add(JsonPrimitive(it)) } })
            })
            show(rows.jsonObject)
        }
    }

    /** Says `text` to the session. Null when it's on its way; otherwise why it can't be said. */
    fun say(text: String): String? {
        val said = core.call("sayProblem", buildJsonObject { put("text", text) }).jsonObject
        when (said["problem"]?.takeIf { it is JsonPrimitive }?.jsonPrimitive?.content) {
            null -> {}
            "empty" -> return ""
            "tooLong" -> return "That's too long to send."
            "commandLine" -> return "A line that starts with / or ! would run as a command."
            else -> return "That has a character that can't be typed into a terminal."
        }
        scope.launch {
            try {
                core.start("senderChange", buildJsonObject {
                    put("sender", sender)
                    put("op", buildJsonObject {
                        put("kind", "enqueue")
                        put("id", UUID.randomUUID().toString())
                        put("to", session.address)
                        put("text", text)
                        put("createdAtMs", System.currentTimeMillis())
                    })
                })
                drain()
            } catch (error: CoreError) {
                problem = "That couldn't be queued."
            }
        }
        return null
    }

    private suspend fun drain() {
        while (true) {
            val drained = core.start("senderDrain", buildJsonObject { put("sender", sender) }).jsonObject
            val now = drained.getValue("now").jsonObject
            waiting = now.getValue("messages").jsonArray.map { it.jsonObject }
                .filter { it.getValue("to").jsonPrimitive.content == session.address }
                .map { Waiting(it.getValue("id").jsonPrimitive.content, it.getValue("text").jsonPrimitive.content, it.getValue("state").jsonPrimitive.content) }
            read()
            if (drained.getValue("later").jsonPrimitive.content != "true") return
            delay(5_000)
        }
    }
}

@Composable
fun ConversationScreen(model: ConversationModel) {
    val rows = model.rows
    val list = rememberLazyListState()
    var draft by remember { mutableStateOf("") }
    var refused by remember { mutableStateOf<String?>(null) }
    val count = (rows?.size ?: 0) + model.waiting.size
    // Stays at the newest unless the person has scrolled up to read.
    LaunchedEffect(count) {
        val last = list.layoutInfo.visibleItemsInfo.lastOrNull()?.index ?: 0
        if (count > 0 && (last >= list.layoutInfo.totalItemsCount - 3 || last == 0)) list.scrollToItem(count - 1)
    }
    Column(Modifier.fillMaxSize().imePadding()) {
        Text(
            model.session.name, style = MaterialTheme.typography.titleLarge, maxLines = 1, overflow = TextOverflow.Ellipsis,
            modifier = Modifier.padding(horizontal = 20.dp, vertical = 12.dp))
        (refused?.takeIf { it.isNotEmpty() } ?: model.problem)?.let {
            Text(it, color = MaterialTheme.colorScheme.error, modifier = Modifier.padding(horizontal = 20.dp, vertical = 4.dp))
        }
        LazyColumn(Modifier.weight(1f).fillMaxWidth(), state = list, verticalArrangement = Arrangement.spacedBy(10.dp)) {
            items(rows.orEmpty(), key = { it.id }) { row -> Line(row) { model.toggle(row) } }
            items(model.waiting, key = { "waiting " + it.id }) { message ->
                Bubble(message.text, mine = true, note = if (message.state == "failed" || message.state == "held") "Not sent" else "Sending")
            }
        }
        Row(Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 8.dp), verticalAlignment = Alignment.Bottom) {
            OutlinedTextField(draft, { draft = it; refused = null }, placeholder = { Text("Message") }, maxLines = 6, modifier = Modifier.weight(1f))
            TextButton(
                {
                    refused = model.say(draft)
                    if (refused == null) draft = ""
                }, enabled = draft.isNotBlank()) { Text("Send") }
        }
    }
}

@Composable
private fun Bubble(text: String, mine: Boolean, note: String? = null) {
    Box(Modifier.fillMaxWidth().padding(horizontal = 16.dp), contentAlignment = if (mine) Alignment.CenterEnd else Alignment.CenterStart) {
        Column(horizontalAlignment = if (mine) Alignment.End else Alignment.Start) {
            Text(
                text,
                modifier = Modifier.widthIn(max = 320.dp).clip(RoundedCornerShape(16.dp))
                    .background(if (mine) MaterialTheme.colorScheme.primaryContainer else MaterialTheme.colorScheme.surfaceVariant)
                    .padding(horizontal = 14.dp, vertical = 9.dp))
            note?.let { Text(it, style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant) }
        }
    }
}

@Composable
private fun Line(row: ChatRow, toggle: () -> Unit) {
    val quiet = MaterialTheme.colorScheme.onSurfaceVariant
    when (row.kind) {
        "user" -> Bubble(row.text, mine = true)
        "peer" -> Column {
            row.from?.let { Text(it, style = MaterialTheme.typography.labelSmall, color = quiet, modifier = Modifier.padding(horizontal = 20.dp)) }
            Bubble(row.text, mine = false)
        }
        "assistant" -> Text(row.text, modifier = Modifier.padding(horizontal = 20.dp))
        "fold" -> Text(
            (if (row.expanded) "▾ " else "▸ ") + row.text.ifEmpty { "Worked" },
            style = MaterialTheme.typography.bodyMedium, color = quiet, maxLines = 2, overflow = TextOverflow.Ellipsis,
            modifier = Modifier.fillMaxWidth().clickable(onClick = toggle).padding(horizontal = 20.dp, vertical = 4.dp))
        "tool" -> Text(
            row.text + (row.detail?.let { "  $it" } ?: ""), style = MaterialTheme.typography.bodySmall, fontFamily = FontFamily.Monospace,
            color = if (row.failed) MaterialTheme.colorScheme.error else quiet, maxLines = 2, overflow = TextOverflow.Ellipsis,
            modifier = Modifier.padding(horizontal = 28.dp))
        else -> Text(row.text, style = MaterialTheme.typography.bodyMedium, color = quiet, modifier = Modifier.padding(horizontal = 20.dp))
    }
}
