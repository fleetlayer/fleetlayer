package ai.fleetlayer.mobile.app

import java.security.KeyPair
import java.security.KeyPairGenerator
import java.security.Signature
import java.security.interfaces.ECPublicKey
import java.security.spec.ECGenParameterSpec

/**
 * P-256 keys in memory, signing as the Secure Enclave does (ECDSA over SHA-256, DER). `presenceOnly`: every key made
 * must ask for presence (a plane root's admin key); otherwise a key may be made that never asks (a chain login key).
 */
internal class SoftHardware(private val presenceOnly: Boolean = true) : ApproverHardware {
    val keys = LinkedHashMap<String, KeyPair>()
    private val presence = mutableMapOf<String, Boolean>()
    val prompts = mutableListOf<String?>()
    var answer: HardwareSigned? = null

    override fun unavailable(): String? = null

    override suspend fun make(name: String, presence: Boolean) {
        if (presenceOnly) check(presence) { "an admin key asks for presence" }
        keys[name] = KeyPairGenerator.getInstance("EC").apply { initialize(ECGenParameterSpec("secp256r1")) }.generateKeyPair()
        this.presence[name] = presence
    }

    override fun find(name: String): HeldKey? {
        val pair = keys[name] ?: return null
        val w = (pair.public as ECPublicKey).w
        fun fixed(b: java.math.BigInteger) = b.toByteArray().let { if (it.size > 32) it.copyOfRange(it.size - 32, it.size) else ByteArray(32 - it.size) + it }
        return HeldKey(name, byteArrayOf(4) + fixed(w.affineX) + fixed(w.affineY), inHardware = true, presenceEveryUse = presence[name] != false, handle = pair)
    }

    override suspend fun sign(key: HeldKey, bytes: ByteArray, prompt: String?): HardwareSigned {
        prompts += prompt
        if (prompt != null) answer?.let { return it }
        val s = Signature.getInstance("SHA256withECDSA").apply { initSign((key.handle as KeyPair).private); update(bytes) }
        return HardwareSigned.Signature(s.sign())
    }

    override fun delete(name: String) {
        keys.remove(name)
        presence.remove(name)
    }
}
