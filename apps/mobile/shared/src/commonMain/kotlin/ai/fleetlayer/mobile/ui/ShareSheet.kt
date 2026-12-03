package ai.fleetlayer.mobile.ui

import ai.fleetlayer.mobile.app.Sharing
import ai.fleetlayer.mobile.core.DisplayClock
import ai.fleetlayer.mobile.core.SessionShare
import ai.fleetlayer.mobile.core.ShareLength
import ai.fleetlayer.mobile.core.ShareLevel
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.unit.dp
import kotlin.time.Instant
import kotlinx.coroutines.launch

/**
 * A session's Share sheet: whom it's shared with, each with Stop sharing, and sharing it with a person or a team, to
 * read or to chat, for a while. Share is in its bar.
 */
@Composable
fun ShareSheet(sharing: Sharing, dismiss: () -> Unit) {
    val scope = rememberCoroutineScope()
    // What it's shared with now, read again each time the sheet opens.
    LaunchedEffect(sharing) { sharing.load() }
    val busy = sharing.busy
    Sheet(
        "Share",
        fraction = 0.92f,
        dismiss = dismiss,
        leading = SheetButton("Done", go = dismiss),
        trailing = SheetButton("Share", prominent = true, enabled = sharing.canShare) { scope.launch { sharing.share() } },
    ) {
        FormScroll(Modifier.graphicsLayer { alpha = if (busy) 0.6f else 1f }) {
            (sharing.problem ?: sharing.waiting)?.let { said ->
                Txt(
                    said,
                    Type.footnote,
                    if (sharing.problem != null) colours.red else colours.secondary,
                    Modifier.padding(start = Measure.cardSide + Measure.rowSide, end = Measure.cardSide + Measure.rowSide, top = 4.dp),
                )
            }
            val shares = sharing.shares
            if (shares.isNotEmpty()) {
                FormSection(header = "Shared with", gap = 8.dp) {
                    for (share in shares) {
                        row { place ->
                            FormRow(place, minHeight = 58.dp) {
                                Column(Modifier.weight(1f).padding(vertical = 4.dp), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                                    Txt(shareTitle(share), Type.body, maxLines = 1)
                                    Txt(shareLine(share), Type.footnote, colours.secondary, maxLines = 2)
                                }
                                Spacer(Modifier.width(10.dp))
                                MiniButton("Stop sharing", enabled = !busy, destructive = true) { scope.launch { sharing.end(share) } }
                            }
                        }
                    }
                }
            }
            val people = sharing.people
            FormSection(header = "Share with", gap = if (shares.isEmpty()) 8.dp else SECTION_GAP) {
                if (people.people.isEmpty() && people.teams.isEmpty()) {
                    row { FieldRow(it, "A handle, or team:name", sharing.to, { typed -> sharing.to = typed }) }
                } else {
                    for (person in people.people) {
                        row { place -> Pick(place, person.label, sharing.to == person.handle) { sharing.to = person.handle } }
                    }
                    for (team in people.teams) {
                        row { place -> Pick(place, "Team $team", sharing.to == "team:$team") { sharing.to = "team:$team" } }
                    }
                }
            }
            FormSection(
                header = "They may",
                footer = when (sharing.level) {
                    ShareLevel.READ -> "See it in their sessions and read its conversation."
                    ShareLevel.CHAT -> "Also talk to it and approve its prompts, as if they were you. Your passkey is asked for first."
                },
            ) {
                row { SegmentedRow(it, listOf("Read" to ShareLevel.READ, "Chat" to ShareLevel.CHAT), sharing.level) { level -> sharing.level = level } }
            }
            FormSection {
                row {
                    MenuRow(
                        it,
                        "For",
                        sharing.length.title,
                        ShareLength.entries.map { length -> MenuItem(length.title, chosen = length == sharing.length) { sharing.length = length } },
                    )
                }
            }
        }
    }
}

/** One choice of whom: ticked when chosen. */
@Composable
private fun Pick(place: Place, title: String, chosen: Boolean, choose: () -> Unit) {
    FormRow(place, onClick = choose) {
        Txt(title, Type.body, modifier = Modifier.weight(1f), maxLines = 1)
        if (chosen) Symbol(Symbols.checkmark, colours.accent, 17.dp)
    }
}

/** Whom a share is with: their name, or the handle or team. */
private fun shareTitle(share: SessionShare): String =
    share.name?.takeIf { share.team == null && it.isNotEmpty() } ?: share.whom

/** A share's line: the handle (under a name), what it lets them do, and how long. */
internal fun shareLine(share: SessionShare, now: Instant = DisplayClock.now): String = buildList {
    if (share.team == null && !share.name.isNullOrEmpty() && !share.handle.isNullOrEmpty()) add(share.handle)
    add(if (share.level == ShareLevel.CHAT) "Chat: talks to it and approves its prompts" else "Read")
    val ends = share.ends
    add(if (ends == null) "until you stop it" else "ends ${inWords(ends, now, named = false)}")
}.joinToString(" · ")
