package ai.fleetlayer.mobile.core

import ai.fleetlayer.mobile.app.IosSealingBridge
import ai.fleetlayer.mobile.ui.toNSData

/** The host app's `AgeSeal` (CryptoKit's X-Wing, iOS 26 and later), which it sets in [IosSealingBridge.sealToNode]. */
actual fun platformNodeSealer(): NodeSealer? {
    val seal = IosSealingBridge.sealToNode ?: return null
    return object : NodeSealer {
        override fun nested(x25519: String, pq: String, plain: ByteArray): String? = seal(x25519, pq, plain.toNSData())
    }
}
