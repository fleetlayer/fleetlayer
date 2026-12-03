package ai.fleetlayer.mobile.core

// Text as people see it. Kotlin strings are UTF-16, so a character outside the Basic Multilingual Plane (an emoji, a
// tag character) is two chars; these helpers work on whole code points, and on characters as a reader sees them
// (a letter with its accents, an emoji with its modifiers) where a rule counts or splits what's typed.

/** The code point that starts at `i`: a surrogate pair read as one. */
internal fun String.codePointAt(i: Int): Int {
    val c = this[i]
    if (c.isHighSurrogate() && i + 1 < length) {
        val d = this[i + 1]
        if (d.isLowSurrogate()) return 0x10000 + ((c.code - 0xD800) shl 10) + (d.code - 0xDC00)
    }
    return c.code
}

/** The code point that ends just before `i`. */
internal fun String.codePointBefore(i: Int): Int {
    val c = this[i - 1]
    if (c.isLowSurrogate() && i >= 2) {
        val h = this[i - 2]
        if (h.isHighSurrogate()) return 0x10000 + ((h.code - 0xD800) shl 10) + (c.code - 0xDC00)
    }
    return c.code
}

internal fun charCount(codePoint: Int): Int = if (codePoint >= 0x10000) 2 else 1

/** Calls `action` with each code point and where it starts. */
internal inline fun String.forEachCodePoint(action: (index: Int, codePoint: Int) -> Unit) {
    var i = 0
    while (i < length) {
        val cp = codePointAt(i)
        action(i, cp)
        i += charCount(cp)
    }
}

/** Unicode's White_Space property. */
internal fun isWhiteSpace(cp: Int): Boolean = when (cp) {
    in 0x09..0x0D, 0x20, 0x85, 0xA0, 0x1680, in 0x2000..0x200A, 0x2028, 0x2029, 0x202F, 0x205F, 0x3000 -> true
    else -> false
}

/** Spaces (Unicode's Zs) and the tab: what Apple's `whitespaces` set holds. */
internal fun isSpaceOrTab(cp: Int): Boolean = when (cp) {
    0x09, 0x20, 0xA0, 0x1680, in 0x2000..0x200A, 0x202F, 0x205F, 0x3000 -> true
    else -> false
}

/** Line ends: what Apple's `newlines` set holds. */
internal fun isLineEnd(cp: Int): Boolean = when (cp) {
    in 0x0A..0x0D, 0x85, 0x2028, 0x2029 -> true
    else -> false
}

/** The text without the code points `drop` matches at its start and its end. */
internal inline fun String.trimCodePoints(drop: (Int) -> Boolean): String {
    var start = 0
    while (start < length) {
        val cp = codePointAt(start)
        if (!drop(cp)) break
        start += charCount(cp)
    }
    var end = length
    while (end > start) {
        val cp = codePointBefore(end)
        if (!drop(cp)) break
        end -= charCount(cp)
    }
    return substring(start, end)
}

/** Without spaces, tabs and line ends at either end. */
internal fun String.trimSpacesAndLineEnds(): String = trimCodePoints { isSpaceOrTab(it) || isLineEnd(it) }

/**
 * Whether this is a letter or a number, as a whole-word match reads it. Past U+FFFF, where Kotlin has no character
 * classes everywhere, the historic scripts, the mathematical letters and digits, and the ideographs count.
 */
internal fun isLetterOrNumber(cp: Int): Boolean {
    if (cp < 0x10000) {
        return when (cp.toChar().category) {
            CharCategory.UPPERCASE_LETTER, CharCategory.LOWERCASE_LETTER, CharCategory.TITLECASE_LETTER,
            CharCategory.MODIFIER_LETTER, CharCategory.OTHER_LETTER, CharCategory.DECIMAL_DIGIT_NUMBER,
            CharCategory.LETTER_NUMBER, CharCategory.OTHER_NUMBER -> true
            else -> false
        }
    }
    return cp in 0x10000..0x1BCFF || cp in 0x1D400..0x1D7FF || cp in 0x20000..0x3FFFF
}

// Characters as a reader sees them: an approximation of Unicode's extended grapheme clusters (UAX #29) that's right
// for accents and other marks, emoji with modifiers and joiners, flags, Hangul syllables and CR LF.

private fun isControl(cp: Int): Boolean {
    if (cp == 0x200C || cp == 0x200D) return false
    if (cp < 0x20 || cp in 0x7F..0x9F || cp == 0x2028 || cp == 0x2029) return true
    return cp < 0x10000 && cp.toChar().category == CharCategory.FORMAT
}

