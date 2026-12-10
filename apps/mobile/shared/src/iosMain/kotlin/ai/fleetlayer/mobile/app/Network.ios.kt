package ai.fleetlayer.mobile.app

import io.ktor.client.HttpClient
import io.ktor.client.HttpClientConfig
import io.ktor.client.engine.darwin.Darwin
import io.ktor.client.engine.darwin.DarwinClientEngineConfig
import io.ktor.client.engine.darwin.DarwinHttpRequestException
import kotlinx.cinterop.ByteVar
import kotlinx.cinterop.ExperimentalForeignApi
import kotlinx.cinterop.readBytes
import kotlinx.cinterop.reinterpret
import platform.CoreFoundation.CFDataGetBytePtr
import platform.CoreFoundation.CFDataGetLength
import platform.CoreFoundation.CFRelease
import platform.Foundation.NSLock
import platform.Foundation.NSURLAuthenticationMethodServerTrust
import platform.Foundation.NSURLErrorCancelled
import platform.Foundation.NSURLErrorDomain
import platform.Foundation.NSURLErrorNotConnectedToInternet
import platform.Foundation.NSURLSessionAuthChallengeCancelAuthenticationChallenge
import platform.Foundation.NSURLSessionAuthChallengePerformDefaultHandling
import platform.Foundation.serverTrust
import platform.Security.SecCertificateCopyData
import platform.Security.SecTrustEvaluateWithError
import platform.Security.SecTrustGetCertificateAtIndex
import platform.Security.SecTrustRef

/** What every client over URLSession has. */
private fun DarwinClientEngineConfig.session() {
    configureSession {
        // A request with no connection fails at once rather than waiting for one: the app retries itself.
        setWaitsForConnectivity(false)
        // Nothing is remembered between requests: a fleet answers to the device's token, a website's icon to no one.
        setHTTPCookieStorage(null)
        setHTTPShouldSetCookies(false)
    }
}

internal actual fun httpClient(configure: HttpClientConfig<*>.() -> Unit): HttpClient = HttpClient(Darwin) {
    engine { session() }
    configure()
}

/**
 * [pinnedHttpClient] over URLSession: every server-trust challenge is answered here, before any of the request goes.
 * The system's own evaluation first (a certificate it doesn't trust is refused as ever), then the leaf certificate's
 * key must be one of the pins. Anything else, a certificate that can't be read included, cancels the connection.
 */
@OptIn(ExperimentalForeignApi::class)
internal actual fun pinnedHttpClient(host: String, pins: List<String>, configure: HttpClientConfig<*>.() -> Unit): HttpClient = HttpClient(Darwin) {
    engine {
        session()
        handleChallenge { _, _, challenge, completionHandler ->
            val space = challenge.protectionSpace
            if (space.authenticationMethod != NSURLAuthenticationMethodServerTrust) {
                // Not about the server's certificate (a client certificate, a password): as the system would.
                completionHandler(NSURLSessionAuthChallengePerformDefaultHandling, null)
            } else {
                val trust = space.serverTrust
                val pinned = trust != null && space.host.equals(host, ignoreCase = true) && trusted(trust, pins)
                completionHandler(if (pinned) NSURLSessionAuthChallengePerformDefaultHandling else NSURLSessionAuthChallengeCancelAuthenticationChallenge, null)
            }
        }
    }
    configure()
    followRedirects = false
}

/** Whether the system trusts the chain and its leaf certificate carries one of `pins`' keys. */
@OptIn(ExperimentalForeignApi::class)
private fun trusted(trust: SecTrustRef, pins: List<String>): Boolean {
    if (!SecTrustEvaluateWithError(trust, null)) return false
    @Suppress("DEPRECATION")
    val leaf = SecTrustGetCertificateAtIndex(trust, 0) ?: return false
    val data = SecCertificateCopyData(leaf) ?: return false
    return try {
        val length = CFDataGetLength(data).toInt()
        val bytes = CFDataGetBytePtr(data)
        if (length <= 0 || bytes == null) false else Pins.matches(bytes.reinterpret<ByteVar>().readBytes(length), pins)
    } finally {
        CFRelease(data)
    }
}

/** A pinned client's refusal is a cancelled connection: nothing else cancels one (cancelling the caller is a CancellationException). */
internal actual fun pinMismatch(error: Throwable): Boolean {
    var cause: Throwable? = error
    while (cause != null) {
        if (cause is DarwinHttpRequestException) {
            val origin = cause.origin
            return origin.domain == NSURLErrorDomain && origin.code == NSURLErrorCancelled
        }
        cause = cause.cause
    }
    return false
}

private val lock = NSLock()

internal actual fun <T> networkLocked(block: () -> T): T {
    lock.lock()
    try {
        return block()
    } finally {
        lock.unlock()
    }
}

internal actual fun offline(error: Throwable): Boolean {
    var cause: Throwable? = error
    while (cause != null) {
        if (cause is DarwinHttpRequestException) {
            val origin = cause.origin
            return origin.domain == NSURLErrorDomain && origin.code == NSURLErrorNotConnectedToInternet
        }
        cause = cause.cause
    }
    return false
}
