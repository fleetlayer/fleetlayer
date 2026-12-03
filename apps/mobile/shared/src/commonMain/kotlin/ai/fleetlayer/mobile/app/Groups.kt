package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.FleetView
import ai.fleetlayer.mobile.core.SessionIcon
import ai.fleetlayer.mobile.core.ViewGroup
import kotlin.uuid.ExperimentalUuidApi
import kotlin.uuid.Uuid

/*
 * The person's own groups, as the Groups page edits them: each change is a new view, saved with the fleet through
 * AppModel.changeView. A name is trimmed and kept to 60 characters; an empty one changes nothing.
 */

/** The longest a group's name may be. */
const val GROUP_NAME_MOST = 60

private fun groupName(typed: String): String? = typed.trim().take(GROUP_NAME_MOST).ifEmpty { null }

/** The view with a new group at the end, named `typed`. */
@OptIn(ExperimentalUuidApi::class)
fun FleetView.addingGroup(typed: String, id: String = "g" + Uuid.random().toString().lowercase().take(8)): FleetView {
    val label = groupName(typed) ?: return this
    return copy(groups = groups + ViewGroup(id = id, label = label))
}

fun FleetView.renamingGroup(id: String, typed: String): FleetView {
    val label = groupName(typed) ?: return this
    return copy(groups = groups.map { if (it.id == id) it.copy(label = label) else it })
}

fun FleetView.withGroupIcon(id: String, icon: SessionIcon?): FleetView =
    copy(groups = groups.map { if (it.id == id) it.copy(icon = icon) else it })

/** The view without a group: its sessions are ungrouped again. */
fun FleetView.removingGroup(index: Int): FleetView = copy(groups = groups.filterIndexed { i, _ -> i != index })

fun FleetView.movingGroup(from: Int, to: Int): FleetView = copy(groups = groups.moved(from, to))

/** The list with one item moved from `from` to `to`. */
fun <T> List<T>.moved(from: Int, to: Int): List<T> {
    if (from !in indices || to !in indices || from == to) return this
    val out = toMutableList()
    val item = out.removeAt(from)
    out.add(to, item)
    return out
}
