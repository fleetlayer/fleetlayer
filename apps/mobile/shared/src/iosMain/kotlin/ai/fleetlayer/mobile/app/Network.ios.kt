package ai.fleetlayer.mobile.app

import io.ktor.client.HttpClient
import io.ktor.client.HttpClientConfig
import io.ktor.client.engine.darwin.Darwin
import io.ktor.client.engine.darwin.DarwinHttpRequestException
import platform.Foundation.NSURLErrorDomain
import platform.Foundation.NSURLErrorNotConnectedToInternet

internal actual fun httpClient(configure: HttpClientConfig<*>.() -> Unit): HttpClient = HttpClient(Darwin) {
    engine {
        configureSession {
            // A request with no connection fails at once rather than waiting for one: the app retries itself.
            setWaitsForConnectivity(false)
            // Nothing is remembered between requests: a fleet answers to the device's token, a website's icon to no one.
            setHTTPCookieStorage(null)
            setHTTPShouldSetCookies(false)
        }
    }
    configure()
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
