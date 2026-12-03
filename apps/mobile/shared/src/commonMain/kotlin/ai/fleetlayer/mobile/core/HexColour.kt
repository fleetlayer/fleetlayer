package ai.fleetlayer.mobile.core

import kotlinx.serialization.Serializable
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonPrimitive

/** A colour as `#rrggbb`, in lower case. */
@Serializable(with = HexColour.Serializer::class)
class HexColour private constructor(val description: String) {
    /** Red, green and blue, each from 0 to 1. */
    data class Rgb(val red: Double, val green: Double, val blue: Double)

    val rgb: Rgb
        get() {
            val n = description.substring(1).toIntOrNull(16) ?: 0
            return Rgb(((n shr 16) and 0xff) / 255.0, ((n shr 8) and 0xff) / 255.0, (n and 0xff) / 255.0)
        }

    override fun equals(other: Any?): Boolean = other is HexColour && other.description == description

    override fun hashCode(): Int = description.hashCode()

    override fun toString(): String = description

    fun toJson(): JsonElement = JsonPrimitive(description)

    companion object {
        /** From `#rrggbb`, `rrggbb`, `#rgb` or `rgb`, in either case; null for anything else. */
        fun parse(text: String): HexColour? {
            var hex = text.trimCodePoints(::isSpaceOrTab).lowercase()
            if (hex.startsWith("#")) hex = hex.substring(1)
            if (hex.length == 3) hex = hex.map { "$it$it" }.joinToString("")
            if (hex.length != 6 || !hex.all { it in '0'..'9' || it in 'a'..'f' }) return null
            return HexColour("#$hex")
        }

        /** A string that isn't a colour doesn't read. */
        fun fromJson(json: JsonElement): HexColour = json.asString().let { parse(it) ?: notShaped("not a colour: $it") }
    }

    object Serializer : JsonShapeSerializer<HexColour>("ai.fleetlayer.mobile.core.HexColour", { HexColour.fromJson(it) }, { it.toJson() })
}
