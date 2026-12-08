package ai.fleetlayer.mobile.core

import ai.fleetlayer.mobile.ui.toByteArray
import ai.fleetlayer.mobile.ui.toNSData
import kotlinx.cinterop.addressOf
import kotlinx.cinterop.usePinned
import platform.Foundation.NSData
import platform.Foundation.NSMakeRange
import platform.Foundation.NSMutableData
import platform.Foundation.resetBytesInRange
import platform.Foundation.dataWithBytes

/**
 * A plane root's cryptography on iOS: CryptoKit's Curve25519 and P256, which Kotlin can't call, so the host app sets
 * these when it starts (iosApp's `PlaneRootKeys.swift`). Each takes and gives raw bytes; a verify that can't parse a
 * key or a signature answers false.
 */
object IosPlaneRootBridge {
    var ed25519Public: ((NSData) -> NSData?)? = null
    var ed25519Sign: ((NSData, NSData) -> NSData?)? = null
    var ed25519Verify: ((NSData, NSData, NSData) -> Boolean)? = null
    var p256Verify: ((NSData, NSData, NSData) -> Boolean)? = null
    var p256OnCurve: ((NSData) -> Boolean)? = null
    var random32: (() -> NSData?)? = null
    var x25519Public: ((NSData) -> NSData?)? = null
    var x25519Agree: ((NSData, NSData) -> NSData?)? = null
}

private class CryptoKitPlaneRootCrypto(
    val edPublic: (NSData) -> NSData?,
    val edSign: (NSData, NSData) -> NSData?,
    val edVerify: (NSData, NSData, NSData) -> Boolean,
    val pVerify: (NSData, NSData, NSData) -> Boolean,
    val onCurve: (NSData) -> Boolean,
    val random: () -> NSData?,
    val xPublic: (NSData) -> NSData?,
    val xAgree: (NSData, NSData) -> NSData?,
) : PlaneRootCrypto {
    override fun x25519Public(secret: ByteArray) = withSecret(secret) { xPublic(it) }?.toByteArray() ?: throw PlaneRootProblem("not an X25519 secret")
    override fun x25519Agree(secret: ByteArray, theirPublic: ByteArray) =
        withSecret(secret) { xAgree(it, theirPublic.toNSData()) }?.toByteArray()?.takeIf { it.size == 32 }
    override fun ed25519Public(seed: ByteArray) = edPublic(seed.toNSData())?.toByteArray() ?: throw PlaneRootProblem("not an Ed25519 seed")
    override fun ed25519Sign(seed: ByteArray, message: ByteArray) =
        edSign(seed.toNSData(), message.toNSData())?.toByteArray() ?: throw PlaneRootProblem("couldn't sign with the recovery key")
    override fun ed25519Verify(publicKey: ByteArray, message: ByteArray, signature: ByteArray) =
        edVerify(publicKey.toNSData(), message.toNSData(), signature.toNSData())
    override fun p256Verify(publicKey: ByteArray, message: ByteArray, signature: ByteArray) =
        pVerify(publicKey.toNSData(), message.toNSData(), signature.toNSData())
    override fun p256OnCurve(publicKey: ByteArray) = onCurve(publicKey.toNSData())
    // CryptoKit has no way to decode an Ed25519 point (see PlaneRootCrypto.ed25519OnCurve).
    override fun ed25519OnCurve(publicKey: ByteArray) = publicKey.size == 32
    override fun random32() = random()?.toByteArray()?.takeIf { it.size == 32 } ?: throw PlaneRootProblem("no random bytes")
}

actual fun platformPlaneRootCrypto(): PlaneRootCrypto? = with(IosPlaneRootBridge) {
    CryptoKitPlaneRootCrypto(
        ed25519Public ?: return null, ed25519Sign ?: return null, ed25519Verify ?: return null,
        p256Verify ?: return null, p256OnCurve ?: return null, random32 ?: return null,
        x25519Public ?: return null, x25519Agree ?: return null,
    )
}

/**
 * Hands Swift a copy of `secret` that's wiped once the call returns (hosted audit, #125). CryptoKit keeps its own copy
 * for as long as it needs one, out of the app's reach.
 */
@OptIn(kotlinx.cinterop.ExperimentalForeignApi::class)
private inline fun <T> withSecret(secret: ByteArray, use: (NSData) -> T): T {
    val copy: NSMutableData = secret.usePinned { NSMutableData.dataWithBytes(it.addressOf(0), secret.size.toULong()) } as NSMutableData
    try {
        return use(copy)
    } finally {
        copy.resetBytesInRange(NSMakeRange(0u, copy.length))
    }
}
