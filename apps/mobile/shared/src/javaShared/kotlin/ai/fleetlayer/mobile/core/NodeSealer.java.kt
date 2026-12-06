package ai.fleetlayer.mobile.core

import ai.fleetlayer.mobile.push.AgeSeal

/** [AgeSeal] over BouncyCastle: a recipient that isn't one is null. */
private object BouncyCastleNodeSealer : NodeSealer {
    override fun nested(x25519: String, pq: String, plain: ByteArray): String? = try {
        AgeSeal.nested(x25519, pq, plain)
    } catch (_: IllegalArgumentException) {
        null
    }
}

actual fun platformNodeSealer(): NodeSealer? = BouncyCastleNodeSealer
