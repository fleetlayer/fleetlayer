package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.push.AgePqIdentity

/**
 * [SealingKey] over [AgePqIdentity]: the identity's 32-byte seed read with `load` and, made on the first call, kept with
 * `keep` (on Android a file sealed by the Keystore, as the device tokens are; in tests, memory).
 */
class AgePqSealingKey(private val load: () -> ByteArray?, private val keep: (ByteArray) -> Boolean) : SealingKey {
    private var identity: AgePqIdentity? = null

    @Synchronized
    private fun identity(): AgePqIdentity? {
        identity?.let { return it }
        val seed = load()?.takeIf { it.size == 32 } ?: ByteArray(32).also { java.security.SecureRandom().nextBytes(it) }.takeIf(keep)
        return seed?.let { AgePqIdentity(it) }?.also { identity = it }
    }

    override fun recipient(): String? = identity()?.recipient

    override fun open(file: ByteArray): ByteArray? = identity()?.open(file)
}