/** A code point that joins the character before it. */
private fun extends(cp: Int): Boolean {
    if (cp == 0x200C || cp == 0x200D) return true
    if (cp in 0xFE00..0xFE0F || cp in 0x1F3FB..0x1F3FF || cp in 0xE0020..0xE007F || cp in 0xE0100..0xE01EF) return true
    if (cp >= 0x10000) return cp in 0x1D165..0x1D169 || cp in 0x1D16D..0x1D172 || cp in 0x1D17B..0x1D182
    return when (cp.toChar().category) {
        CharCategory.NON_SPACING_MARK, CharCategory.ENCLOSING_MARK, CharCategory.COMBINING_SPACING_MARK -> true
        else -> false
    }
}

private fun isPictographic(cp: Int): Boolean =
    cp in 0x1F000..0x1FAFF || cp in 0x2600..0x27BF || cp in 0x2300..0x23FF || cp in 0x2B00..0x2BFF ||
        cp in 0x2190..0x21FF || cp == 0xA9 || cp == 0xAE || cp == 0x203C || cp == 0x2049 || cp == 0x2122 || cp == 0x2139

private fun isRegionalIndicator(cp: Int): Boolean = cp in 0x1F1E6..0x1F1FF

private enum class Hangul { L, V, T, LV, LVT, NONE }

private fun hangul(cp: Int): Hangul = when (cp) {
    in 0x1100..0x115F, in 0xA960..0xA97C -> Hangul.L
    in 0x1160..0x11A7, in 0xD7B0..0xD7C6 -> Hangul.V
    in 0x11A8..0x11FF, in 0xD7CB..0xD7FB -> Hangul.T
    in 0xAC00..0xD7A3 -> if ((cp - 0xAC00) % 28 == 0) Hangul.LV else Hangul.LVT
    else -> Hangul.NONE
}

/** Where the character that starts at `start` ends. */
internal fun String.clusterEnd(start: Int): Int {
    val first = codePointAt(start)
    var i = start + charCount(first)
    if (first == 0x0D) return if (i < length && this[i] == '\n') i + 1 else i
    if (first == 0x0A || isControl(first)) return i
    if (isRegionalIndicator(first) && i < length && isRegionalIndicator(codePointAt(i))) i += 2
    var last = first
    var lastHangul = hangul(first)
    while (i < length) {
        val cp = codePointAt(i)
        val h = hangul(cp)
        val joins = extends(cp) ||
            (last == 0x200D && isPictographic(cp) && isPictographic(first)) ||
            (lastHangul == Hangul.L && h != Hangul.T && h != Hangul.NONE) ||
            ((lastHangul == Hangul.V || lastHangul == Hangul.LV) && (h == Hangul.V || h == Hangul.T)) ||
            ((lastHangul == Hangul.T || lastHangul == Hangul.LVT) && h == Hangul.T)
        if (!joins) break
        last = cp
        if (h != Hangul.NONE) lastHangul = h
        i += charCount(cp)
    }
    return i
}

/** Where the character that ends just before `end` starts. */
internal fun String.clusterStart(end: Int): Int {
    // Back over what may join a character before it, then forward again in whole characters.
    var back = end
    while (back > 0) {
        val cp = codePointBefore(back)
        back -= charCount(cp)
        if (!extends(cp) && hangul(cp) == Hangul.NONE && !isRegionalIndicator(cp) && !isPictographic(cp)) break
    }
    if (back > 0 && this[back] == '\n' && this[back - 1] == '\r') back--
    var start = back
    while (true) {
        val next = clusterEnd(start)
        if (next >= end) return start
        start = next
    }
}

/** How many characters a reader sees. */
internal fun String.characterCount(): Int {
    var n = 0
    var i = 0
    while (i < length) {
        i = clusterEnd(i)
        n++
    }
    return n
}

/** Whether `i` is between two characters a reader sees, not inside one. */
internal fun String.isCharacterBoundary(i: Int): Boolean {
    if (i <= 0 || i >= length) return true
    return clusterEnd(clusterStart(i)) == i
}

/** Whether the text starts with `prefix`, ending where a character a reader sees ends. */
internal fun String.startsWithCharacters(prefix: String): Boolean =
    startsWith(prefix) && isCharacterBoundary(prefix.length)

/** The characters a reader sees whose first code point is white space are separators: the words between them. */
internal fun String.splitOnWhiteSpace(): List<String> {
    val words = mutableListOf<String>()
    var start = -1
    var i = 0
    while (i < length) {
        val end = clusterEnd(i)
        if (isWhiteSpace(codePointAt(i))) {
            if (start >= 0) words.add(substring(start, i))
            start = -1
        } else if (start < 0) {
            start = i
        }
        i = end
    }
    if (start >= 0) words.add(substring(start))
    return words
}

