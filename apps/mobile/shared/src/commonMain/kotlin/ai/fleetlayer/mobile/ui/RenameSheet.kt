package ai.fleetlayer.mobile.ui

import ai.fleetlayer.mobile.core.Session
import androidx.compose.foundation.layout.padding
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.launch

/**
 * Renames a session's tab (sc-12754), so it goes by the new name everywhere. `rename` answers null once its machine
 * has renamed it, else why not. The sheet stays, its button busy, until the machine says so, then closes; a refusal
 * shows in the sheet with the name still there to change.
 */
@Composable
fun RenameSheet(session: Session, rename: suspend (String) -> String?, dismiss: () -> Unit) {
    val scope = rememberCoroutineScope()
    val was = session.tab.orEmpty()
    var name by remember { mutableStateOf(was) }
    var busy by remember { mutableStateOf(false) }
    var problem by remember { mutableStateOf<String?>(null) }
    val tab = name.trim()
    val ok = renameOk(tab)
    Sheet(
        "Rename",
        dismiss = dismiss,
        leading = SheetButton("Cancel", go = dismiss),
        trailing = SheetButton(if (busy) "Saving…" else "Save", prominent = true, enabled = !busy && ok && tab != was) {
            busy = true
            problem = null
            scope.launch {
                try {
                    problem = rename(tab)
                    if (problem == null) dismiss()
                } finally {
                    busy = false
                }
            }
        },
    ) {
        FormScroll {
            problem?.let { Notice(NoticeKind.ERROR, it, Modifier.padding(horizontal = Measure.cardSide).padding(top = 4.dp, bottom = 8.dp)) }
            FormSection(
                header = "On ${session.node}",
                // The dashboard's Rename says the same (plugins/dashboard/src/web/act.rs, RENAME_NOTE).
                footer = if (tab.isNotEmpty() && !ok) "Up to 64 characters, with no @ or `, not starting with -." else "Messages and approvals sent to the old name won't arrive.",
            ) {
                row { FieldRow(it, "Name", name, { typed -> if (!busy) name = typed }) }
            }
        }
    }
}

/** Whether `tab` can be a session's new name, as its machine checks: the same rules, so Rename is never refused here. */
internal fun renameOk(tab: String): Boolean {
    val reserved = listOf("person:", "team:", "role:", "group:", "service:", "owned-by:", "support:", "plugin:")
    return tab.isNotEmpty() && tab == tab.trim() && tab.length <= 64 && !tab.startsWith("-") && tab != "*" &&
        tab.none { it == '@' || it == '`' || it.isISOControl() || it in "  ‪‫‬‭‮⁦⁧⁨⁩‎‏" } &&
        reserved.none { tab.lowercase().startsWith(it) }
}
