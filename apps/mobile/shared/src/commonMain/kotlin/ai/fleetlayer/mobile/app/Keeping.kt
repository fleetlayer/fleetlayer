package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.asObject
import ai.fleetlayer.mobile.core.asString
import ai.fleetlayer.mobile.core.lenient
import ai.fleetlayer.mobile.core.readJson
import kotlin.time.Clock
import kotlin.time.Duration.Companion.days
import kotlin.time.Instant
import kotlin.uuid.ExperimentalUuidApi
import kotlin.uuid.Uuid
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

/**
 * What the phone keeps for one fleet, by name: its outbox, the messages sent from here, what's typed and not sent, the
 * newest page of each conversation, and the record of each try at sending. Each is JSON text in the iPhone app's
 * shapes, so a fleet's state reads the same wherever it was written.
 *
 * [FileStore] keeps them in the phone's storage, named as the iPhone app's `Files` names them; [MemoryStore] holds
 * them for as long as the app runs (the made-up fleet's launch, tests).
 */
interface PhoneStore {
    fun read(name: String): String?

    /** Keeps `text` under `name`; null forgets it. */
    fun write(name: String, text: String?)

    /** Forgets everything kept for the fleet: the phone was signed out of it. */
    fun clear()
}

/** A fleet's state held in memory: gone when the app closes. */
class MemoryStore : PhoneStore {
    private val held = HashMap<String, String>()

    override fun read(name: String): String? = held[name]

    override fun write(name: String, text: String?) {
        if (text == null) held.remove(name) else held[name] = text
    }

    override fun clear() {
        held.clear()
    }
}

/**
 * Pictures picked for a message, made small enough to send, and files, kept as they are: on the phone until the
 * message is delivered (the iPhone app's `Outgoing`). The names it gives out are what the outbox holds; the sender
 * reads a message's pictures and files by them as it goes.
 *
 * [FilePictures] keeps them in the phone's storage (a folder per fleet, readable only once the phone has been
 * unlocked); [MemoryPictures] holds them while the app runs.
 */
interface PictureStore {
    /** Keeps a picked picture, made at most `most` bytes; the name it's kept under, or null when it isn't a picture. */
    suspend fun keep(bytes: ByteArray, most: Int): String?

    /**
     * Keeps a picked file exactly as it is, never opened: the name it's kept under (never the file's own), or null
     * when it couldn't be kept.
     */
    fun keepFile(bytes: ByteArray): String?

    fun read(name: String): ByteArray?

    fun remove(name: String)

    /** Forgets every picture no message holds any more, except ones kept in the last day (one being attached now). */
    fun tidy(keeping: Set<String>)

    /** Forgets every picture: the phone was signed out of the fleet. */
    fun forget()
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

    @OptIn(ExperimentalUuidApi::class)
    override fun keepFile(bytes: ByteArray): String? {
        val name = Uuid.random().toString().lowercase() + ".file"
        held[name] = Kept(bytes.copyOf(), now())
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

    override fun forget() {
        held.clear()
    }
}

/** One store per fleet, made as each is first shown, held in memory (the made-up fleet's launch, tests). */
fun memoryStores(): (Account) -> PhoneStore {
    val stores = HashMap<String, PhoneStore>()
    return { account -> stores.getOrPut(account.id) { MemoryStore() } }
}

/** One picture store per fleet, held in memory (the made-up fleet's launch, tests). */
fun memoryPictures(shrink: suspend (ByteArray, Int) -> ByteArray?): (Account) -> PictureStore {
    val stores = HashMap<String, PictureStore>()
    return { account -> stores.getOrPut(account.id) { MemoryPictures(shrink) } }
}

/**
 * The pictures saved to use as icons (a logo from the photo library, a website's own icon): kept on this phone, never
 * with the fleet. [FileIconPictures] keeps them in the app's own storage (the iPhone app's `IconPictures`, a folder
 * readable once the phone has been unlocked) and fetches a website's icon over the network; [MemoryIconPictures]
 * holds them while the app runs and finds no website's icon.
 */
interface IconPictures {
    /** Keeps a picture, made small (192 points a side at most, its shape kept): the name it's kept under, or null. */
    suspend fun keep(bytes: ByteArray): String?

