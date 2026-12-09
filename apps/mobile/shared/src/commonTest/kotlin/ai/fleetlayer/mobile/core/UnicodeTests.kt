package ai.fleetlayer.mobile.core

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith
import kotlin.test.assertFalse
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue
import kotlinx.serialization.json.Json

// Characters past U+FFFF are two chars in a Kotlin string: these prove the rules read them as one code point, count
// their bytes as UTF-8, and count characters as a reader sees them.

private const val GRIN = "😀" // U+1F600, 4 bytes in UTF-8
private const val TAG_A = "󠁡" // U+E0061, a tag character
private const val LANGUAGE_TAG = "󠀁" // U+E0001
private const val THUMBS_UP_MEDIUM = "👍🏽" // U+1F44D U+1F3FD
private const val NEW_ZEALAND = "🇳🇿" // two regional indicators

class CodePointsTest {
    @Test
    fun aMessageIsMeasuredAndCheckedACodePointAtATime() {
        assertNull(Sayable.problem(GRIN.repeat(10_000)), "10,000 characters in 20,000 chars and 40,000 bytes")
        assertEquals(SayProblem.TooLong, Sayable.problem(GRIN.repeat(10_001)))
        assertEquals(10_000, Sayable.length(GRIN.repeat(10_000)))
        assertEquals(SayProblem.TooLong, Sayable.problem("é".repeat(10_001)))
        assertEquals(SayProblem.UnsayableCharacter, Sayable.problem("hi $LANGUAGE_TAG"))
        assertEquals(SayProblem.UnsayableCharacter, Sayable.problem("flag$TAG_A"))
        assertNull(Sayable.problem("$GRIN/clear"), "an emoji shows, so the line doesn't start with a slash")
        assertEquals(SayProblem.CommandLine(1), Sayable.problem("​⁠/clear"))
        assertNull(Sayable.problem("ship it $THUMBS_UP_MEDIUM"))
    }

    @Test
    fun anImagesCaptionAndPathAreCheckedACodePointAtATime() {
        assertEquals(ShownImage(GRIN, "/tmp/$GRIN.png"), ShownImage.parse("![$GRIN](/tmp/$GRIN.png)"))
        assertNull(ShownImage.parse("![x](/tmp/a$LANGUAGE_TAG.png)"))
        assertNull(ShownImage.parse("![x$TAG_A](/tmp/a.png)"))
        // A path of at most 4096 bytes in UTF-8, however few chars that is.
        assertNotNull(ShownImage.parse("![](/${GRIN.repeat(1023)}abc)"))
        assertNull(ShownImage.parse("![](/${GRIN.repeat(1024)})"))
    }

    @Test
    fun aSearchCountsCharactersAsAReaderSeesThem() {
        assertNotNull(TranscriptSearch.problem(GRIN + GRIN), "two characters, four chars")
        assertNull(TranscriptSearch.problem(THUMBS_UP_MEDIUM.repeat(3)))
        assertNotNull(TranscriptSearch.problem(NEW_ZEALAND + NEW_ZEALAND))
        assertNotNull(TranscriptSearch.problem("éé"), "a letter with its accent is one")
        assertNull(TranscriptSearch.problem(GRIN.repeat(512)))
        assertNotNull(TranscriptSearch.problem(GRIN.repeat(513)))
        assertEquals(3, "é$GRIN$NEW_ZEALAND".characterCount())
        assertEquals(2, "a\r\nb".split('b').first().characterCount())
    }

    @Test
    fun matchesIgnoreCaseAndAccentsAndKeepEmojiWhole() {
        val text = "Café open, café shut, cafeteria, ${GRIN}deploy$GRIN"
        val found = TranscriptSearch.matches(listOf("CAFE", "deploy"), text).map { text.substring(it) }
        assertEquals(listOf("Café", "café", "deploy"), found)
        assertEquals(listOf("Résumé"), searched(listOf(SessionSection("s", listOf(Session("n", "Résumé", tab = "Résumé")))), "resume").flatMap { it.sessions.map { s -> s.name } })
        assertTrue(holdsFolded("Ünïcödé $GRIN", "unicode"))
        assertFalse(holdsFolded("ł", "l"), "a letter that doesn't decompose keeps its own")
    }

