package dev.fleetlayer.mobile

import dev.fleetlayer.core.HttpAnswer
import dev.fleetlayer.core.HttpRequest
import java.net.HttpURLConnection
import java.net.URL
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

/** Carries one request, adding the device's token when there is one. Null when no answer came. */
suspend fun carry(request: HttpRequest, token: String?): HttpAnswer? = withContext(Dispatchers.IO) {
    runCatching {
        val connection = URL(request.url).openConnection() as HttpURLConnection
        try {
            connection.requestMethod = request.method
            connection.connectTimeout = 15_000
            // The control plane holds a waiting request open for up to 50 seconds.
            connection.readTimeout = 70_000
            connection.instanceFollowRedirects = false
            token?.let { connection.setRequestProperty("Authorization", "Bearer $it") }
            request.contentType?.let { connection.setRequestProperty("Content-Type", it) }
            request.body?.let { body ->
                connection.doOutput = true
                connection.outputStream.use { it.write(body) }
            }
            val status = connection.responseCode
            val body = (if (status >= 400) connection.errorStream else connection.inputStream)?.use { it.readBytes() }
            HttpAnswer(status, body ?: ByteArray(0))
        } finally {
            connection.disconnect()
        }
    }.getOrNull()
}

/** An address as typed: https only. Null for anything else. */
fun address(typed: String): URL? {
    var text = typed.trim()
    if (!text.contains("://")) text = "https://$text"
    val url = runCatching { URL(text) }.getOrNull() ?: return null
    return if (url.protocol == "https" && url.host.isNotEmpty()) url else null
}
