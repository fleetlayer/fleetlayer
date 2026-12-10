package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.ViewSettings
import ai.fleetlayer.mobile.core.asList
import ai.fleetlayer.mobile.core.asObject
import ai.fleetlayer.mobile.core.asString
import ai.fleetlayer.mobile.core.jsonObjectOf
import ai.fleetlayer.mobile.core.lenient
import ai.fleetlayer.mobile.core.readJson
import ai.fleetlayer.mobile.core.required
import kotlin.coroutines.cancellation.CancellationException
import kotlin.time.Clock
import kotlin.time.Duration.Companion.days
import kotlin.time.Instant
import kotlin.uuid.ExperimentalUuidApi
import kotlin.uuid.Uuid
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonPrimitive

/**
 * What the phone keeps, laid out as the iPhone app's `Files` lays it out, so the app that replaces it reads what the
 * old one saved: one JSON file per thing, all in the app's folder. The phone's own files (`settings.json`,
 * `accounts.json`) have plain names; each fleet's start with its scope (nothing for the first fleet ever connected,
 * `f<id>-` for the rest): `outbox.json`, `sent.json`, `drafts.json`, `draft-files.json`, `answer-drafts.json`, `say-tries.json`, `approver.json`, and a
 * conversation's newest page as `t-<its ID's letters>-<checksum>.json`. Pictures picked for messages are in a folder of
 * the fleet's own (`<scope>outgoing/`), saved icon pictures in `icon-pictures/`.
 */
val Account.scope: String get() = if (id.isEmpty()) "" else "f$id-"

/** One fleet's things, as files named `<scope><name>.json` in `folder`. Each write replaces the whole file at once. */
class FileStore(private val folder: Folder, private val scope: String) : PhoneStore {
    /** Names written while the app runs, so signing out removes them however they're named. */
    private val written = HashSet<String>()

    private fun file(name: String) = "$scope$name.json"

    override fun read(name: String): String? = folder.read(file(name))?.decodeToString()

    override fun write(name: String, text: String?) {
        if (text == null) {
            folder.remove(file(name))
        } else {
            written.add(name)
            folder.write(file(name), text.encodeToByteArray())
        }
    }

    override fun clear() {
        for (file in folder.names()) {
            if (!file.endsWith(".json") || !file.startsWith(scope)) continue
            val name = file.removePrefix(scope).removeSuffix(".json")
            // The first fleet's files have no prefix, beside the phone's own and the other fleets': only its own go.
            val its = scope.isNotEmpty() || name in FLEET_FILES || name.startsWith("t-") || name in written
            if (its && name !in PHONE_FILES) folder.remove(file)
        }
        written.clear()
    }

    companion object {
        /** A fleet's own files, by the names the iPhone app gave them (`connection` was the first fleet's before there were several). */
        val FLEET_FILES = setOf("connection", "outbox", "sent", "say-tries", "drafts", "draft-files", "answer-drafts", "form-answers", "approver")

        /** The phone's files, never a fleet's. */
        val PHONE_FILES = setOf("settings", "accounts", "preferences")
    }
}

/** One store per fleet, in the app's folder, made as each is first shown. */
fun fileStores(files: Folder): (Account) -> PhoneStore {
    val stores = HashMap<String, PhoneStore>()
    return { account -> stores.getOrPut(account.id) { FileStore(files, account.scope) } }
}

/**
 * Pictures picked for a fleet's messages, made small enough to send, and files as they were picked, in a folder of the
 * fleet's own (the iPhone app's `Outgoing`).
 */
