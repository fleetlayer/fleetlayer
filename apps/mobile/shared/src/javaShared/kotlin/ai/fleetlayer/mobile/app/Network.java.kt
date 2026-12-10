// Compiled into both Android and the JVM (shared/build.gradle.kts adds this folder to each).
package ai.fleetlayer.mobile.app

import io.ktor.client.HttpClient
import io.ktor.client.HttpClientConfig
import io.ktor.client.engine.okhttp.OkHttp
import javax.net.ssl.SSLPeerUnverifiedException
import okhttp3.CertificatePinner
import okhttp3.OkHttpClient

internal actual fun httpClient(configure: HttpClientConfig<*>.() -> Unit): HttpClient = HttpClient(OkHttp) { configure() }

internal actual fun pinnedHttpClient(host: String, pins: List<String>, configure: HttpClientConfig<*>.() -> Unit): HttpClient =
    okHttpPinned(host, pins, configure)

/**
 * [pinnedHttpClient] over OkHttp: its `CertificatePinner` checks the chain's keys during the TLS handshake, before the
 * request is written. `tls` sets up the connection's trust (a test's own certificate); the system's otherwise.
 */
internal fun okHttpPinned(
    host: String,
    pins: List<String>,
    configure: HttpClientConfig<*>.() -> Unit,
    tls: (OkHttpClient.Builder.() -> Unit)? = null,
): HttpClient {
    // A pin that isn't one matches nothing; with none left, a pin no key has, so the host is still pinned.
    val standard = pins.mapNotNull(Pins::standard).ifEmpty { listOf(NO_KEY) }
    val pinner = CertificatePinner.Builder().apply { for (pin in standard) add(host, "sha256/$pin") }.build()
    return HttpClient(OkHttp) {
        engine {
            config {
                certificatePinner(pinner)
                followRedirects(false)
                followSslRedirects(false)
                // Only the pinned host, before connecting: OkHttp's pinner leaves a host it has no pins for alone.
                addInterceptor { chain ->
                    if (!chain.request().url.host.equals(host, ignoreCase = true)) throw SSLPeerUnverifiedException("$PINNING: not the pinned host")
                    chain.proceed(chain.request())
                }
                tls?.invoke(this)
            }
        }
        configure()
        followRedirects = false
    }
}

/** How OkHttp's `CertificatePinner` starts the message of the exception it throws for a key that isn't pinned. */
private const val PINNING = "Certificate pinning failure"

/** The SHA-256 of no key: 32 zero bytes. */
private const val NO_KEY = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA="

internal actual fun pinMismatch(error: Throwable): Boolean {
    var cause: Throwable? = error
    while (cause != null) {
        if (cause is SSLPeerUnverifiedException && cause.message?.startsWith(PINNING) == true) return true
        cause = cause.cause
    }
    return false
}

private val lock = Any()

internal actual fun <T> networkLocked(block: () -> T): T = synchronized(lock) { block() }

/** Android asks nobody before a connection to the local network: a failure there is no answer, at once. */
internal actual fun offline(error: Throwable): Boolean = false
