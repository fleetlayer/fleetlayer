package dev.fleetlayer.mobile

import android.content.Intent
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.BackHandler
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp

class MainActivity : ComponentActivity() {
    private lateinit var model: AppModel

    override fun onCreate(savedInstanceState: Bundle?) {
        enableEdgeToEdge()
        super.onCreate(savedInstanceState)
        model = AppModel(this, demo = intent.getBooleanExtra("demo", false))
        intent.data?.let { model.opened(it) }
        setContent {
            MaterialTheme(colorScheme = if (isSystemInDarkTheme()) darkColorScheme() else lightColorScheme()) {
                Surface(Modifier.fillMaxSize()) { Box(Modifier.safeDrawingPadding()) { App(model) } }
            }
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        intent.data?.let { model.opened(it) }
    }
}

private enum class Screen { Sessions, Settings, Licences }

@Composable
private fun App(model: AppModel) {
    var screen by remember { mutableStateOf(Screen.Sessions) }
    var licence by remember { mutableStateOf<String?>(null) }
    if (model.account == null) {
        SignInScreen(model)
        return
    }
    model.conversation?.let { conversation ->
        BackHandler { model.closeConversation() }
        ConversationScreen(conversation)
        return
    }
    BackHandler(screen != Screen.Sessions) {
        if (licence != null) licence = null else screen = if (screen == Screen.Licences) Screen.Settings else Screen.Sessions
    }
    when (screen) {
        Screen.Sessions -> SessionsScreen(model) { screen = Screen.Settings }
        Screen.Settings -> SettingsScreen(model) { screen = Screen.Licences }
        Screen.Licences -> LicencesScreen(licence) { licence = it }
    }
}

@Composable
private fun Title(text: String, action: String? = null, onAction: () -> Unit = {}) {
    Row(Modifier.fillMaxWidth().padding(start = 20.dp, end = 8.dp, top = 12.dp, bottom = 8.dp), verticalAlignment = Alignment.CenterVertically) {
        Text(text, style = MaterialTheme.typography.headlineLarge, modifier = Modifier.weight(1f))
        action?.let { TextButton(onAction) { Text(it) } }
    }
}

@Composable
private fun SignInScreen(model: AppModel) {
    val context = LocalContext.current
    var typed by remember { mutableStateOf("") }
    Column(Modifier.fillMaxSize().padding(24.dp), verticalArrangement = Arrangement.Center) {
        Text("Fleetlayer", style = MaterialTheme.typography.headlineLarge)
        OutlinedTextField(
            typed, { typed = it }, label = { Text("Fleet address") }, singleLine = true,
            keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri, imeAction = ImeAction.Go),
            keyboardActions = KeyboardActions(onGo = { model.signIn(context, typed) }),
            modifier = Modifier.fillMaxWidth().padding(top = 24.dp))
        Button({ model.signIn(context, typed) }, enabled = typed.isNotBlank() && !model.busy, modifier = Modifier.fillMaxWidth().padding(top = 16.dp)) {
            Text("Sign in")
        }
        model.problem?.let { Text(it, color = MaterialTheme.colorScheme.error, modifier = Modifier.padding(top = 16.dp)) }
    }
}

/** The mark beside a session: who it's waiting on. */
@Composable
private fun Mark(mark: String) {
    val color = when (mark) {
        "needsYou" -> Color(0xFFE5484D)
        "working" -> Color(0xFF3E9B4F)
        "justFinished", "unread" -> Color(0xFF3B82F6)
        else -> Color.Transparent
    }
    Box(Modifier.size(10.dp).clip(CircleShape).background(color))
}

@Composable
private fun SessionsScreen(model: AppModel, settings: () -> Unit) {
    Column(Modifier.fillMaxSize()) {
        Title("Sessions", "Settings", settings)
        model.problem?.let { Text(it, color = MaterialTheme.colorScheme.error, modifier = Modifier.padding(horizontal = 20.dp, vertical = 4.dp)) }
        LazyColumn(Modifier.fillMaxSize()) {
            for (section in model.sections.orEmpty()) {
                section.title?.let { title ->
                    item(key = "title " + section.id) {
                        Text(
                            title, style = MaterialTheme.typography.labelLarge, color = MaterialTheme.colorScheme.onSurfaceVariant,
                            modifier = Modifier.padding(start = 20.dp, top = 20.dp, bottom = 4.dp))
                    }
                }
                items(section.sessions, key = { it.id }) { row ->
                    Row(Modifier.fillMaxWidth().clickable { model.open(row) }.padding(horizontal = 20.dp, vertical = 10.dp), verticalAlignment = Alignment.CenterVertically) {
                        Mark(row.mark)
                        Column(Modifier.padding(start = 14.dp)) {
                            Text(row.name, style = MaterialTheme.typography.bodyLarge, maxLines = 1, overflow = TextOverflow.Ellipsis)
                            row.summary?.let {
                                Text(
                                    it, style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant,
                                    maxLines = 2, overflow = TextOverflow.Ellipsis)
                            }
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun SettingsScreen(model: AppModel, licences: () -> Unit) {
    Column(Modifier.fillMaxSize()) {
        Title("Settings")
        Text(
            model.account?.address?.removePrefix("https://")?.trimEnd('/') ?: "", color = MaterialTheme.colorScheme.onSurfaceVariant,
            modifier = Modifier.padding(horizontal = 20.dp, vertical = 8.dp))
        Text("Open-source licences", modifier = Modifier.fillMaxWidth().clickable(onClick = licences).padding(horizontal = 20.dp, vertical = 14.dp))
        Text(
            "Sign out", color = MaterialTheme.colorScheme.error,
            modifier = Modifier.fillMaxWidth().clickable { model.signOut() }.padding(horizontal = 20.dp, vertical = 14.dp))
    }
}

/** The licences of what the app carries: the texts are the files in `android-core/licenses`, packed as assets. */
@Composable
private fun LicencesScreen(open: String?, choose: (String?) -> Unit) {
    val assets = LocalContext.current.assets
    if (open != null) {
        val text = remember(open) { runCatching { assets.open("licenses/$open").use { it.readBytes().decodeToString() } }.getOrDefault("") }
        Column(Modifier.fillMaxSize()) {
            Title(open.removeSuffix(".txt"))
            Text(
                text, style = MaterialTheme.typography.bodySmall, fontFamily = FontFamily.Monospace,
                modifier = Modifier.verticalScroll(rememberScrollState()).padding(horizontal = 20.dp))
        }
        return
    }
    val names = remember { assets.list("licenses").orEmpty().sorted() }
    Column(Modifier.fillMaxSize()) {
        Title("Licences")
        LazyColumn {
            items(names) { name ->
                Text(name.removeSuffix(".txt"), modifier = Modifier.fillMaxWidth().clickable { choose(name) }.padding(horizontal = 20.dp, vertical = 14.dp))
            }
        }
    }
}