class FilePictures(
    private val folder: Folder,
    private val shrink: suspend (ByteArray, Int) -> ByteArray?,
    private val now: () -> Instant = { Clock.System.now() },
) : PictureStore {
    @OptIn(ExperimentalUuidApi::class)
    override suspend fun keep(bytes: ByteArray, most: Int): String? {
        val small = shrink(bytes, most) ?: return null
        val name = Uuid.random().toString().lowercase() + ".jpg"
        return if (folder.write(name, small)) name else null
    }

    @OptIn(ExperimentalUuidApi::class)
    override fun keepFile(bytes: ByteArray): String? {
        // Under a name of the app's own, with no extension anything would open it by.
        val name = Uuid.random().toString().lowercase() + ".file"
        return if (folder.write(name, bytes)) name else null
    }

    // Only a name this store gave out: never a path (the folder refuses one).
    override fun read(name: String): ByteArray? = folder.read(name)

    override fun remove(name: String) = folder.remove(name)

    override fun tidy(keeping: Set<String>) {
        val day = now() - 1.days
        for (name in folder.names()) {
            if (name in keeping) continue
            val written = folder.modified(name) ?: continue
            if (written < day) folder.remove(name)
        }
    }

    override fun forget() = folder.delete()
}

/** Each fleet's picture store, in `<scope>outgoing/` in the app's folder. */
fun filePictures(files: Folder, shrink: suspend (ByteArray, Int) -> ByteArray?): (Account) -> PictureStore {
    val stores = HashMap<String, PictureStore>()
    return { account -> stores.getOrPut(account.id) { FilePictures(files.folder(account.scope + "outgoing"), shrink) } }
}

/**
 * The pictures saved to use as icons, as PNG files in `icon-pictures/` (the iPhone app's `IconPictures`), held in
 * memory once read. A website's icon is fetched over `fetch` when there's one.
 */
class FileIconPictures(
    private val folder: Folder,
    private val shrink: suspend (ByteArray) -> ByteArray?,
    private val fetch: Fetch? = null,
) : IconPictures {
    private val held = HashMap<String, ByteArray>()

    @OptIn(ExperimentalUuidApi::class)
    override suspend fun keep(bytes: ByteArray): String? {
        val small = shrink(bytes) ?: return null
        val name = Uuid.random().toString().lowercase() + ".png"
        if (!folder.write(name, small)) return null
        held[name] = small
        return name
    }

    override fun read(name: String): ByteArray? = held[name] ?: folder.read(name)?.also { held[name] = it }

    override fun remove(name: String) {
        held.remove(name)
        folder.remove(name)
    }

    override suspend fun favicon(site: String): ByteArray? {
        val fetch = fetch ?: return null
        return Favicon.find(fetch, site) { shrink(it) != null }
    }
}

/** The phone's own files: the fleets it's signed in to, and the view's settings. */
object Saved {
    private const val ACCOUNTS = "accounts.json"
    private const val SETTINGS = "settings.json"

    /** The fleets, or the one fleet an app from before there were several kept (`connection.json`), which becomes the first. */
    fun accounts(files: Folder): List<Account> {
        files.read(ACCOUNTS)?.let { bytes ->
            return lenient {
                readJson(bytes.decodeToString()) { json ->
                    json.asList { item ->
                        val o = item.asObject()
                        Account(
                            id = o.required("id") { it.asString() },
                            address = o.required("address") { it.asString() },
                            handle = o.required("handle") { it.asString() },
                            pins = Pins.read(o),
                        )
                    }
                }
            } ?: emptyList()
        }
        val first = files.read("connection.json")?.let { bytes ->
            lenient {
                readJson(bytes.decodeToString()) { json ->
                    val o = json.asObject()
                    Account(id = "", address = o.required("address") { it.asString() }, handle = o.required("handle") { it.asString() })
                }
            }
        } ?: return emptyList()
        keepAccounts(files, listOf(first))
        return listOf(first)
    }

    fun keepAccounts(files: Folder, accounts: List<Account>) {
        val json = JsonArray(
            accounts.map { jsonObjectOf("id" to JsonPrimitive(it.id), "address" to JsonPrimitive(it.address), "handle" to JsonPrimitive(it.handle), "pins" to Pins.json(it.pins)) },
        )
        files.write(ACCOUNTS, json.toString().encodeToByteArray())
    }