    fun read(name: String): ByteArray?

    fun remove(name: String)

    /** A website's own icon (the largest it offers), as a picture's bytes; null when none was found. */
    suspend fun favicon(site: String): ByteArray?
}

/** Saved pictures held in memory, made small by `shrink` (the platform's). */
class MemoryIconPictures(private val shrink: suspend (ByteArray) -> ByteArray? = { it }) : IconPictures {
    private val held = HashMap<String, ByteArray>()

    @OptIn(ExperimentalUuidApi::class)
    override suspend fun keep(bytes: ByteArray): String? {
        val small = shrink(bytes) ?: return null
        val name = Uuid.random().toString().lowercase() + ".png"
        held[name] = small
        return name
    }

    override fun read(name: String): ByteArray? {
        // A file's name only, never a path.
        if (name.contains('/') || name.startsWith(".")) return null
        return held[name]
    }

    override fun remove(name: String) {
        held.remove(name)
    }

    /** No network here: no website answers. */
    override suspend fun favicon(site: String): ByteArray? = null
}

/**
 * The device tokens, one for each fleet, by the account's [Account.tokenName]. On iOS they're in the Keychain, as the
 * iPhone app keeps them (`KeychainTokens`); on Android in a file sealed by a key in the Android Keystore
 * ([SealedTokens]); both readable only on this phone. [MemoryTokens] holds them while the app runs (the made-up
 * fleet's launch, tests).
 */
interface TokenStore {
    fun token(name: String): String?

    /** Keeps `token` under `name`; null forgets it. */
    fun set(token: String?, name: String)
}

class MemoryTokens(initial: Map<String, String> = emptyMap()) : TokenStore {
    private val held = HashMap(initial)

    override fun token(name: String): String? = held[name]

    override fun set(token: String?, name: String) {
        if (token == null) held.remove(name) else held[name] = token
    }

    companion object {
        /** The made-up fleets' token for each of these accounts. */
        fun demo(accounts: List<Account>) = MemoryTokens(accounts.associate { it.tokenName to "demo" })
    }
}

/**
 * Seals bytes with a key that never leaves the phone's secure hardware (on Android an AES-GCM key in the Keystore), so
 * a file holds only ciphertext and a copy of it is useless on any other phone.
 */
interface Sealer {
    /** Throws when the key can't be used (the keystore locked or broken): nothing is kept then. */
    fun seal(plain: ByteArray): ByteArray

    /** The bytes `sealed` held, or null when they weren't sealed by this phone's key or were changed since. */
    fun open(sealed: ByteArray): ByteArray?
}

/**
 * The device tokens as one sealed file in `folder` ([FILE], a JSON object of name to token), read once and written
 * whole on each change. A file that can't be opened (restored from another phone's backup, its key gone) is taken as
 * empty: the phone is signed out, and the next sign-in writes a new one. A token that can't be sealed is held only
 * while the app runs.
 */
class SealedTokens(private val folder: Folder, private val sealer: Sealer, private val file: String = FILE) : TokenStore {
    private var held: Map<String, String>? = null

    private fun all(): Map<String, String> = held ?: read().also { held = it }

    private fun read(): Map<String, String> {
        val sealed = folder.read(file) ?: return emptyMap()
        val plain = runCatching { sealer.open(sealed) }.getOrNull() ?: return emptyMap()
        return lenient {
            readJson(plain.decodeToString()) { json -> json.asObject().mapValues { (_, value) -> value.asString() } }
        } ?: emptyMap()
    }

    override fun token(name: String): String? = all()[name]

    override fun set(token: String?, name: String) {
        val was = all()
        val next = if (token == null) was - name else was + (name to token)
        if (next == was) return
        held = next
        if (next.isEmpty()) {
            folder.remove(file)
            return
        }
        val text = JsonObject(next.mapValues { (_, value) -> JsonPrimitive(value) }).toString()
        runCatching { sealer.seal(text.encodeToByteArray()) }.getOrNull()?.let { folder.write(file, it) }
    }

    companion object {
        /** Not `.json`: a fleet's sign-out, which removes its JSON files, never touches it. */
        const val FILE = "device-tokens.sealed"
    }
}
