package ai.fleetlayer.mobile.demo

import ai.fleetlayer.mobile.app.ApproverHardware
import ai.fleetlayer.mobile.app.HardwareSigned
import ai.fleetlayer.mobile.app.HeldKey
import ai.fleetlayer.mobile.app.KeptRoot
import ai.fleetlayer.mobile.app.MemoryPreferences
import ai.fleetlayer.mobile.app.PlaneRoots
import ai.fleetlayer.mobile.app.RecoveryKit
import ai.fleetlayer.mobile.core.APIRequest
import ai.fleetlayer.mobile.core.Client
import ai.fleetlayer.mobile.core.PlaneRoot
import ai.fleetlayer.mobile.core.PlaneRootCrypto
import ai.fleetlayer.mobile.core.Transport
import ai.fleetlayer.mobile.core.TransportResponse
import ai.fleetlayer.mobile.core.asObject
import ai.fleetlayer.mobile.core.platformPlaneRootCrypto
import ai.fleetlayer.mobile.core.readJson
import kotlinx.coroutines.delay
import kotlinx.serialization.json.JsonPrimitive

/**
 * The made-up fleet's plane root (`-demoRoot`), for the pictures and the simulator's checks of pairing a browser: a
 * plane whose root this phone is the admin of, made once with a test's keys (PlaneRootsTests' fake plane) and served as
 * it was signed, so the app checks it as it would a real one. Pairing, listing and unpairing browsers keep a list here,
 * with no signature checked: the made-up key signs nothing real. The key log's key (sc-12411) waits for this phone to
 * vouch for it, or is vouched for already (`vouched`, the `planeroot.vouched` page); a binding sent is kept and served.
 */
