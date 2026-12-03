// Compiled into both Android and the JVM (shared/build.gradle.kts adds this folder to each).
package ai.fleetlayer.mobile.app

import io.ktor.client.HttpClient
import io.ktor.client.HttpClientConfig
import io.ktor.client.engine.okhttp.OkHttp

internal actual fun httpClient(configure: HttpClientConfig<*>.() -> Unit): HttpClient = HttpClient(OkHttp) { configure() }

/** Android asks nobody before a connection to the local network: a failure there is no answer, at once. */
internal actual fun offline(error: Throwable): Boolean = false
