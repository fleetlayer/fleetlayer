package ai.fleetlayer.mobile.ui

import ai.fleetlayer.mobile.app.MadeKey
import ai.fleetlayer.mobile.app.OutsideAgentsState
import ai.fleetlayer.mobile.core.OutsideAgent
import ai.fleetlayer.mobile.core.OutsideAnswer
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import kotlin.time.Instant

/*
 * Settings › Outside agents (sc-12803): agents in other apps that reach the fleet's sessions through the door with a
 * key of their own. The same words as the dashboard's page (plugins/dashboard/src/web/outside.rs).
 */

/** The person's outside agents (an admin's: everyone's), and the form that adds one. A key just made shows once, on top. */
@Composable
fun OutsideAgentsPage(back: () -> Unit, push: (Route) -> Unit) {
    val model = LocalModel.current
    val state = remember(model.client) { model.outsideAgents() } ?: return Pushed("Outside agents", back)
    val startPage = LocalStartPage.current
    LaunchedEffect(state) {
        state.load()
        // The pictures' key shown once (`-demoPage outside.key`): an agent added as a person adds one.
        if (startPage == "outside.key" && state.made == null && state.list?.agent("fig@muse") == null) {
            state.name = "fig"
            state.app = "muse"
            state.add()
        }
    }
    // Shown once: gone with the page.
    DisposableEffect(state) { onDispose { if (state.made?.added == true) state.forgetKey() } }
    Pushed("Outside agents", back) {
        FormScroll {
            state.made?.takeIf { it.added }?.let { KeyOnce(it) }
            state.done?.let { Done(it) }
            val list = state.list
            val failed = state.loadFailed
            when {
                list == null && failed == null -> Box(Modifier.fillMaxWidth().padding(top = 40.dp)) { Spinner(Modifier.align(Alignment.Center)) }
                list == null -> {
                    FormSection { row { FormRow(it) { Txt(failed ?: "", Type.body, colours.red) } } }
                    FormSection { row { ButtonRow(it, "Try again") { model.rootWork { state.load() } } } }
                }
                list.agents.isEmpty() -> {
                    Column(
                        Modifier.fillMaxWidth().padding(top = 48.dp, start = 40.dp, end = 40.dp),
                        horizontalAlignment = Alignment.CenterHorizontally,
                        verticalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        Txt("Agents in other apps show up here", Type.headline, align = TextAlign.Center, modifier = Modifier.widthIn(max = 420.dp))
                        Txt("Add one to get its key. A rule then lets it message your sessions.", Type.subheadline, colours.secondary, align = TextAlign.Center, modifier = Modifier.widthIn(max = 420.dp))
                    }
                    AddSection(state, header = null)
                }
                else -> {
                    FormSection {
                        for (agent in list.agents) row { AgentRow(it, agent, list.admin) { push(Route.OutsideAgent(agent.address)) } }
                    }
                    AddSection(state, header = "Add an outside agent")
                }
            }
        }
    }
}

/** An agent: its title and address, who it may message, whose it is (to an admin) and its answers waiting. */
@Composable
private fun AgentRow(place: Place, agent: OutsideAgent, admin: Boolean, open: () -> Unit) {
    FormRow(place, onClick = open, minHeight = 60.dp) {
        Column(Modifier.weight(1f).padding(vertical = 4.dp), verticalArrangement = Arrangement.spacedBy(2.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Txt(agent.name, Type.body, maxLines = 1, modifier = Modifier.weight(1f, fill = false))
                if (agent.title != null) {
                    Spacer(Modifier.width(6.dp))
                    Txt(agent.address, Type.body, colours.secondary, maxLines = 1)
                }
            }
            val line = listOfNotNull(agent.reachWords, agent.ownerHandle.takeIf { admin && it.isNotEmpty() }?.let { "for\u00A0$it" }, agent.answerWords)
            Txt(line.joinToString(" · "), Type.footnote, colours.secondary)
        }
        Spacer(Modifier.width(10.dp))
        Chevron()
    }
}

/** The form that adds one: its name and its app make its address. The screen's one main action. */
@Composable
private fun AddSection(state: OutsideAgentsState, header: String?) {
    val model = LocalModel.current
    FormSection(header = header, footer = state.failed, footerColour = colours.red) {
        row { FieldRow(it, "kiwi", state.name, { state.name = it }, leading = { Label("Name") }) }
        row { FieldRow(it, "muse", state.app, { state.app = it }, leading = { Label("App") }) }
        row { ButtonRow(it, "Add outside agent", enabled = state.canAdd) { model.rootWork { state.add() } } }
    }
}

@Composable
private fun Label(title: String) {
    Txt(title, Type.body, maxLines = 1, modifier = Modifier.width(56.dp))
}

/** What the last change did, in one line. */
@Composable
private fun Done(words: String) {
    Notice(NoticeKind.SUCCESS, words, Modifier.padding(horizontal = Measure.cardSide).padding(top = SECTION_GAP))
}