internal class DemoPlane(
    private val inner: Transport,
    launched: Long,
    private val rootless: Boolean = false,
    vouched: Boolean = false,
) : Transport {
    private class Key(val kid: String, val handle: String, val label: String, var revoked: Boolean, val createdAt: Long, val lastUsedAt: Long?)

    private val keys = mutableListOf(
        Key("k7b2mq4xnd3c", "sam", "Chrome on MacBook", false, (launched - 6 * DAY) * 1000, (launched - 3_600) * 1000),
        Key("p2zt8hw6jr5e", "dana", "Firefox on Linux", true, (launched - 20 * DAY) * 1000, (launched - 9 * DAY) * 1000),
    )
    private var next = 0
    private val bindings = if (vouched) mutableListOf(BINDING) else mutableListOf()

    override suspend fun send(request: APIRequest): TransportResponse = when {
        request.path == ".well-known/fleetlayer-plane" -> ok(CARD)
        request.path == ".well-known/fleetlayer-plane-root" ->
            if (rootless) TransportResponse(404, "no root yet".encodeToByteArray()) else ok("""{"versions":$VERSIONS}""")
        request.path == ".well-known/fleetlayer" -> ok("""{"dashboard":"$DASHBOARD"}""")
        request.path == ".well-known/fleetlayer-key-log" -> ok("""{"key":"$LOG_KEY","bindings":[${bindings.joinToString(",")}]}""")
        request.path == "v1/key-log/bindings" && request.method == "POST" -> {
            delay(250)
            bindings += request.body!!.decodeToString()
            ok("""{"ok":true}""")
        }
        request.path == "v1/browser_keys/list" -> {
            delay(250)
            ok("""{"keys":[""" + keys.joinToString(",") { it.json() } + "]}")
        }
        request.path.startsWith("v1/browser_keys/") && request.method == "DELETE" -> {
            delay(250)
            val kid = request.path.removePrefix("v1/browser_keys/")
            keys.firstOrNull { it.kid == kid }?.let { it.revoked = true; ok("""{"revoked":true}""") }
                ?: TransportResponse(404, "That browser isn't paired with this plane.".encodeToByteArray())
        }
        request.path == "v1/browser_keys" -> {
            delay(250)
            enrol(request)
        }
        else -> inner.send(request)
    }

    private fun enrol(request: APIRequest): TransportResponse {
        val statement = readJson(request.body!!.decodeToString()) { it.asObject()["statement"]!!.asObject() }
        fun field(name: String) = (statement[name] as JsonPrimitive).content
        val handle = field("handle")
        val known = keys.any { it.handle == handle }
        if (field("person") == "new" && known) return TransportResponse(409, "The plane already has a person called $handle.".encodeToByteArray())
        if (field("person") == "existing" && !known) return TransportResponse(404, "The plane has no person called $handle.".encodeToByteArray())
        val key = Key("nd4kq8vz2mw", handle, field("label"), false, field("at").toLong() * 1000, null)
        keys += key
        return ok("""{"kid":"${key.kid}","person":"p_$handle","handle":"$handle","label":"${key.label}","fingerprint":""}""")
    }

    private fun Key.json() =
        """{"kid":"$kid","handle":"$handle","label":"$label","origin":"$DASHBOARD","status":"${if (revoked) "revoked" else "active"}",""" +
            """"createdAt":$createdAt,"lastUsedAt":${lastUsedAt ?: "null"},"fingerprint":""}"""

    private fun ok(text: String) = TransportResponse(200, text.encodeToByteArray())

    /** This phone's made-up admin key: the root's, signing with no prompt. */
    private object AdminKey : ApproverHardware {
        override fun unavailable(): String? = null

        override suspend fun make(name: String, presence: Boolean) {}

        override fun find(name: String): HeldKey? =
            if (name == KEY_NAME) HeldKey(name, PlaneRoot.unbase64url(ADMIN)!!, inHardware = true, presenceEveryUse = true, handle = Unit) else null

        override suspend fun sign(key: HeldKey, bytes: ByteArray, prompt: String?): HardwareSigned {
            delay(300)
            return HardwareSigned.Signature(SIGNATURE)
        }

        override fun delete(name: String) {}
    }

    /**
     * The platform's crypto, except that the made-up admin key's made-up signature checks out: the key log's binding is
     * the one statement the app checks that this key signs, so its section can show it vouched for. Only the demo's.
     */
    private class DemoCrypto(private val real: PlaneRootCrypto) : PlaneRootCrypto by real {
        override fun p256Verify(publicKey: ByteArray, message: ByteArray, signature: ByteArray): Boolean =
            (publicKey.contentEquals(PlaneRoot.unbase64url(ADMIN)!!) && signature.contentEquals(SIGNATURE)) ||
                real.p256Verify(publicKey, message, signature)
    }

    companion object {
        /** The kit as if this phone had just made the root (`-demoPage planeroot.kit`), from a made-up seed. */
        fun kit(address: String): RecoveryKit {
            val seed = ByteArray(32) { (it * 37 + 11).toByte() }
            return RecoveryKit(PlaneRoot.recoveryCode(seed), PlaneRoot.kitText(PLANE, "fr_q2ojpto2lzu3p2dcdlfdfczts4", address, seed, "2026-12-01"), uncertain = false)
        }

        /** The pairing page's address the made-up plane publishes. */
        const val DASHBOARD = "https://dash.demo.invalid"
        const val PLANE = "fp_6xivncmyupqlp7upwdevwlwkg4"
        private const val DAY = 86_400L
        private val SIGNATURE = ByteArray(70)
        private const val LOG_KEY = "fleetlayer-keys-v2/demo.invalid+5c1e9a07+AbXcKp3WqZr9sT2vYh6mN4eLj8fGd1oB0uIy7tRwQs5k"
        private const val ADMIN = "BNxRu431XhyeSEFSKHRHY5zWKX2TN90GOtEbNqaFKUxqOc0nQFBxtx3v73WcJDp4CVVqf7FBkF2aef9zP8JNlLA"
        private val KEY_NAME = PlaneRoots.keyName(PLANE, 1)
        private val CARD = """{"card":{"payload":{"v":1,"id":"$PLANE","genesis":"${PlaneRoot.base64url(ByteArray(32) { 1 })}",""" +
            """"recovery_hash":"${PlaneRoot.base64url(ByteArray(32) { 2 })}","history":[],"keys":[],"issued":0,"expires":0},"kid":"k","sig":"s"}}"""
        private val BINDING = """{"root":"fr_q2ojpto2lzu3p2dcdlfdfczts4","key":"$LOG_KEY",""" +
            """"signer":{"kid":"7ycxzqiku3jzthdg","alg":"ES256","key":"$ADMIN"},"at":1765000000,"sig":"${PlaneRoot.base64url(SIGNATURE)}"}"""
        private val VERSIONS = """[{"plane":"fp_6xivncmyupqlp7upwdevwlwkg4","version":1,"at":1765000000,"recovery":"139cc6dbb5de78e5c647c8cbfc9dc0aa298cb83cb4a6e4f7cf759dda9455f03b","admins":[{"kid":"7ycxzqiku3jzthdg","alg":"ES256","key":"$ADMIN"}],"by":{"kind":"admin","kid":"7ycxzqiku3jzthdg"},"sig":"MEQCIBVA8ef8agQ1hVRtHdDtzg1J0_sxXCUkEoCL8qAiygN4AiB2D96vxQORPksuCfdEgP-PihAqMEWPPN3JPFe8gw03Bg"}]"""

        /** The made-up fleet's plane root: this phone its admin, as if it had made the root; or, `rootless`, none yet. */
        fun roots(client: Client<*>, address: String, rootless: Boolean = false, now: () -> Long): PlaneRoots? {
            val crypto = DemoCrypto(platformPlaneRootCrypto() ?: return null)
            val preferences = MemoryPreferences()
            if (!rootless) preferences.set(PlaneRoots.prefKey(PLANE), KeptRoot(null, KEY_NAME).toJson().toString())
            return PlaneRoots(client, address, crypto, AdminKey, preferences, now, { "2026-12-01" })
        }
    }
}
