package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.HexColour
import ai.fleetlayer.mobile.core.SessionIcon
import ai.fleetlayer.mobile.resources.Res
import ai.fleetlayer.mobile.ui.IconSet
import ai.fleetlayer.mobile.ui.toNSData
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.jetbrains.compose.resources.ExperimentalResourceApi
import org.jetbrains.skia.Data
import org.jetbrains.skia.EncodedImageFormat
import org.jetbrains.skia.Font
import org.jetbrains.skia.FontMgr
import org.jetbrains.skia.FontStyle
import org.jetbrains.skia.Paint
import org.jetbrains.skia.Rect
import org.jetbrains.skia.Surface
import org.jetbrains.skia.Typeface
import platform.Intents.INImage
import platform.Intents.INInteraction
import platform.Intents.INOutgoingMessageTypeOutgoingMessageText
import platform.Intents.INSendMessageIntent
import platform.Intents.INSpeakableString

/**
 * Tells iOS each session the person opens, as a conversation they messaged (an `INSendMessageIntent` named after the
 * session, its identifier the session's address), so the share sheet offers it in its top row. Picking it there opens
 * the share extension with that session already chosen. Each fleet's are grouped under it, and deleted when the phone
 * signs out of it. Each carries a picture (sc-10155): the session's saved picture, else its icon or its initials on
 * a colour, so the row isn't a line of grey circles.
 */
class IntentSuggestions : ShareSuggestions {
    private val scope = MainScope()

    override fun opened(fleet: Account, session: HandoffSession, icon: SessionIcon?, picture: ByteArray?) {
        scope.launch {
            val image = picture ?: runCatching { withContext(Dispatchers.Default) { draw(session.name, icon) } }.getOrNull()
            val intent = INSendMessageIntent(
                recipients = null,
                outgoingMessageType = INOutgoingMessageTypeOutgoingMessageText,
                content = null,
                speakableGroupName = INSpeakableString(spokenPhrase = session.name),
                conversationIdentifier = session.address,
                serviceName = null,
                sender = null,
                attachments = null,
            )
            // The group's picture is what the share sheet's row shows for a conversation without people.
            image?.let { intent.setImage(INImage.imageWithImageData(it.toNSData()), forParameterNamed = "speakableGroupName") }
            val interaction = INInteraction(intent = intent, response = null)
            interaction.groupIdentifier = group(fleet)
            interaction.donateInteractionWithCompletion(null)
        }
    }

    override fun forget(fleet: Account) {
        INInteraction.deleteInteractionsWithGroupIdentifier(group(fleet), null)
    }

    private fun group(fleet: Account) = "${fleet.address}#${fleet.id}"

    private companion object {
        const val SIZE = 180

        /** The icon font, read once. */
        var icons: Typeface? = null

        @OptIn(ExperimentalResourceApi::class)
        suspend fun iconFont(): Typeface? {
            icons?.let { return it }
            val bytes = runCatching { Res.readBytes("font/phosphor_fill.ttf") }.getOrNull() ?: return null
            return FontMgr.default.makeFromData(Data.makeFromBytes(bytes))?.also { icons = it }
        }

        /** The suggestion's picture as a PNG: a square the share sheet rounds, the glyph or letters in its middle. */
        suspend fun draw(name: String, icon: SessionIcon?): ByteArray? {
            if (icon?.icon != null) IconSet.load()
            val art = SuggestionArt.of(name, icon) { IconSet.icon(it)?.glyph }
            val typeface = if (art.glyph) iconFont() ?: return null else FontMgr.default.legacyMakeTypeface("", FontStyle.BOLD) ?: return null
            val surface = Surface.makeRasterN32Premul(SIZE, SIZE)
            val canvas = surface.canvas
            canvas.drawRect(Rect.makeWH(SIZE.toFloat(), SIZE.toFloat()), Paint().apply { color = argb(art.fill) })
            val font = Font(typeface, SIZE * (if (art.glyph) 0.52f else if (art.text.length > 1) 0.4f else 0.48f))
            val bounds = font.measureText(art.text)
            canvas.drawString(
                art.text,
                SIZE / 2f - (bounds.left + bounds.right) / 2f,
                SIZE / 2f - (bounds.top + bounds.bottom) / 2f,
                font,
                Paint().apply {
                    color = argb(art.ink)
                    isAntiAlias = true
                },
            )
            return surface.makeImageSnapshot().encodeToData(EncodedImageFormat.PNG)?.bytes
        }

        fun argb(c: HexColour.Rgb): Int =
            (0xff shl 24) or ((c.red * 255).toInt() shl 16) or ((c.green * 255).toInt() shl 8) or (c.blue * 255).toInt()
    }
}