    @Test
    fun whiteSpaceAndNamesWorkACodePointAtATime() {
        assertTrue(sameWords("$GRIN  hi　there", "$GRIN hi there"))
        assertFalse(sameWords(GRIN, "😁"))
        assertEquals(listOf("one", GRIN, "two"), "one $GRIN two".splitOnWhiteSpace())
        assertEquals("abc", "  abc  ".trimEndWhiteSpace().trimStartWhiteSpace())
        assertEquals(GRIN.repeat(8), Session("n", GRIN.repeat(10)).name, "the start of an ID never splits a character")
        assertTrue(compareNames("ci 9", "CI 10") < 0)
        assertTrue(compareCodePoints("�", GRIN) < 0, "past U+FFFF sorts after the rest")
    }
}

class ReadingJsonTest {
    @Test
    fun timesWithOffsetsAndDatesThatDontExist() {
        assertEquals(parseTime("2026-11-29T10:00:00Z"), parseTime("2026-11-29T12:00:00+02:00"))
        assertEquals(parseTime("2026-11-29T10:00:00Z"), parseTime("2026-11-29T09:30:00-0030"))
        assertEquals(parseTime("2026-12-06T11:59:59.941794Z"), parseTime("2026-12-06T11:59:59.941794+00:00"))
        assertNull(parseTime("2026-02-30T00:00:00Z"))
        assertNull(parseTime("2026-11-29 10:00:00Z"))
        assertNull(parseTime("2026-11-29T10:00:00"))
        assertNull(parseTime("2026-11-29T10:00:00.Z"))
        assertEquals(951_782_400_000L, parseTime("2000-02-29T00:00:00Z")?.toEpochMilliseconds())
    }

    @Test
    fun aValueOfTheWrongShapeFailsWhereItShouldAndIsForgivenWhereItMay() {
        // A session whose title is a number doesn't read, and with it the fleet.
        assertFailsWith<JsonShapeException> { readJson("""{"node":"n","sessionId":"s","title":5}""") { Session.fromJson(it) } }
        assertFailsWith<JsonShapeException> { readJson("""{"node":"n","sessionId":"s","meta":{"status":3}}""") { Session.fromJson(it) } }
        assertFailsWith<JsonShapeException> { readJson("""{"node":"n","sessionId":"s","mark":{"unread":true}}""") { Session.fromJson(it) } }
        assertFailsWith<JsonShapeException> { readJson("""{"node":"n","sessionId":"s","meta":{"running":"true"}}""") { Session.fromJson(it) } }
        assertFailsWith<JsonShapeException> { readJson("not json") { Session.fromJson(it) } }
        // Why it needs a restart (sc-10469): what it says, or none when it's of the wrong shape.
        val needs = readJson("""{"node":"n","sessionId":"s","meta":{"restartNeeded":["Claude Code 2.1.338 is installed"]}}""") { Session.fromJson(it) }
        assertEquals(listOf("Claude Code 2.1.338 is installed"), needs.restartNeeded)
        assertEquals(emptyList(), readJson("""{"node":"n","sessionId":"s","meta":{"restartNeeded":"yes"}}""") { Session.fromJson(it) }.restartNeeded)
        // A node's rolling restart: in words, kept through the cache, and none when it's of the wrong shape.
        val rolling = readJson(
            """{"name":"n","restarting":{"of":3,"done":1,"current":"s1","skipped":["s2"],"ended":false}}""",
        ) { Node.fromJson(it) }
        val name = { id: String -> if (id == "s1") "api" else null }
        assertEquals("Restarting 1 of 3: api, 1 passed over", rolling.restarting?.words(name))
        assertEquals(rolling, Node.fromJson(rolling.toJson()))
        val stopped = NodeRestart(of = 2, done = 1, failed = "s9", ended = true)
        assertEquals("Restarted 1 of 2, stopped at a session", stopped.words(name))
        // Stopping it (sc-10491): only whoever started it, while it runs; then it says it was stopped.
        val mine = readJson(
            """{"name":"n","restarting":{"of":3,"done":1,"current":"s1","skipped":[],"ended":false,"yours":true}}""",
        ) { Node.fromJson(it) }.restarting!!
        assertEquals(true, mine.canStop)
        assertEquals(mine, NodeRestart.fromJson(mine.toJson()))
        assertEquals(false, mine.copy(yours = false).canStop)
        assertEquals("Stopping after this one: 1 of 3: api", mine.copy(stopped = true).words(name))
        assertEquals(false, mine.copy(stopped = true).canStop)
        assertEquals("Stopped after 2 of 3", mine.copy(done = 2, stopped = true, ended = true).words(name))
        val stop = APIRequest.stopNodeRestart("box")
        assertEquals(Triple("DELETE", "v1/nodes/restart", listOf(QueryItem("node", "box"))), Triple(stop.method, stop.path, stop.query))
        assertEquals(null, readJson("""{"name":"n","restarting":{"of":"3"}}""") { Node.fromJson(it) }.restarting)
        // A prompt, a queue or capabilities that don't read are none; a usage tier in quotes is none.
        val s = readJson(
            """{"node":"n","sessionId":"s","usageTier":"1","meta":{"prompt":{"kind":"question"},"queued":[{"at":"x"}],"capabilities":{"say":{"whileWorking":1}}}}""",
        ) { Session.fromJson(it) }
        assertNull(s.prompt)
        assertNull(s.queued)
        assertNull(s.capabilities)
        assertNull(s.usageTier)
        // A view with a colour that isn't one keeps its groups and drops its icons.
        val fleet = readJson(
            """{"nodes":[],"sessions":[],"view":{"icons":{"a@n":{"colour":"teal"}},"groups":[{"id":"g","label":"G","sessions":["a@n"]}]}}""",
        ) { Fleet.fromJson(it) }
        assertEquals(emptyMap(), fleet.view?.icons)
        assertEquals(listOf("a@n"), fleet.view?.groups?.single()?.sessions)
        // A whole number written with a fraction still reads; one that isn't whole doesn't.
        assertEquals(3, readJson("""{"n":3.0,"label":"x"}""") { BlockedPrompt.Option.fromJson(it) }.n)
        assertFailsWith<JsonShapeException> { readJson("""{"n":3.5,"label":"x"}""") { BlockedPrompt.Option.fromJson(it) } }
        assertNull(ItemID.parse("١.0"), "only ASCII digits")
    }

