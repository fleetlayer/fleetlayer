package ai.fleetlayer.mobile.app

import platform.Intents.INInteraction
import platform.Intents.INOutgoingMessageTypeOutgoingMessageText
import platform.Intents.INSendMessageIntent
import platform.Intents.INSpeakableString

/**
 * Tells iOS each session the person opens, as a conversation they messaged (an `INSendMessageIntent` named after the
 * session, its identifier the session's address), so the share sheet offers it in its top row. Picking it there opens
 * the share extension with that session already chosen. Each fleet's are grouped under it, and deleted when the phone
 * signs out of it.
 */
class IntentSuggestions : ShareSuggestions {
    override fun opened(fleet: Account, session: HandoffSession) {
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
        val interaction = INInteraction(intent = intent, response = null)
        interaction.groupIdentifier = group(fleet)
        interaction.donateInteractionWithCompletion(null)
    }

    override fun forget(fleet: Account) {
        INInteraction.deleteInteractionsWithGroupIdentifier(group(fleet), null)
    }

    private fun group(fleet: Account) = "${fleet.address}#${fleet.id}"
}
