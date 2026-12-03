package ai.fleetlayer.mobile.demo

/**
 * The made-up release's chart of build times: bars on a light card, drawn here and written as a PNG, so the demo's
 * conversation can show an image without carrying one.
 */
internal object DemoPicture {
    const val WIDTH = 720
    const val HEIGHT = 420

    /** Each step's share of the build, from the left. */
    private val bars = listOf(0.34, 0.58, 0.92, 0.46, 0.22)

    /** The picture's pixels, a row at a time, red, green and blue. */
    fun pixels(): ByteArray {
        val out = ByteArray(WIDTH * HEIGHT * 3)
        val background = intArrayOf(0xF2, 0xF4, 0xF8)
        val grid = intArrayOf(0xDD, 0xE1, 0xE8)
        val bar = intArrayOf(0x2F, 0x80, 0xED)
        val tallest = intArrayOf(0xF2, 0x8C, 0x28)
        val left = 60
        val bottom = HEIGHT - 50
        val top = 40
        val slot = (WIDTH - left - 40) / bars.size
        for (y in 0 until HEIGHT) {
            for (x in 0 until WIDTH) {
                var colour = background
                if (x >= left && x < WIDTH - 40 && (y == bottom || (y > top && y < bottom && (bottom - y) % 80 == 0))) colour = grid
                val i = (x - left) / slot
                if (x >= left && i in bars.indices) {
                    val inSlot = (x - left) % slot
                    val height = (bars[i] * (bottom - top)).toInt()
                    if (inSlot in 18 until slot - 18 && y in bottom - height until bottom) colour = if (bars[i] == bars.max()) tallest else bar
                }
                val at = (y * WIDTH + x) * 3
                out[at] = colour[0].toByte()
                out[at + 1] = colour[1].toByte()
                out[at + 2] = colour[2].toByte()
            }
        }
        return out
    }

    /** The picture as a PNG: one IDAT of stored (uncompressed) deflate blocks, which every decoder reads. */
    val png: ByteArray by lazy { encode(pixels()) }

    private fun encode(rgb: ByteArray): ByteArray {
        val raw = ByteArray(HEIGHT * (WIDTH * 3 + 1))
        for (y in 0 until HEIGHT) {
            raw[y * (WIDTH * 3 + 1)] = 0
            rgb.copyInto(raw, y * (WIDTH * 3 + 1) + 1, y * WIDTH * 3, (y + 1) * WIDTH * 3)
        }
        val zlib = Bytes()
        zlib.add(0x78, 0x01)
        var at = 0
        while (at < raw.size) {
            val n = minOf(65_535, raw.size - at)
            val last = at + n == raw.size
            zlib.add(if (last) 1 else 0, n and 0xFF, n shr 8, n.inv() and 0xFF, (n.inv() shr 8) and 0xFF)
            zlib.add(raw, at, n)
            at += n
        }
        zlib.int(adler32(raw))
        val out = Bytes()
        out.add(0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A)
        val header = Bytes()
        header.int(WIDTH)
        header.int(HEIGHT)
        header.add(8, 2, 0, 0, 0)
        out.chunk("IHDR", header.bytes())
        out.chunk("IDAT", zlib.bytes())
        out.chunk("IEND", ByteArray(0))
        return out.bytes()
    }

    private fun adler32(data: ByteArray): Int {
        var a = 1L
        var b = 0L
        for (byte in data) {
            a = (a + (byte.toInt() and 0xFF)) % 65_521
            b = (b + a) % 65_521
        }
        return ((b shl 16) or a).toInt()
    }

    private val crcTable = IntArray(256) { n ->
        var c = n
        repeat(8) { c = if (c and 1 != 0) (0xEDB88320.toInt() xor (c ushr 1)) else (c ushr 1) }
        c
    }

    private fun crc32(data: ByteArray): Int {
        var c = -1
        for (byte in data) c = crcTable[(c xor byte.toInt()) and 0xFF] xor (c ushr 8)
        return c.inv()
    }

    private class Bytes {
        private var buffer = ByteArray(1 shl 16)
        private var size = 0

        private fun room(n: Int) {
            if (size + n > buffer.size) buffer = buffer.copyOf(maxOf(buffer.size * 2, size + n))
        }

        fun add(vararg values: Int) {
            room(values.size)
            for (v in values) buffer[size++] = v.toByte()
        }

        fun add(data: ByteArray, from: Int, count: Int) {
            room(count)
            data.copyInto(buffer, size, from, from + count)
            size += count
        }

        fun int(v: Int) = add(v ushr 24, (v ushr 16) and 0xFF, (v ushr 8) and 0xFF, v and 0xFF)

        fun chunk(type: String, data: ByteArray) {
            int(data.size)
            val typed = type.encodeToByteArray() + data
            add(typed, 0, typed.size)
            int(crc32(typed))
        }

        fun bytes(): ByteArray = buffer.copyOf(size)
    }
}
