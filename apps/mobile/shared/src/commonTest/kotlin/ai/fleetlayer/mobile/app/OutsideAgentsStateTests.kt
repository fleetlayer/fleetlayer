package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.APIRequest
import ai.fleetlayer.mobile.core.Client
import ai.fleetlayer.mobile.core.OutsideAgentList
import ai.fleetlayer.mobile.core.OutsideAnswer
import ai.fleetlayer.mobile.core.Scripted
import ai.fleetlayer.mobile.core.body
import ai.fleetlayer.mobile.core.readJson
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNull
import kotlin.test.assertTrue
import kotlinx.coroutines.test.runTest

class OutsideAgentsStateTests {
    private val listed = """{"admin":true,"agents":[
        {"address":"kiwi@muse","title":"Kiwi","owner":"person:rosa","createdAt":1000,"rotatedAt":null,"answers":2,
         "mayMessage":[{"to":["billing@workers"],"why":"subscriptions","until":null},{"to":["billing@workers","docs@workers"]}]},
        {"address":"helper@notes-app","title":null,"owner":"person:jun","createdAt":2000,"rotatedAt":3000,"answers":0,"mayMessage":[]}
    ]}"""

    private fun state(asked: MutableList<APIRequest> = mutableListOf(), answer: (APIRequest) -> Pair<Int, String>? = { null }) =
        OutsideAgentsState(
            Client(
                Scripted { r ->
                    asked += r
                    answer(r) ?: when {
                        r.path.endsWith("/inbox") && r.method == "GET" ->
                            200 to """{"answers":[{"id":7,"from":"billing@workers","fromTitle":"Billing","inReplyTo":null,"text":"NZ$89","at":5000}]}"""
                        r.method == "GET" -> 200 to listed
                        r.method == "POST" -> 200 to """{"agent":{"address":"fig@muse","owner":"person:sam"},"key":"flk_out_abc"}"""
                        else -> 200 to "{}"
                    }
                },
            ),
        )

    @Test
    fun theListReadsAsTheDashboardSaysIt() {
        val list = readJson(listed) { OutsideAgentList.fromJson(it) }
        assertTrue(list.admin)
        val kiwi = list.agent("kiwi@muse")!!
        assertEquals("Kiwi", kiwi.name)
        assertEquals("rosa", kiwi.ownerHandle)
        assertEquals("Can message billing@workers, docs@workers", kiwi.reachWords)
        assertEquals("2 answers waiting", kiwi.answerWords)
        val helper = list.agent("helper@notes-app")!!
        assertEquals("helper@notes-app", helper.name)
        assertEquals("Can't message anyone yet: a rule has to allow it", helper.reachWords)
        assertNull(helper.answerWords)
        assertEquals(3000L, helper.keyMadeAt)
    }

    @Test
    fun anAnswerReadsItsNumberedId() {
        val a = readJson("""{"id":7,"from":"billing@workers","fromTitle":null,"text":"hi","at":5}""") { OutsideAnswer.fromJson(it) }
        assertEquals(OutsideAnswer("7", "billing@workers", null, "hi", 5), a)
        assertEquals("billing@workers", a.fromName)
    }

    @Test
    fun addingSendsTheAddressAndShowsTheKeyOnce() = runTest {
        val asked = mutableListOf<APIRequest>()
        val s = state(asked)
        s.load()
        assertFalse(s.canAdd, "it needs a name and an app")
        s.name = " Fig "
        s.app = "muse"
        assertTrue(s.canAdd)
        assertTrue(s.add())
        val post = asked.single { it.method == "POST" }
        assertEquals("v1/outside-agents", post.path)
        assertEquals("""{"address":"fig@muse"}""", body(post))
        assertEquals("fig@muse", s.made?.address)
        assertEquals("flk_out_abc", s.made?.key)
        assertTrue(s.made!!.added)
        assertFalse("flk_out_abc" in s.made.toString(), "a key never goes in a log line")
        assertEquals("" to "", s.name to s.app, "the form is cleared")
        s.forgetKey()
        assertNull(s.made)
    }

    @Test
    fun aNameTheControlPlaneWouldRefuseCantBeAdded() = runTest {
        val s = state()
        s.name = "kiwi bird"
        s.app = "muse"
        assertFalse(s.canAdd)
        s.name = "kiwi"
        s.app = "-muse"
        assertFalse(s.canAdd)
    }

    @Test
    fun aRefusalShowsInTheControlPlanesWords() = runTest {
        val s = state { r ->
            if (r.method == "POST") 400 to """{"error":"you have 10 outside agents, the most you can have: remove one first"}""" else null
        }
        s.name = "kiwi"
        s.app = "muse"
        assertFalse(s.add())
        assertEquals("You have 10 outside agents, the most you can have: remove one first.", s.failed)
        assertNull(s.made)
        assertEquals("kiwi", s.name, "the words stay")
    }

    @Test
    fun aNewKeyWithoutAFreshPasskeySaysWhy() = runTest {
        val asked = mutableListOf<APIRequest>()
        val s = state(asked) { r ->
            if (r.path.endsWith("/key")) 403 to """{"error":"a new key needs your passkey from the last ten minutes: sign in again"}""" else null
        }
        assertFalse(s.newKey("kiwi@muse"))
        assertEquals("v1/outside-agents/kiwi@muse/key", asked.single().path)
        assertTrue(s.failed!!.contains("from the dashboard"), s.failed)
        assertNull(s.made)
    }

    @Test
    fun aNewKeyIsShownOnceForItsAgent() = runTest {
        val s = state { r -> if (r.path.endsWith("/key")) 200 to """{"key":"flk_out_new"}""" else null }
        assertTrue(s.newKey("kiwi@muse"))
        assertEquals("flk_out_new", s.made?.key)
        assertFalse(s.made!!.added)
    }

    @Test
    fun removingSaysWhatChangedAndAddressesTheAgent() = runTest {
        val asked = mutableListOf<APIRequest>()
        val s = state(asked)
        assertTrue(s.remove("kiwi@muse"))
        val gone = asked.first()
        assertEquals("DELETE" to "v1/outside-agents/kiwi@muse", gone.method to gone.path)
        assertEquals("https://fleet.example/v1/outside-agents/kiwi@muse", gone.url("https://fleet.example"))
        assertEquals("Removed kiwi@muse. Its key no longer works.", s.done)
    }

    @Test
    fun theInboxIsReadAndCleared() = runTest {
        val asked = mutableListOf<APIRequest>()
        val s = state(asked)
        s.openInbox("kiwi@muse")
        assertEquals(listOf("NZ$89"), s.answers?.map { it.text })
        assertEquals("Billing", s.answers?.single()?.fromName)
        assertTrue(s.clearInbox("kiwi@muse"))
        assertTrue(asked.any { it.method == "DELETE" && it.path == "v1/outside-agents/kiwi@muse/inbox" })
        assertEquals(emptyList(), s.answers)
        assertEquals("Answers for kiwi@muse deleted.", s.done)
    }

    @Test
    fun anAgentThatsGoneSaysSo() = runTest {
        val s = state { r -> if (r.method == "DELETE") 404 to """{"error":"you have no outside agent kiwi@muse"}""" else null }
        assertFalse(s.remove("kiwi@muse"))
        assertEquals("That outside agent isn't there any more.", s.failed)
    }

    @Test
    fun aFleetWithoutThemSaysSo() = runTest {
        val s = state { 404 to "" }
        s.load()
        assertEquals("This fleet doesn't have outside agents yet.", s.loadFailed)
    }
}
