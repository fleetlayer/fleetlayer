package dev.fleetlayer.mobile

import android.content.Context
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import dev.fleetlayer.core.CoreError
import dev.fleetlayer.core.FleetlayerCore
import dev.fleetlayer.core.HttpAnswer
import dev.fleetlayer.core.HttpRequest
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import kotlinx.serialization.json.put

/** One row of the Sessions list, as the shared core arranged it. */
data class SessionRow(
    val id: String, val name: String, val address: String, val mark: String, val summary: String?, val queued: Int,
)

data class Section(val id: String, val title: String?, val sessions: List<SessionRow>)

/** What the app shows, and the one place that talks to the shared core. */
class AppModel(context: Context, private val demo: Boolean = false) {
    private val vault = Vault(context.applicationContext)
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main)
    private var core: FleetlayerCore? = null
    private var following: Job? = null

    var account by mutableStateOf(if (demo) Account("https://demo.invalid/", "") else vault.account())
        private set
    var sections by mutableStateOf<List<Section>?>(null)
        private set
    /** Why the list isn't current, when it isn't. */
    var problem by mutableStateOf<String?>(null)
        private set
    var busy by mutableStateOf(false)
        private set

    init {
        account?.let { follow(it) }
    }

    fun signIn(context: Context, typed: String) {
        if (busy) return
        busy = true
        problem = null
        scope.launch {
            try {
                SignIn.begin(context, typed)
            } catch (found: SignInProblem) {
                problem = found.text
            } finally {
                busy = false
            }
        }
    }

    /** A link that opened the app: the sign-in page's answer. */
    fun opened(link: android.net.Uri) {
        scope.launch {
            try {
                val signedIn = SignIn.finish(link) ?: return@launch
                vault.keep(signedIn)
                account = signedIn
                problem = null
                follow(signedIn)
            } catch (found: SignInProblem) {
                problem = found.text
            }
        }
    }

    fun signOut() {
        following?.cancel()
        vault.forget()
        account = null
        sections = null
        core = null
        problem = null
    }

    private fun follow(account: Account) {
        following?.cancel()
        val core = FleetlayerCore(account.address) { request -> if (demo) Demo.answer(request) else carry(request, account.token) }
        this.core = core
        following = scope.launch {
            while (isActive) {
                try {
                    val arranged = core.start("sessions", buildJsonObject {
                        put("grouping", "machine")
                        put("nowMs", System.currentTimeMillis())
                    })
                    sections = read(arranged)
                    problem = null
                } catch (error: CoreError) {
                    if (error.kind == "signedOut") {
                        // The device was removed from the person's account.
                        signOut()
                        problem = "This phone was signed out."
                        return@launch
                    }
                    problem = if (error.kind == "unreachable") "Can't reach the fleet." else "The fleet didn't answer."
                }
                delay(5_000)
            }
        }
    }

    private fun read(arranged: JsonElement): List<Section> =
        arranged.jsonObject.getValue("sections").jsonArray.map { it.jsonObject }.map { section ->
            Section(
                section.getValue("id").jsonPrimitive.content,
                section["title"]?.jsonPrimitive?.content,
                section.getValue("sessions").jsonArray.map { it.jsonObject }.map { row ->
                    SessionRow(
                        row.getValue("id").jsonPrimitive.content, row.getValue("name").jsonPrimitive.content,
                        row.getValue("address").jsonPrimitive.content, row.getValue("mark").jsonPrimitive.content,
                        row["summary"]?.jsonPrimitive?.content, row["queued"]?.jsonPrimitive?.content?.toIntOrNull() ?: 0)
                })
        }
}

/** A made-up fleet, for trying the app with no control plane (`adb shell am start … --ez demo true`). */
object Demo {
    private const val FLEET = """
{"nodes": [{"name": "studio", "machine": "Studio", "user": "sam", "online": true}, {"name": "laptop", "machine": "Laptop", "user": "sam", "online": true}],
 "sessions": [
   {"node": "studio", "sessionId": "a1", "cwd": "/home/sam/app", "meta": {"tab": "planning", "order": 0, "status": "blocked", "running": true, "prompt": {"id": "p1"}},
    "summary": {"text": "Split the migration in two?"}},
   {"node": "studio", "sessionId": "a2", "meta": {"tab": "docs", "order": 1, "status": "working", "running": true}, "summary": {"text": "Reading the current guide"}},
   {"node": "studio", "sessionId": "a3", "meta": {"tab": "review", "order": 2, "status": "idle", "running": true}},
   {"node": "laptop", "sessionId": "b1", "meta": {"tab": "release notes", "order": 0, "status": "working", "running": true}, "summary": {"text": "Drafting this week's notes"}}
 ]}
"""

    fun answer(request: HttpRequest): HttpAnswer =
        if (request.url.contains("/v1/fleet")) HttpAnswer(200, FLEET.toByteArray()) else HttpAnswer(404, "{}".toByteArray())
}
