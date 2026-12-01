package dev.fleetlayer.mobile

import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import dev.fleetlayer.core.FleetlayerCore
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.put

/** One row of the Sessions list, as the shared core arranged it. */
data class SessionRow(val id: String, val name: String, val mark: String, val summary: String?)

data class Section(val title: String?, val sessions: List<SessionRow>)

// A made-up fleet, until sign-in is here: the same shape the control plane sends.
private const val FLEET = """
{"nodes": [{"name": "studio", "machine": "Studio", "user": "sam", "online": true}],
 "sessions": [
   {"node": "studio", "sessionId": "a1", "cwd": "/home/sam/app", "meta": {"tab": "planning", "order": 0, "status": "blocked", "running": true, "prompt": {"id": "p1"}},
    "summary": {"text": "Split the migration in two?"}},
   {"node": "studio", "sessionId": "a2", "meta": {"tab": "docs", "order": 1, "status": "working", "running": true}, "summary": {"text": "Reading the current guide"}},
   {"node": "studio", "sessionId": "a3", "meta": {"tab": "review", "order": 2, "status": "idle", "running": true}}
 ]}
"""

class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val core = FleetlayerCore("https://demo.invalid/") { null }
        val arranged = core.call("arrange", buildJsonObject {
            put("fleet", Json.parseToJsonElement(FLEET)); put("grouping", "machine"); put("nowMs", System.currentTimeMillis())
        })
        val sections = arranged.jsonObject.getValue("sections").jsonArray.map { section ->
            Section(
                section.jsonObject["title"]?.jsonPrimitive?.content,
                section.jsonObject.getValue("sessions").jsonArray.map { it.jsonObject }.map {
                    SessionRow(
                        it.getValue("id").jsonPrimitive.content, it.getValue("name").jsonPrimitive.content,
                        it.getValue("mark").jsonPrimitive.content, it["summary"]?.jsonPrimitive?.content)
                })
        }
        setContent {
            MaterialTheme {
                Surface(Modifier.fillMaxSize()) {
                    LazyColumn(Modifier.safeDrawingPadding().padding(horizontal = 20.dp)) {
                        item { Text("Sessions", style = MaterialTheme.typography.headlineLarge, modifier = Modifier.padding(vertical = 12.dp)) }
                        for (section in sections) {
                            section.title?.let { title -> item { Text(title, style = MaterialTheme.typography.labelLarge, modifier = Modifier.padding(top = 12.dp)) } }
                            items(section.sessions, key = { it.id }) { row ->
                                Column(Modifier.padding(vertical = 10.dp)) {
                                    Text("${row.name}  ·  ${row.mark}", style = MaterialTheme.typography.bodyLarge)
                                    row.summary?.let { Text(it, style = MaterialTheme.typography.bodyMedium) }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
