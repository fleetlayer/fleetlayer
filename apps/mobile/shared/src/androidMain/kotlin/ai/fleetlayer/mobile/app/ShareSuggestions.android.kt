package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.HexColour
import ai.fleetlayer.mobile.core.SessionIcon
import android.content.Context
import android.content.Intent
import android.content.pm.ShortcutInfo
import android.content.pm.ShortcutManager
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.Rect
import android.graphics.RectF
import android.graphics.Typeface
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

    override fun opened(fleet: Account, session: HandoffSession, icon: SessionIcon?, picture: ByteArray?) {
        val manager = shortcuts ?: return
        // The session's saved picture, else its initials or its icon's letters on a colour (sc-10155).
        val drawn = picture?.let { BitmapFactory.decodeByteArray(it, 0, it.size) } ?: draw(SuggestionArt.of(session.name, icon) { null })
        val open = context.packageManager.getLaunchIntentForPackage(context.packageName)?.setAction(Intent.ACTION_MAIN) ?: return
        val shortcut = ShortcutInfo.Builder(context, id(fleet, session.address))
            .setShortLabel(session.name)
            .setLongLabel("${session.name} on ${session.node}")
            .setIcon(Icon.createWithAdaptiveBitmap(adaptive(drawn)))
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
        private const val SIZE = 216

        /** An adaptive icon's full square, the picture in the middle two thirds that every mask shows. */
        private fun adaptive(picture: Bitmap): Bitmap {
            val out = Bitmap.createBitmap(SIZE, SIZE, Bitmap.Config.ARGB_8888)
            val canvas = Canvas(out)
            canvas.drawColor(picture.getPixel(0, 0))
            val inset = SIZE / 6f
            canvas.drawBitmap(picture, null, RectF(inset, inset, SIZE - inset, SIZE - inset), Paint(Paint.FILTER_BITMAP_FLAG))
            return out
        }

        /** The letters on their colour. A session whose icon is one from the set shows its initials here: the icon font is the app's. */
        private fun draw(art: SuggestionArt): Bitmap {
            val size = SIZE * 2 / 3
            val out = Bitmap.createBitmap(size, size, Bitmap.Config.ARGB_8888)
            val canvas = Canvas(out)
            canvas.drawColor(argb(art.fill))
            val paint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
                color = argb(art.ink)
                typeface = Typeface.DEFAULT_BOLD
                textSize = size * if (art.text.length > 1) 0.4f else 0.48f
                textAlign = Paint.Align.CENTER
            }
            val bounds = Rect().also { paint.getTextBounds(art.text, 0, art.text.length, it) }
            canvas.drawText(art.text, size / 2f, size / 2f - bounds.exactCenterY(), paint)
            return out
        }

        private fun argb(c: HexColour.Rgb): Int =
            android.graphics.Color.rgb((c.red * 255).toInt(), (c.green * 255).toInt(), (c.blue * 255).toInt())

        /** The share target's category, as `res/xml/shortcuts.xml` names it. */
        const val CATEGORY = "ai.fleetlayer.mobile.category.SHARE_TARGET"

        private fun prefix(fleet: Account) = "${fleet.address}#${fleet.id}|"

        private fun id(fleet: Account, address: String) = prefix(fleet) + address

        /** The session a sharing shortcut's ID names (Intent.EXTRA_SHORTCUT_ID), by address. */
        fun sessionOf(shortcutId: String?): String? = shortcutId?.substringAfterLast('|', "")?.takeIf { it.isNotEmpty() }
    }
}
