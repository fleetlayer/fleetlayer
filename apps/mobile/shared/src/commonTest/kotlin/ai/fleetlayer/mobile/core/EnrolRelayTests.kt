package ai.fleetlayer.mobile.core

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue
import kotlinx.serialization.json.Json

/** sc-10755: the relay's requests and answers (the control plane's `chain_enrolments`, #122). */
class EnrolRelayTests {
    private val cancel = EnrolMessage.Cancel("00112233445566778899aabbccddeeff", "m.user", "stopped")

    @Test
    fun codesReadAsThePlaneReadsThem() {
        assertEquals("ABCDEFGHIJ", EnrolRelay.normalCode("abcde-fghij"))
        assertEquals("ABCDE23456", EnrolRelay.normalCode(" ABCDE 23456 "))
        assertNull(EnrolRelay.normalCode("ABCDE-FGHI"), "nine")
        assertNull(EnrolRelay.normalCode("ABCDE-FGHI1"), "1 isn't base32")
        assertEquals("ABCDE-FGHIJ", EnrolRelay.showCode("abcdefghij"))
    }

    @Test
    fun theRequestsAreThePlanesRoutes() {
        assertEquals(APIRequest(method = "POST", path = "v1/chains/enrolments"), EnrolRelay.start())
        val join = assertNotNull(EnrolRelay.join("abcde-fghij"))
        assertEquals("v1/chains/enrolments/join", join.path)
        assertEquals("""{"code":"ABCDEFGHIJ"}""", join.body!!.decodeToString())
        assertNull(EnrolRelay.join("nope"))

        val asNew = assertNotNull(EnrolRelay.post("e1", cancel, newToken = "flen_x"))
        assertEquals("v1/chains/enrolments/e1/messages", asNew.path)
        assertEquals("Bearer flen_x", asNew.allHeaders("fld_device")["Authorization"], "N's token, never the device's")
        val asExisting = assertNotNull(EnrolRelay.post("e1", cancel))
        assertEquals("Bearer fld_device", asExisting.allHeaders("fld_device")["Authorization"])

        val read = assertNotNull(EnrolRelay.read("e1", 3, "flen_x"))
        assertEquals("v1/chains/enrolments/e1/messages?after=3", read.url("https://f.example").removePrefix("https://f.example/"))
        assertEquals("DELETE", EnrolRelay.end("e1")!!.method)
        assertNull(EnrolRelay.read("../x", 0))
        assertNull(EnrolRelay.read("e1", -1))
        assertNull(EnrolRelay.end("a/b"))
    }

    @Test
    fun answersAreChecked() {
        val code = EnrolmentCode.fromJson(Json.parseToJsonElement("""{"id":"e1","code":"ABCDE-FGHIJ","expires":1765000600}"""))
        assertEquals(EnrolmentCode("e1", "ABCDE-FGHIJ", 1765000600), code)
        assertFailsWith<JsonShapeException> { EnrolmentCode.fromJson(Json.parseToJsonElement("""{"id":"e1","code":"short","expires":1}""")) }

        val join = EnrolmentJoin.fromJson(
            Json.parseToJsonElement("""{"id":"e1","token":"flen_abc","person":"p_lee","handle":"lee","expires":1765000600}"""),
        )
        assertEquals("p_lee", join.person)
        assertTrue("flen_abc" !in join.toString(), "the token isn't logged")
        assertFailsWith<JsonShapeException> {
            EnrolmentJoin.fromJson(Json.parseToJsonElement("""{"id":"e1","token":"fld_abc","person":"p_lee","handle":null,"expires":1}"""))
        }
        assertFailsWith<JsonShapeException> {
            EnrolmentJoin.fromJson(Json.parseToJsonElement("""{"id":"e1","token":"flen_abc","person":"Lee","handle":null,"expires":1}"""))
        }
    }

    @Test
    fun readsComeInOrderAndSayHowItEnded() {
        val m = cancel.toJson().toString()
        val r = RelayRead.fromJson(Json.parseToJsonElement("""{"messages":[{"seq":2,"message":$m}],"ended":null}"""), after = 1)
        assertEquals(listOf(2L to cancel), r.messages)
        assertEquals(2, r.last(1))
        assertNull(r.ended)
        val gone = RelayRead.fromJson(
            Json.parseToJsonElement("""{"messages":[],"ended":{"outcome":"expired","code":"fleetlayer.expired","reason":"this enrolment is gone"}}"""),
            after = 4,
        )
        assertEquals(EnrolmentEnding("expired", "fleetlayer.expired", "this enrolment is gone"), gone.ended)
        assertEquals(4, gone.last(4))
        assertFailsWith<EnrolEnded> {
            RelayRead.fromJson(Json.parseToJsonElement("""{"messages":[{"seq":2,"message":$m}],"ended":null}"""), after = 2)
        }
        val twice = """{"messages":[{"seq":3,"message":{"type":"m.key.verification.cancel","transaction_id":"00112233445566778899aabbccddeeff","code":"a","code":"c","reason":"b"}}],"ended":null}"""
        assertEquals("m.unexpected_message", assertFailsWith<EnrolEnded>("a field twice") { RelayRead.parse(twice, after = 0) }.code)
        assertFailsWith<EnrolEnded> { RelayRead.parse("not json", after = 0) }
        assertEquals(listOf(2L to cancel), RelayRead.parse("""{"messages":[{"seq":2,"message":$m}],"ended":null}""", after = 0).messages)
    }

    @Test
    fun whatThePlaneSaysIsShownOnlyWhenItHidesNothing() {
        assertEquals("lee", EnrolRelay.handleShown("lee"))
        assertNull(EnrolRelay.handleShown("lee smith"))
        assertNull(EnrolRelay.handleShown("le‮e"))
        assertNull(EnrolRelay.handleShown("x".repeat(65)))
        assertEquals("wait 4 minutes", EnrolRelay.reasonShown(" wait 4 minutes "))
        assertNull(EnrolRelay.reasonShown("x".repeat(301)))
        assertNull(EnrolRelay.reasonShown("ok​hidden"))
    }

    @Test
    fun refusalsAreOurOwnWords() {
        assertEquals(false, EnrolRelay.refusal(404, "that code isn't one waiting here", joining = true).final)
        assertTrue(EnrolRelay.refusal(409, "someone else used this code", joining = true).words.startsWith("Someone else used this code"))
        assertEquals("wait 3 minutes", EnrolRelay.refusal(429, "wait 3 minutes", joining = false).words)
        assertEquals("Too many tries. Wait a few minutes, then start again.", EnrolRelay.refusal(429, "x".repeat(400), joining = false).words)
        assertTrue(EnrolRelay.refusal(410, "", joining = false).final)
    }
}
