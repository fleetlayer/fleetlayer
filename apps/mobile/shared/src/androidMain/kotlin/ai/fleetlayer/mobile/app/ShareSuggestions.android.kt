package ai.fleetlayer.mobile.app

import android.content.Context
import android.content.Intent
import android.content.pm.ShortcutInfo
import android.content.pm.ShortcutManager
import android.graphics.drawable.Icon
import android.os.Build

/**
 * Android's sharing shortcuts: each session the person opens becomes a long-lived shortcut in the share target's
 * category (`res/xml/shortcuts.xml` in the app), so Android's share sheet offers it in its top row. Picking it there
 * starts the share activity with that session already chosen ([sessionOf] reads its ID). A fleet's go when the phone
 * signs out of it. The shortcut's own intent, from the launcher's menu, opens the app.
 */
class ShortcutSuggestions(private val context: Context) : ShareSuggestions {
    private val shortcuts: ShortcutManager? get() = context.getSystemService(ShortcutManager::class.java)

    override fun opened(fleet: Account, session: HandoffSession) {
        val manager = shortcuts ?: return
        val open = context.packageManager.getLaunchIntentForPackage(context.packageName)?.setAction(Intent.ACTION_MAIN) ?: return
        val shortcut = ShortcutInfo.Builder(context, id(fleet, session.address))
            .setShortLabel(session.name)
            .setLongLabel("${session.name} on ${session.node}")
            .setIcon(Icon.createWithResource(context, context.applicationInfo.icon))
            .setCategories(setOf(CATEGORY))
            .setLongLived(true)
            .setIntent(open)
            .setRank(0)
            .build()
        runCatching {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                manager.pushDynamicShortcut(shortcut)
            } else {
                val kept = manager.dynamicShortcuts.filter { it.id != shortcut.id }
                val room = manager.maxShortcutCountPerActivity - 1
                if (kept.size > room) manager.removeDynamicShortcuts(kept.sortedBy { it.rank }.drop(room).map { it.id })
                manager.addDynamicShortcuts(listOf(shortcut))
            }
        }
    }

    override fun forget(fleet: Account) {
        val manager = shortcuts ?: return
        val ids = manager.dynamicShortcuts.map { it.id }.filter { it.startsWith(prefix(fleet)) }
        if (ids.isEmpty()) return
        runCatching {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) manager.removeLongLivedShortcuts(ids) else manager.removeDynamicShortcuts(ids)
        }
    }

    companion object {
        /** The share target's category, as `res/xml/shortcuts.xml` names it. */
        const val CATEGORY = "ai.fleetlayer.mobile.category.SHARE_TARGET"

        private fun prefix(fleet: Account) = "${fleet.address}#${fleet.id}|"

        private fun id(fleet: Account, address: String) = prefix(fleet) + address

        /** The session a sharing shortcut's ID names (Intent.EXTRA_SHORTCUT_ID), by address. */
        fun sessionOf(shortcutId: String?): String? = shortcutId?.substringAfterLast('|', "")?.takeIf { it.isNotEmpty() }
    }
}
