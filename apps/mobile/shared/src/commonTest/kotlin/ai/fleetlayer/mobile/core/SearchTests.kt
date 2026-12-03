package ai.fleetlayer.mobile.core

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue
import kotlinx.coroutines.test.runTest

class SearchingTest {
    @Test
    fun theTextGoesInTheBodyNeverTheAddress() {
        val request = APIRequest.search("  deploy \"the key\"  ")
        assertEquals("POST", request.method)
        assertEquals("v1/search", request.path)
        assertTrue(request.query.isEmpty())
        assertEquals("""{"q":"deploy \"the key\""}""", (request.body ?: ByteArray(0)).decodeToString())
        assertEquals("https://fleet.example/v1/search", request.url("https://fleet.example"))
        assertEquals("""{"limit":20,"perSession":2,"q":"abc"}""", (APIRequest.search("abc", limit = 20, perSession = 2).body ?: ByteArray(0)).decodeToString())
    }

    @Test
    fun anAnswerSaysWhatWasntSearched() = runTest {
        val json = """
        {"hits": [
          {"node": "studio", "sessionId": "d3m0-0001", "tab": "api", "offset": 18432, "kind": "assistant",
           "timestamp": "2026-11-30T14:02:11Z", "score": 2140, "excerpt": "…<b>ran</b> the migration…"},
          {"node": "laptop", "sessionId": "d3m0-0002", "agentId": "a1f", "offset": 4096, "excerpt": "write it up"}],
         "missing": [{"node": "build", "why": "offline"}], "partial": true, "indexing": ["laptop"]}
        """
        val client = Client(Scripted { 200 to json })
        val found = client.search("migration")
        assertEquals(2, found.hits.size)
        assertTrue(found.partial)
        assertEquals(listOf("laptop"), found.indexing)
        assertEquals(listOf(TranscriptSearch.Missing(node = "build", why = "offline")), found.missing)
        val first = found.hits[0]
        assertEquals("d3m0-0001@studio", first.session)
        assertEquals(18432L, first.offset)
        assertEquals(2140, first.score)
        assertEquals(parseTime("2026-11-30T14:02:11Z"), first.timestamp)
        // Markup in an excerpt is text someone wrote, kept as it is.
        assertEquals("…<b>ran</b> the migration…", first.excerpt)
        assertEquals("a1f", found.hits[1].agentId)
        assertNull(found.hits[1].tab)
        assertNull(found.hits[1].kind)
        // A control plane that leaves out the lists it has nothing in.
        val bare = readJson("""{"hits": []}""") { TranscriptSearch.fromJson(it) }
        assertTrue(bare.missing.isEmpty())
        assertFalse(bare.partial)
        assertTrue(bare.indexing.isEmpty())
    }

    @Test
    fun tooManySearchesAndAnOldControlPlane() = runTest {
        assertEquals(APIError.TooManyRequests, apiError { Client(Scripted { 429 to """{"error": "10 searches a minute"}""" }).search("abc") })
        assertEquals(APIError.NotFound, apiError { Client(Scripted { 404 to "" }).search("abc") })
    }

    @Test
    fun aTextTheControlPlaneWouldRefuseIsSaidSoFirst() {
        assertNotNull(TranscriptSearch.problem(" ab "))
        assertNull(TranscriptSearch.problem("abc"))
        assertNotNull(TranscriptSearch.problem("a".repeat(513)))
        assertNotNull(TranscriptSearch.problem(List(33) { "w" }.joinToString(" ")))
        assertNull(TranscriptSearch.problem(List(32) { "w" }.joinToString(" ")))
    }

    @Test
    fun theWordsAndPhrasesAreFoundInAnExcerpt() {
        val terms = TranscriptSearch.terms("deploy \"the key\" now")
        assertEquals(listOf("deploy", "the key", "now"), terms)
        val text = "Deploy now: the KEY is in the deployment notes"
        val found = TranscriptSearch.matches(terms, text).map { text.substring(it) }
        // Whole words only: "deployment" isn't "deploy".
        assertEquals(listOf("Deploy", "now", "the KEY"), found)
        // Overlapping matches are one.
        val both = TranscriptSearch.matches(listOf("the key", "key"), "the key").map { "the key".substring(it) }
        assertEquals(listOf("the key"), both)
    }

    @Test
    fun aHitIsShownInTheRowItsLineIsIn() {
        fun item(offset: Long, kind: TimelineItem.Kind = TimelineItem.Kind.ASSISTANT) =
            TimelineItem(id = ItemID(offset = offset, index = 0), kind = kind, text = "x")
        val rows: List<TimelineRow> = listOf(
            TimelineRow.Item(item(100, TimelineItem.Kind.USER), final = false),
            TimelineRow.Folded(Fold(first = ItemID(offset = 200, index = 0), last = ItemID(offset = 400, index = 0), toolCalls = 3, shellCommands = 0, seconds = null)),
            TimelineRow.Item(item(500), final = true),
        )
        assertEquals("100.0", rows.row(at = 100)?.id)
        assertEquals("fold-200.0", rows.row(at = 300)?.id)
        assertEquals("500.0", rows.row(at = 900)?.id)
        assertNull(rows.row(at = 50))
    }
}
