package ai.fleetlayer.mobile.app

import kotlin.time.Clock
import kotlin.time.Duration.Companion.days
import kotlin.time.Instant
import kotlin.uuid.ExperimentalUuidApi
import kotlin.uuid.Uuid

/**
 * What the phone keeps for one fleet, by name: its outbox, the messages sent from here, what's typed and not sent, the
 * newest page of each conversation, and the record of each try at sending. Each is JSON text in the iPhone app's
 * shapes, so a fleet's state reads the same wherever it was written.
 *
 * Stage 4 writes these to the phone's storage (one folder per fleet, as the iPhone app's `Files` does). Until then
 * [MemoryStore] holds them for as long as the app runs.
 */
interface PhoneStore {
    fun read(name: String): String?

    /** Keeps `text` under `name`; null forgets it. */
    fun write(name: String, text: String?)
}

/** A fleet's state held in memory: gone when the app closes. */
class MemoryStore : PhoneStore {
    private val held = HashMap<String, String>()

    override fun read(name: String): String? = held[name]

    override fun write(name: String, text: String?) {
        if (text == null) held.remove(name) else held[name] = text
    }
}

/**
 * Pictures picked for a message: made small enough to send, and kept on the phone until the message is delivered
 * (the iPhone app's `Outgoing`). The names it gives out are what the outbox holds; the sender reads a message's
 * pictures by them as it goes.
 *
 * Stage 4 keeps them in the phone's storage (a folder per fleet, readable only once the phone has been unlocked).
 * Until then [MemoryPictures] holds them while the app runs.
 */
interface PictureStore {
    /** Keeps a picked picture, made at most `most` bytes; the name it's kept under, or null when it isn't a picture. */
    suspend fun keep(bytes: ByteArray, most: Int): String?

    fun read(name: String): ByteArray?

    fun remove(name: String)

    /** Forgets every picture no message holds any more, except ones kept in the last day (one being attached now). */
    fun tidy(keeping: Set<String>)
}

/** Pictures held in memory, made small by `shrink` (the platform's: a JPEG of at most 2,048 points a side). */
class MemoryPictures(
    private val shrink: suspend (ByteArray, Int) -> ByteArray?,
    private val now: () -> Instant = { Clock.System.now() },
) : PictureStore {
    private class Kept(val bytes: ByteArray, val at: Instant)

    private val held = HashMap<String, Kept>()

    @OptIn(ExperimentalUuidApi::class)
    override suspend fun keep(bytes: ByteArray, most: Int): String? {
        val small = shrink(bytes, most) ?: return null
        val name = Uuid.random().toString().lowercase() + ".jpg"
        held[name] = Kept(small, now())
        return name
    }

    override fun read(name: String): ByteArray? {
        // Only a name this store gave out: never a path.
        if (name.contains('/') || name.startsWith(".")) return null
        return held[name]?.bytes
    }

    override fun remove(name: String) {
        held.remove(name)
    }

    override fun tidy(keeping: Set<String>) {
        val day = now() - 1.days
        held.entries.removeAll { (name, kept) -> name !in keeping && kept.at < day }
    }
}

/** One store per fleet, made as each is first shown, held in memory until stage 4 keeps them on the phone. */
fun memoryStores(): (Account) -> PhoneStore {
    val stores = HashMap<String, PhoneStore>()
    return { account -> stores.getOrPut(account.id) { MemoryStore() } }
}

/** One picture store per fleet, held in memory until stage 4 keeps them on the phone. */
fun memoryPictures(shrink: suspend (ByteArray, Int) -> ByteArray?): (Account) -> PictureStore {
    val stores = HashMap<String, PictureStore>()
    return { account -> stores.getOrPut(account.id) { MemoryPictures(shrink) } }
}