    @Test
    fun whatThePhoneKeepsReadsBackAndReadsTheOlderAppsFiles() {
        val sent = SentMessage(id = "a", to = "t@n", text = "hi", after = ItemID(40, 1), at = parseTime("2026-11-29T10:00:00.5Z")!!, images = listOf("p.png"))
        assertEquals(sent, Json.decodeFromString(SentMessage.Serializer, Json.encodeToString(SentMessage.Serializer, sent)))
        // The older app wrote times as seconds since 2001 began.
        val old = readJson("""{"id":"a","to":"t@n","text":"hi","at":0}""") { SentMessage.fromJson(it) }
        assertEquals(parseTime("2001-01-01T00:00:00Z"), old.at)
        assertNull(old.after)
        val view = FleetView(icons = mapOf("a@n" to SessionIcon(text = "A", colour = HexColour.parse("#0f0"))), groups = listOf(ViewGroup("g", "G")))
        assertEquals(view, Json.decodeFromString(FleetView.Serializer, Json.encodeToString(FleetView.Serializer, view)))
        assertEquals("""{"id":"g","label":"G","sessions":[]}""", ViewGroup("g", "G").toJson().toString())
        assertEquals("""{"picks":[1,2]}""", PromptAnswer(picks = listOf(1, 2)).toJson().toString())
    }

    @Test
    fun aViewMovesASessionToOneGroupAtMost() {
        val view = FleetView(groups = listOf(ViewGroup("a", "A", sessions = listOf("x@n")), ViewGroup("b", "B")))
        val moved = view.moved("x@n", to = "b")
        assertEquals(listOf(emptyList(), listOf("x@n")), moved.groups.map { it.sessions })
        assertEquals("b", moved.group(of = "x@n")?.id)
        assertNull(moved.moved("x@n", to = null).group(of = "x@n"))
    }

    @Test
    fun coloursAndHosts() {
        assertEquals("#aabbcc", HexColour.parse(" #ABC\t").toString())
        assertNull(HexColour.parse("#abcd"))
        assertNull(HexColour.parse("ａbc"), "only ASCII hex digits")
        assertEquals(1.0, HexColour.parse("#ff8000")!!.rgb.red)
        assertEquals("::1", urlHost("https://sam@[::1]:8080/x"))
        assertEquals("example.com", urlHost("//example.com/a?b"))
        assertEquals("example.com", urlHost("https://user:pw@example.com:443"))
        assertNull(urlHost("example.com/a"))
        assertNull(urlHost("file:///tmp/a"))
        assertEquals("Open example.org", BlockedPrompt.Tool("fetch", kind = ToolKind.WEB, url = "http://example.org").title)
        assertEquals("Open notes", BlockedPrompt.Tool("fetch", kind = ToolKind.WEB, url = "notes").title)
    }
}
