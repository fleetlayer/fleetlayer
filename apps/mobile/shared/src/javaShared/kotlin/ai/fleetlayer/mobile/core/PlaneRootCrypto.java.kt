package ai.fleetlayer.mobile.core

import java.math.BigInteger
import java.security.SecureRandom
import org.bouncycastle.asn1.ASN1Integer
import org.bouncycastle.asn1.ASN1Primitive
import org.bouncycastle.asn1.ASN1Sequence
import org.bouncycastle.asn1.DERSequence
import org.bouncycastle.asn1.sec.SECNamedCurves
import org.bouncycastle.crypto.params.ECDomainParameters
import org.bouncycastle.crypto.params.ECPublicKeyParameters
import org.bouncycastle.crypto.params.Ed25519PrivateKeyParameters
import org.bouncycastle.crypto.params.Ed25519PublicKeyParameters
import org.bouncycastle.crypto.params.X25519PrivateKeyParameters
import org.bouncycastle.crypto.params.X25519PublicKeyParameters
import org.bouncycastle.crypto.signers.ECDSASigner
import org.bouncycastle.crypto.signers.Ed25519Signer
import org.bouncycastle.math.ec.rfc8032.Ed25519

/** A plane root's cryptography on Android and the JVM, from BouncyCastle (MIT), which the app already carries for push. */
object BouncyCastlePlaneRootCrypto : PlaneRootCrypto {
    private val curve = SECNamedCurves.getByName("secp256r1")
    private val domain = ECDomainParameters(curve.curve, curve.g, curve.n, curve.h)
    private val random = SecureRandom()

    override fun x25519Public(secret: ByteArray): ByteArray = X25519PrivateKeyParameters(secret, 0).generatePublicKey().encoded

    // BouncyCastle throws on an all-zero result (a small-order key on the other side): null, as the interface says.
    override fun x25519Agree(secret: ByteArray, theirPublic: ByteArray): ByteArray? = try {
        if (theirPublic.size != 32) null
        else ByteArray(32).also { X25519PrivateKeyParameters(secret, 0).generateSecret(X25519PublicKeyParameters(theirPublic, 0), it, 0) }
    } catch (_: IllegalStateException) {
        null
    } catch (_: IllegalArgumentException) {
        null
    }

    override fun ed25519Public(seed: ByteArray): ByteArray = Ed25519PrivateKeyParameters(seed, 0).generatePublicKey().encoded

    override fun ed25519Sign(seed: ByteArray, message: ByteArray): ByteArray = Ed25519Signer().run {
        init(true, Ed25519PrivateKeyParameters(seed, 0))
        update(message, 0, message.size)
        generateSignature()
    }

    override fun ed25519Verify(publicKey: ByteArray, message: ByteArray, signature: ByteArray): Boolean = try {
        publicKey.size == 32 && signature.size == 64 && Ed25519Signer().run {
            init(false, Ed25519PublicKeyParameters(publicKey, 0))
            update(message, 0, message.size)
            verifySignature(signature)
        }
    } catch (_: IllegalArgumentException) {
        false
    }

    // Decodes the point: a canonical y, on the curve. It refuses the small-order points too; the core's own list
    // (PlaneRoot.ed25519SmallOrder) does that on every platform.
    override fun ed25519OnCurve(publicKey: ByteArray): Boolean = try {
        publicKey.size == 32 && Ed25519.validatePublicKeyPartial(publicKey, 0)
    } catch (_: IllegalArgumentException) {
        false
    }

    private fun point(publicKey: ByteArray) = try {
        if (publicKey.size != 65 || publicKey[0] != 4.toByte()) null
        else curve.curve.decodePoint(publicKey).takeIf { it.isValid && !it.isInfinity }
    } catch (_: IllegalArgumentException) {
        null
    }

    override fun p256OnCurve(publicKey: ByteArray): Boolean = point(publicKey) != null

    override fun p256Verify(publicKey: ByteArray, message: ByteArray, signature: ByteArray): Boolean {
        val q = point(publicKey) ?: return false
        val (r, s) = der(signature) ?: return false
        if (r.signum() <= 0 || s.signum() <= 0 || r >= domain.n || s >= domain.n) return false
        return ECDSASigner().run {
            init(false, ECPublicKeyParameters(q, domain))
            verifySignature(sha256(message), r, s)
        }
    }

    /** An ASN.1 DER `SEQUENCE { r INTEGER, s INTEGER }`, strictly: re-encoding must give the same bytes. */
    private fun der(signature: ByteArray): Pair<BigInteger, BigInteger>? = try {
        val seq = ASN1Sequence.getInstance(ASN1Primitive.fromByteArray(signature))
        if (seq.size() != 2) null
        else {
            val r = ASN1Integer.getInstance(seq.getObjectAt(0)).positiveValue
            val s = ASN1Integer.getInstance(seq.getObjectAt(1)).positiveValue
            val again = DERSequence(arrayOf(ASN1Integer(r), ASN1Integer(s))).encoded
            if (again.contentEquals(signature)) r to s else null
        }
    } catch (_: Exception) {
        null
    }

    override fun random32(): ByteArray = ByteArray(32).also { random.nextBytes(it) }
}

actual fun platformPlaneRootCrypto(): PlaneRootCrypto? = BouncyCastlePlaneRootCrypto
