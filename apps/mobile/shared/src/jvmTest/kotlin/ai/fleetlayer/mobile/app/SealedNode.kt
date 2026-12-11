package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.BouncyCastlePlaneRootCrypto
import ai.fleetlayer.mobile.core.PlaneRoot
import ai.fleetlayer.mobile.core.SecretPuts
import ai.fleetlayer.mobile.push.AgePqIdentity
import ai.fleetlayer.mobile.push.Bech32
import ai.fleetlayer.mobile.push.chacha
import ai.fleetlayer.mobile.push.hkdf
import ai.fleetlayer.mobile.push.openAge
import java.security.SecureRandom
import java.util.Base64
import kotlin.test.assertNull
import org.bouncycastle.math.ec.rfc7748.X25519

/**
 * A node's keys for the phone's sealing tests: its workload key (Ed25519), which signs its binding at the sign-in
 * service, and its two sealing keys, with which it opens what's sealed to it as `pq::open` does.
 */
internal class SealedNode {
    private val crypto = BouncyCastlePlaneRootCrypto
    val random = SecureRandom()
    val workloadSeed = ByteArray(32).also(random::nextBytes)
    val workloadPublic = crypto.ed25519Public(workloadSeed)
    private val pq = AgePqIdentity.generate()
    private val xSecret = ByteArray(32).also(random::nextBytes)
    private val xPublic = ByteArray(32).also { X25519.scalarMultBase(xSecret, 0, it, 0) }

    /** `GET /workload/node_keys/<tenant>/<node>`'s answer: the node's binding, signed by its workload key. */
    fun binding(
        tenant: String = "t_acme",
        node: String = "mac",
        seed: ByteArray = workloadSeed,
        kid: String = SecretPuts.fingerprint(workloadPublic),
    ): String {
        val body = PlaneRoot.base64url(
            """{"tenant":"$tenant","node":"$node","kid":"$kid","x25519":"${Bech32.encode("age", xPublic)}","pq":"${pq.recipient}","at":1}""".encodeToByteArray(),
        )
        val sig = crypto.ed25519Sign(seed, "fleetlayer node sealing keys v1\n$body".encodeToByteArray())
        return """{"binding":{"tenant":"$tenant","node":"$node","kid":"$kid","publicKey":"${PlaneRoot.base64url(workloadPublic)}",""" +
            """"binding":"$body","signature":"${PlaneRoot.base64url(sig)}"}}"""
    }

    /** Opens an armored file sealed to both keys, the post-quantum one inside: the post-quantum key alone opens nothing. */
    fun open(sealed: String): ByteArray {
        val file = Base64.getDecoder().decode(sealed.lines().filter { it.isNotEmpty() && !it.startsWith("-----") }.joinToString(""))
        assertNull(pq.open(file), "the post-quantum key alone opens nothing")
        val inner = openAge(file) { args, body -> unwrapX25519(args, body) }!!
        return pq.open(inner)!!
    }

    private fun unwrapX25519(args: List<String>, body: ByteArray): ByteArray? {
        if (args.size != 2 || args[0] != "X25519") return null
        val share = Base64.getDecoder().decode(args[1])
        val shared = ByteArray(32).also { X25519.scalarMult(xSecret, 0, share, 0, it, 0) }
        return chacha(hkdf(share + xPublic, shared, "age-encryption.org/v1/X25519".encodeToByteArray(), 32), ByteArray(12), body, decrypt = true)
    }
}