    fun settings(files: Folder): ViewSettings? =
        files.read(SETTINGS)?.let { bytes -> lenient { readJson(bytes.decodeToString()) { ViewSettings.fromJson(it) } } }

    fun keepSettings(files: Folder, settings: ViewSettings) {
        files.write(SETTINGS, settings.toJson().toString().encodeToByteArray())
    }
}

/** Finding a website's own icon: the iPhone app's `IconPictures.favicon`, but for drawings (SVG), which need a web view to draw. */
internal object Favicon {
    /** The largest picture `site` offers as its icon (`readable` says whether the platform can draw one), or null. */
    suspend fun find(fetch: Fetch, typed: String, readable: suspend (ByteArray) -> Boolean): ByteArray? {
        var host = typed.trim().lowercase()
        for (scheme in listOf("https://", "http://")) if (host.startsWith(scheme)) host = host.removePrefix(scheme)
        host = host.split('/').firstOrNull { it.isNotEmpty() } ?: ""
        if ('.' !in host || ' ' in host) return null
        val base = "https://$host/"

        suspend fun get(url: String): ByteArray? {
            if (!url.startsWith("https://")) return null
            val answer = try {
                fetch.get(url, timeoutMillis = 8_000, most = 2_000_000)
            } catch (e: CancellationException) {
                throw e
            } catch (_: Exception) {
                return null
            }
            if (answer.status != 200 || answer.body.size >= 2_000_000) return null
            return answer.body.takeIf { readable(it) }
        }

        val found = mutableListOf<Pair<String, Int>>()
        val page = try {
            fetch.get(base, timeoutMillis = 8_000, most = 300_000)
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
            null
        }
        if (page != null) {
            val html = page.body.decodeToString()
            for (tag in LINK.findAll(html)) {
                val text = tag.value
                val rel = value("rel", text)?.lowercase() ?: continue
                if ("icon" !in rel) continue
                val href = value("href", text) ?: continue
                val url = resolve(href, page.url) ?: continue
                val side = value("sizes", text)?.lowercase()?.split('x')?.firstOrNull()?.toIntOrNull() ?: 0
                val png = url.substringBefore('?').substringBefore('#').lowercase().endsWith(".png") || value("type", text)?.lowercase() == "image/png"
                // PNGs before the rest, the home-screen icon before a tab's, larger before smaller.
                found.add(url to (if (png) 10_000 else 0) + (if ("apple" in rel) 180 else 0) + side)
            }
        }
        val tries = found.sortedByDescending { it.second }.map { it.first } +
            listOf("apple-touch-icon.png", "favicon.png", "favicon.ico", "favicon.svg").map { base + it }
        for (url in tries.take(8)) get(url)?.let { return it }
        return null
    }

    private val SCHEME = Regex("^[A-Za-z][A-Za-z0-9+.-]*:")

    private val LINK = Regex("<link\\b[^>]*>", RegexOption.IGNORE_CASE)

    private fun value(name: String, tag: String): String? {
        val match = Regex("\\b$name\\s*=\\s*(\"[^\"]*\"|'[^']*'|[^\\s>]+)", RegexOption.IGNORE_CASE).find(tag) ?: return null
        return match.value.substringAfter('=').trim { it == '"' || it == '\'' || it.isWhitespace() }
    }

    /** `href` as an address, against the page `from` it was on. */
    internal fun resolve(href: String, from: String): String? {
        val link = href.trim()
        if (link.isEmpty()) return null
        if (SCHEME.containsMatchIn(link)) return link
        val scheme = from.substringBefore("://", "")
        if (scheme.isEmpty()) return null
        val rest = from.substringAfter("://")
        val origin = "$scheme://" + rest.takeWhile { it != '/' && it != '?' && it != '#' }
        return when {
            link.startsWith("//") -> "$scheme:$link"
            link.startsWith("/") -> origin + link
            else -> {
                val path = rest.drop(origin.length - scheme.length - 3).substringBefore('?').substringBefore('#')
                origin + path.substringBeforeLast('/', "") + "/" + link
            }
        }
    }
}