/** A key just made, shown this once, with Copy. Kept out of screenshots while it shows. */
@Composable
private fun KeyOnce(made: MadeKey) {
    HideFromScreenshots()
    val copy = rememberSecretCopier()
    var copied by remember(made) { mutableStateOf(false) }
    val footer = if (copied) {
        "Copied. Paste it into the app's settings within 2 minutes: it isn't shown again."
    } else {
        "Paste it into the app's settings now: it isn't shown again."
    }
    FormSection(footer = footer) {
        row {
            FormRow(it) {
                Column(Modifier.weight(1f).padding(vertical = 6.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                    Txt("Key for ${made.address}", Type.body.weight(FontWeight.SemiBold))
                    SelectionContainer { Txt(made.key, Type.footnote.mono(), colours.secondary) }
                }
                Spacer(Modifier.width(10.dp))
                MiniButton(if (copied) "Copied" else "Copy") {
                    copy(made.key)
                    copied = true
                }
            }
        }
    }
}

/** One outside agent: its address, who it may message, its answers waiting, a new key and removing it. */
@Composable
fun OutsideAgentPage(address: String, back: () -> Unit) {
    val model = LocalModel.current
    val state = remember(model.client) { model.outsideAgents() } ?: return Pushed(address, back)
    LaunchedEffect(state, address) {
        state.settle()
        state.openInbox(address)
        state.load()
    }
    DisposableEffect(state, address) { onDispose { if (state.made?.let { !it.added && it.address == address } == true) state.forgetKey() } }
    var confirming by remember { mutableStateOf<String?>(null) }
    val list = state.list
    val agent = list?.agent(address)
    Pushed(agent?.name ?: address, back) {
        if (list != null && agent == null) {
            Box(Modifier.fillMaxSize()) { Empty("That outside agent isn't there any more") }
        } else FormScroll {
            state.made?.takeIf { !it.added && it.address == address }?.let { KeyOnce(it) }
            state.done?.let { Done(it) }
            FormSection {
                row { ValueRow(it, "Address", address) }
                if (agent != null && list.admin && agent.ownerHandle.isNotEmpty()) row { ValueRow(it, "Person", agent.ownerHandle) }
                agent?.keyMadeAt?.let { at -> row { ValueRow(it, "Key made", shortly(Instant.fromEpochMilliseconds(at))) } }
                if (agent != null) row { FormRow(it) { Txt(agent.reachWords, Type.body, if (agent.reaches.isEmpty()) colours.secondary else colours.label) } }
            }
            Answers(state, address) { confirming = "clear" }
            FormSection(footer = state.failed, footerColour = colours.red) {
                row { ButtonRow(it, "New key", enabled = !state.busy) { confirming = "key" } }
                row { ButtonRow(it, "Remove", colours.red, enabled = !state.busy) { confirming = "remove" } }
            }
        }
    }
    when (confirming) {
        "key" -> Confirm(
            "Give $address a new key?", "The key it has now stops working.", "New key", destructive = false,
            act = { model.rootWork { state.newKey(address) } }, dismiss = { confirming = null },
        )
        "remove" -> Confirm(
            "Remove $address?", "Its key stops working and its answers are deleted.", "Remove",
            act = { model.rootWork { if (state.remove(address)) back() } }, dismiss = { confirming = null },
        )
        "clear" -> Confirm(
            "Delete every answer waiting for $address?", "It won't be able to read them.", "Clear answers",
            act = { model.rootWork { state.clearInbox(address) } }, dismiss = { confirming = null },
        )
    }
}

/** The answers the fleet's sessions wrote back, waiting for the agent to read them, and Clear answers. */
@Composable
private fun Answers(state: OutsideAgentsState, address: String, clear: () -> Unit) {
    val answers = state.answers.takeIf { state.inboxOf == address }
    val failed = state.inboxFailed.takeIf { state.inboxOf == address }
    FormSection(header = "Answers") {
        when {
            failed != null -> row { FormRow(it) { Txt("Couldn't read them: $failed", Type.body, colours.red) } }
            answers == null -> row { FormRow(it) { Spinner() } }
            answers.isEmpty() -> row { FormRow(it) { Txt("No answers waiting.", Type.body, colours.secondary) } }
            else -> {
                for (answer in answers) row { AnswerRow(it, answer) }
                row { ButtonRow(it, "Clear answers", colours.red, enabled = !state.busy, go = clear) }
            }
        }
    }
}

@Composable
private fun AnswerRow(place: Place, answer: OutsideAnswer) {
    FormRow(place) {
        Column(Modifier.weight(1f).padding(vertical = 6.dp), verticalArrangement = Arrangement.spacedBy(3.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Txt(answer.fromName, Type.subheadline.weight(FontWeight.SemiBold), maxLines = 1, modifier = Modifier.weight(1f))
                answer.at?.let { Txt(shortly(Instant.fromEpochMilliseconds(it)), Type.footnote, colours.secondary, maxLines = 1) }
            }
            SelectionContainer { Txt(answer.text, Type.body) }
        }
    }
}
