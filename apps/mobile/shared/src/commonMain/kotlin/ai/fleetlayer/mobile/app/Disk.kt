package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.asObject
import ai.fleetlayer.mobile.core.lenient
import ai.fleetlayer.mobile.core.readJson
import kotlin.time.Instant
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.booleanOrNull

/**
 * A folder on the phone, holding small files written whole. Each write is atomic: to a temporary file beside it, then
 * renamed over the old one, as the iPhone app's `Data.write(options: .atomic)` does, so a file is always all of one
 * version or all of the one before. On iOS a file is readable only once the phone has been unlocked since it started
 * (`completeFileProtectionUntilFirstUserAuthentication`, as the iPhone app wrote them).
 *
 * Names are a file's own name, never a path: one with a `/` or starting with `.` (the temporary files) is refused.
 * The folder itself is made when the first file is written.
 */
interface Folder {
    val path: String

    fun read(name: String): ByteArray?

    /** False when it couldn't be written (the disk full, no room for the folder): what was there stays. */
    fun write(name: String, bytes: ByteArray): Boolean

    fun remove(name: String)

    /** The files in it, by name, temporary ones left out. */
    fun names(): List<String>

    /** When a file was last written; null when there's no such file. */
    fun modified(name: String): Instant?

    /** A folder inside this one (not made until something is written to it). */
    fun folder(name: String): Folder

    /** Removes the folder and everything in it. */
    fun delete()
}

/** The folder at `path`, on the platform's own files. */
expect fun Folder(path: String): Folder

/** Whether `name` is a file's own name: not a path, not hidden, not a temporary file. */
internal fun fileName(name: String): Boolean = name.isNotEmpty() && '/' !in name && '\\' !in name && !name.startsWith(".")

/** The platform's folder for temporary files. */
internal expect fun temporaryPath(): String

/** `count` bytes from the platform's cryptographically secure generator. */
internal expect fun secureBytes(count: Int): ByteArray

/**
 * Small settings kept outside the files: which fleet was shown last, whether crash reports are sent. On iOS they're
 * the iPhone app's `UserDefaults` under the same keys, so the app that replaces it reads them; on Android they're a
 * JSON file in the app's folder.
 */
interface Preferences {
    fun string(key: String): String?

    fun bool(key: String): Boolean?

    /** Keeps a string or a Boolean under `key`; null forgets it. */
    fun set(key: String, value: Any?)

    companion object {
        /** The fleet that was being shown, by its ID (the iPhone app's `Place.fleet`). */
        const val FLEET = "place.fleet"

        /** Whether crash reports are sent: the switch in Settings (the iPhone app's `CrashReports.key`). */
        const val CRASH_REPORTS = "crashReports"

        /** The person said Not now to the app's question about notifications: it's asked again only from Settings. */
        const val PUSH_LATER = "push.later"
    }
}

/** Preferences held in memory: gone when the app closes. */
class MemoryPreferences : Preferences {
    private val held = HashMap<String, Any>()

    override fun string(key: String): String? = held[key] as? String

    override fun bool(key: String): Boolean? = held[key] as? Boolean

    override fun set(key: String, value: Any?) {
        if (value == null) held.remove(key) else held[key] = value
    }
}

/** Preferences kept as one JSON object in a file (`preferences.json`), written whole on each change. */
class FilePreferences(private val folder: Folder, private val name: String = "preferences.json") : Preferences {
    private var held: Map<String, JsonElement> =
        folder.read(name)?.let { bytes -> lenient { readJson(bytes.decodeToString()) { it.asObject() } } } ?: emptyMap()

    override fun string(key: String): String? = (held[key] as? JsonPrimitive)?.takeIf { it.isString }?.content

    override fun bool(key: String): Boolean? = (held[key] as? JsonPrimitive)?.takeIf { !it.isString }?.booleanOrNull

    override fun set(key: String, value: Any?) {
        val next = when (value) {
            null -> held - key
            is String -> held + (key to JsonPrimitive(value))
            is Boolean -> held + (key to JsonPrimitive(value))
            else -> throw IllegalArgumentException("only strings and Booleans are kept")
        }
        if (next == held) return
        held = next
        folder.write(name, JsonObject(next).toString().encodeToByteArray())
    }
}

/**
 * What the platform's host tells the shared app at launch: where it keeps things, and what its build says.
 *
 * On iOS `files` is Application Support and `cache` is Caches, the folders the iPhone app uses (so the app that
 * replaces it, under the same bundle ID, finds what the old one saved); on Android they're the app's files and cache
 * folders.
 */
class Phone(
    /** The app's own folder for what it keeps: the fleets, settings, each fleet's outbox and conversations. */
    val files: Folder,
    /** Copies the system may empty when it needs room: the images conversations show. */
    val cache: Folder,
    val preferences: Preferences,
    /** Where crash reports go, from the build (`SENTRY_DSN`): empty in any build but the ones that reach people. */
    val sentryDsn: String = "",
    /** The release crash reports name: `<app ID>@<version>+<build>`. */
    val release: String = "",
    /** A debug build: takes the made-up fleet's launch arguments (`-demo`), and reports crashes as `debug`. */
    val debug: Boolean = false,
    /** Where each fleet's device token is kept: the Keychain on iOS, a file sealed by the Android Keystore. */
    val tokens: TokenStore = MemoryTokens(),
    /**
     * Secrets kept on this phone alone, never copied to the share sheet's group: a plane's kit seed between setting
     * the plane up and making its root ([PlaneRoots]). The Keychain on iOS, a file sealed by the Android Keystore.
     */
    val secrets: TokenStore = MemoryTokens(),
    /** Where approver keys are made and used: the Secure Enclave, the Android Keystore; null where there's none. */
    val approverKeys: ApproverHardware? = null,
    /**
     * Where the messages key is kept when that's not with the approver keys: on iOS, the Secure Enclave in the App Group's
     * part of the Keychain, so the share sheet can seal too (sc-12541). Null: beside the approver keys.
     */
    val messagesKeys: ApproverHardware? = null,
    /** This device's sealing key, which sealed summaries open with ([SealingKey]); none where the platform has none yet. */
    val sealingKey: SealingKey = NoSealingKey,
    /** The system's sign-in sheet: `ASWebAuthenticationSession` on iOS, a Custom Tab on Android. */
    val sheet: SignInSheet = NoSheet,
    /** The phone's own lock: Face ID, Touch ID or the passcode; a fingerprint, face or the screen lock. */
    val lock: DeviceLock = OpenLock(),
    /**
     * Where the share sheet reads what it needs ([Handoff]): the App Group's folder on iOS (the share extension can't
     * read the app's own), the app's own on Android; null where there's no share sheet.
     */
    val handoff: Folder? = null,
    /** Where the system hears which sessions the person opens, to suggest them in its share sheet; null where it can't. */
    val suggestions: ShareSuggestions? = null,
    /** Push notifications: Apple's on an iPhone with iOS 26 or later, Google's on Android; null where there are none. */
    val push: ai.fleetlayer.mobile.core.PushPlatform? = null,
)
