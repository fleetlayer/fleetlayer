package ai.fleetlayer.mobile.app

/**
 * This device's sealing key (sc-9683, docs/envelopes.md): an age `mlkem768x25519` identity that envelopes sealed to
 * this device open with, such as a summary while `sealed_summaries` is on. Made on first use and kept on this device
 * only (iOS: the Keychain, AfterFirstUnlockThisDeviceOnly, never synced; Android: a file sealed by the Keystore). Using
 * it needs no Face ID: binding it to the plane root's admin key does ([Envelopes.bindingBytes]), once, when the person
 * asks for it.
 */
interface SealingKey {
    /** This device's `age1pq1…` recipient, the key made on the first call. Null when it can't be made or kept. */
    fun recipient(): String?

    /** The plaintext of a (dearmored) age file sealed to this device's key, or null when it isn't or doesn't open. */
    fun open(file: ByteArray): ByteArray?
}

/** No sealing key: what isn't sealed to the device stays shown as sealed (the demo, and platforms without one yet). */
object NoSealingKey : SealingKey {
    override fun recipient(): String? = null

    override fun open(file: ByteArray): ByteArray? = null
}