/** Without the characters a reader sees whose first code point is white space, at the end. */
internal fun String.trimEndWhiteSpace(): String {
    var end = length
    while (end > 0) {
        val start = clusterStart(end)
        if (!isWhiteSpace(codePointAt(start))) break
        end = start
    }
    return substring(0, end)
}

/** Without the characters a reader sees whose first code point is white space, at the start. */
internal fun String.trimStartWhiteSpace(): String {
    var start = 0
    while (start < length && isWhiteSpace(codePointAt(start))) start = clusterEnd(start)
    return substring(start)
}

// Matching whatever the case or accents.

/** A text with its accents dropped and its case folded, and where each of its chars came from. */
internal class FoldedText(val text: String, private val starts: IntArray, private val ends: IntArray) {
    /** The original text's range for the folded chars from `start` up to `end`. */
    fun original(start: Int, end: Int): IntRange = starts[start] until ends[end - 1]
}

private fun isMark(cp: Int): Boolean = if (cp >= 0x10000) {
    cp in 0xE0100..0xE01EF
} else {
    val category = cp.toChar().category
    category == CharCategory.NON_SPACING_MARK || category == CharCategory.ENCLOSING_MARK
}

/** The text with marks dropped, letters by their base letter, and each char's case folded. */
internal fun fold(text: String): FoldedText {
    val out = StringBuilder(text.length)
    val starts = IntArray(text.length)
    val ends = IntArray(text.length)
    var n = 0
    text.forEachCodePoint { i, cp ->
        val size = charCount(cp)
        if (isMark(cp)) {
            // A dropped mark belongs to the letter before it: a match that ends on that letter takes its marks too.
            if (n > 0) ends[n - 1] = i + size
        } else if (size == 2) {
            out.append(text[i]).append(text[i + 1])
            starts[n] = i; ends[n] = i + 2; n++
            starts[n] = i; ends[n] = i + 2; n++
        } else {
            out.append(baseLetter(text[i]).uppercaseChar().lowercaseChar())
            starts[n] = i; ends[n] = i + 1; n++
        }
    }
    return FoldedText(out.toString(), starts.copyOf(n), ends.copyOf(n))
}

/** Where `term` (already folded) is in `text` at or after `from` (a folded index), whatever the case or accents. */
internal fun FoldedText.find(term: String, from: Int = 0): IntRange? {
    if (term.isEmpty()) return null
    val at = text.indexOf(term, from)
    if (at < 0) return null
    return original(at, at + term.length)
}

/** Whether `text` holds `term`, whatever the case or accents. */
internal fun holdsFolded(text: String, term: String): Boolean = fold(text).find(fold(term).text) != null

// Ordering names as people expect.

private fun Char.isAsciiDigit() = this in '0'..'9'

/** Names in order whatever their case, with runs of digits by their value: `ci 9` before `ci 10`. */
internal fun compareNames(a: String, b: String): Int {
    var i = 0
    var j = 0
    while (i < a.length && j < b.length) {
        if (a[i].isAsciiDigit() && b[j].isAsciiDigit()) {
            var ie = i
            while (ie < a.length && a[ie].isAsciiDigit()) ie++
            var je = j
            while (je < b.length && b[je].isAsciiDigit()) je++
            var ia = i
            while (ia < ie - 1 && a[ia] == '0') ia++
            var jb = j
            while (jb < je - 1 && b[jb] == '0') jb++
            if (ie - ia != je - jb) return (ie - ia).compareTo(je - jb)
            for (k in 0 until ie - ia) {
                if (a[ia + k] != b[jb + k]) return a[ia + k].compareTo(b[jb + k])
            }
            i = ie
            j = je
            continue
        }
        val x = a[i].uppercaseChar().lowercaseChar()
        val y = b[j].uppercaseChar().lowercaseChar()
        if (x != y) return codePointOrder(x).compareTo(codePointOrder(y))
        i++
        j++
    }
    return (a.length - i).compareTo(b.length - j)
}

/** A UTF-16 unit's place in code point order: surrogates (which stand for code points past U+FFFF) last. */
private fun codePointOrder(c: Char): Int = when (c.code) {
    in 0xD800..0xDFFF -> c.code + 0x2000
    in 0xE000..0xFFFF -> c.code - 0x800
    else -> c.code
}

/** Two texts in the order of their code points. */
internal fun compareCodePoints(a: String, b: String): Int {
    val n = minOf(a.length, b.length)
    for (k in 0 until n) {
        if (a[k] != b[k]) return codePointOrder(a[k]).compareTo(codePointOrder(b[k]))
    }
    return a.length.compareTo(b.length)
}
