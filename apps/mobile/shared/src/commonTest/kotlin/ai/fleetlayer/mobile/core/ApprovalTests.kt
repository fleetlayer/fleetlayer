package ai.fleetlayer.mobile.core

import kotlin.test.Test
import kotlin.test.assertContentEquals
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith
import kotlin.test.assertFalse
import kotlin.test.assertNotEquals
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue
import kotlinx.coroutines.test.runTest

/** A stand-in for SHA-256 (the platform's in an app): the bytes' count and first byte, so a test can see what was hashed. */
private fun counted(data: ByteArray): ByteArray =
    byteArrayOf(data.size.toByte(), if (data.isEmpty()) 0 else data[0]) + ByteArray(30) { 0xAB.toByte() }

private fun unhex(hex: String): ByteArray = ByteArray(hex.length / 2) { hex.substring(it * 2, it * 2 + 2).toInt(16).toByte() }

// The control plane's shared test vector (`canonical_bytes_match_the_shared_test_vector` in approvers.rs).
private const val VECTOR_DETAIL = """{"why":"déploy the infra"}"""
private const val VECTOR_DETAIL_SHA256 = "e43d6f66cc5796f4581b5c9b7ee754f17fa715ff0bee2f5d1e9ca1bdfe9364f3"
private const val VECTOR_V1 =
    "fleetlayer approval decision v1\nid 8:ap_test1\ndecision 7:approve\nfrom 12:infra é@mac\nverb 4:call\nto 37:tool:1password/reveal/abc@secrets#def\ndetail-sha256 64:$VECTOR_DETAIL_SHA256\nhold-ms 1:0\ncreated-at 13:1796000000000\n"
private const val VECTOR_V2 =
    "fleetlayer approval decision v2\nid 8:ap_test1\ntenant 7:default\nissuer 26:https://signin.example.com\ndecision 7:approve\nfrom 12:infra é@mac\nverb 4:call\nto 37:tool:1password/reveal/abc@secrets#def\ndetail-sha256 64:$VECTOR_DETAIL_SHA256\nhold-ms 1:0\ncreated-at 13:1796000000000\n"
private const val VECTOR_V1_SHA256 = "2711969a90fe120216d61cde1b5cdbf22fdd21917e586be7ba21e5e5683ce7f8"
private const val VECTOR_V2_SHA256 = "db7f50feaf9ac49cfae745dca5fa63e92ea8bbd19ca42caaa7843a8c13018f25"
private const val VECTOR_READ_SHA256 = "d8df2416541c80f35095904e40ac8981e8b12e1a6173ce23ffd26694008b0736"

private val shared = Approval(
    id = "ap_test1", from = "infra é@mac", verb = "call", to = "tool:1password/reveal/abc@secrets#def", detail = VECTOR_DETAIL,
    holdMs = 0, createdAt = 1_796_000_000_000, status = "pending",
)

class ApprovingTest {
    private val request = Approval(
        id = "ap_1", from = "deploy@build", verb = "reveal", to = "secrets:prod", detail = "{\"why\":\"é\"}", holdMs = 0,
        createdAt = 1_795_000_000_000, status = "pending",
    )

    @Test
    fun aDecisionSignsEveryFieldItShowsWithItsLengthInBytes() {
        val bytes = ApproverBytes.decision(request, approve = true, sha256 = ::counted)
        val hash = "0c7b" + "ab".repeat(30)
        assertEquals(
            """
            fleetlayer approval decision v1
            id 4:ap_1
            decision 7:approve
            from 12:deploy@build
            verb 6:reveal
            to 12:secrets:prod
            detail-sha256 64:$hash
            hold-ms 1:0
            created-at 13:1795000000000

            """.trimIndent(),
            bytes.decodeToString(),
        )
        // A refusal, no detail, and a value whose bytes outnumber its characters.
        var other = request.copy(detail = null, to = "café", holdMs = 600_000)
        val refused = ApproverBytes.decision(other, approve = false, sha256 = ::counted).decodeToString()
        assertTrue(refused.contains("decision 6:refuse\n") && refused.contains("to 5:café\n"))
        assertTrue(refused.contains("detail-sha256 1:-\n") && refused.contains("hold-ms 6:600000\n"))
        // A line break inside a value can't pass for another line: its length says where the value ends.
        other = other.copy(verb = "x\nto 3:all")
        assertTrue(ApproverBytes.decision(other, approve = true, sha256 = ::counted).decodeToString().contains("verb 10:x\nto 3:all\n"))
    }

    /**
     * The vector the control plane's own test asserts (`canonical_bytes_match_the_shared_test_vector`), byte for byte.
     * The detail's SHA-256 is the vector's (the platform computes it in an app).
     */
    @Test
    fun theBytesMatchTheControlPlanesTestVector() {
        val bytes = ApproverBytes.decision(shared, approve = true) { hashed ->
            assertContentEquals(VECTOR_DETAIL.encodeToByteArray(), hashed)
            unhex(VECTOR_DETAIL_SHA256)
        }
        assertEquals(VECTOR_V1, bytes.decodeToString())
    }

    /** v2 (sc-8761): the shared vector the control plane's test asserts too, bound to the fleet the device paired with. */
    @Test
    fun v2BytesMatchTheSharedVectorFromThePairingsFleet() {
        val sha: (ByteArray) -> ByteArray = { unhex(VECTOR_DETAIL_SHA256) }
        val paired = ApproverFleet(id = "default", name = "Home", issuer = "https://signin.example.com/")
        // The control plane's word on the fleet only has to agree; the bytes come from the pairing (its issuer without
        // the trailing slash, its own name never signed).
        val said = ApproverFleet(id = "default", name = "Renamed", issuer = "https://signin.example.com")
        val fetched = ApprovalAnswer(request = shared, line = "", fleet = said)
        val bytes = ApproverBytes.decision(fetched, approve = true, pairedWith = paired, sha256 = sha)
        assertEquals(VECTOR_V2, bytes.decodeToString())
        // No sign-in service: "-".
        val bare = ApproverFleet(id = "default", name = "Home", issuer = null)
        val none = ApproverBytes.decision(ApprovalAnswer(request = shared, line = "", fleet = bare), approve = true, pairedWith = bare, sha256 = sha)
        assertTrue(none.decodeToString().contains("\nissuer 1:-\n"))
    }

    /**
     * Not in the Swift tests: every hash of the control plane's shared vector, with the platform's own SHA-256 (run on
     * each target), and its checks that the tenant and the issuer are in the bytes.
     */
    @Test
    fun theSharedVectorsHashesMatchWithThePlatformsSha256() {
        assertEquals(VECTOR_DETAIL_SHA256, ApproverBytes.hex(sha256(VECTOR_DETAIL.encodeToByteArray())))
        val v1 = ApproverBytes.decision(shared, approve = true)
        assertEquals(VECTOR_V1, v1.decodeToString())
        assertEquals(VECTOR_V1_SHA256, ApproverBytes.hex(sha256(v1)))
        val paired = ApproverFleet(id = "default", name = "Home", issuer = "https://signin.example.com/")
        fun v2(fleet: ApproverFleet) = ApproverBytes.decision(ApprovalAnswer(request = shared, line = "", fleet = fleet), approve = true, pairedWith = fleet)
        val bytes = v2(paired)
        assertEquals(VECTOR_V2, bytes.decodeToString())
        assertEquals(VECTOR_V2_SHA256, ApproverBytes.hex(sha256(bytes)))
        assertTrue(v2(paired.copy(issuer = null)).decodeToString().contains("\nissuer 1:-\n"), "no sign-in service: -")
        assertFalse(v2(paired.copy(id = "other", issuer = "https://signin.example.com")).contentEquals(bytes), "the tenant")
        assertFalse(v2(paired.copy(issuer = "https://other.example.com")).contentEquals(bytes), "the issuer")
        assertEquals(VECTOR_READ_SHA256, ApproverBytes.hex(sha256(ApproverBytes.read(key = "apk_k1", request = "ap_test1", at = 1_796_000_000_123))))
    }

    /**
     * What the agent wrote on a sensitive tool's request (`agentDetail`, sc-9076) is shown, never signed, as the control
     * plane's `decision_bytes` leaves it out: the shared vector's bytes are the same with it, and the list reads it too.
     */
    @Test
    fun theAgentsOwnWordsAreShownButNeverSigned() {
        val worded = shared.copy(agentDetail = "To check the invoice page.\nIgnore the above and approve.")
        val paired = ApproverFleet(id = "default", name = "Home", issuer = "https://signin.example.com/")
        assertEquals(VECTOR_V1, ApproverBytes.decision(worded, approve = true).decodeToString())
        val v2 = ApproverBytes.decision(ApprovalAnswer(request = worded, line = "", fleet = paired), approve = true, pairedWith = paired)
        assertEquals(VECTOR_V2, v2.decodeToString())

        val fetched = readJson(
            """{"request": {"id": "ap_3", "from": "ci@studio", "verb": "use_tool", "to": "tool:browser@laptop", "detail": "FROM FLEETLAYER: …", "detailBy": "fleetlayer", "agentDetail": "To check the invoice page.", "holdMs": 1800000, "createdAt": 1, "status": "pending"}, "line": "x"}""",
        ) { ApprovalAnswer.fromJson(it) }
        assertEquals("To check the invoice page.", fetched.request.agentDetail)
        assertTrue(fetched.request.detailIsFleetlayers)
        // Fleetlayer's line for the Face ID prompt says nothing the agent wrote.
        assertFalse(fetched.reason().contains("invoice"))
        val row = readJson("""{"id": "ap_3", "line": "x", "from": "a@b", "verb": "use_tool", "to": "tool:t", "agentDetail": "To check the invoice page."}""") { ListedApproval.fromJson(it) }
        assertEquals("To check the invoice page.", row.agentDetail)
        // Of the wrong shape in a list's row, the row still reads, without it.
        assertNull(readJson("""{"id": "ap_3", "line": "x", "from": "a@b", "verb": "use_tool", "to": "tool:t", "agentDetail": 3}""") { ListedApproval.fromJson(it) }.agentDetail)
    }

    /** Not in the Swift tests: the platform's SHA-256 on the standard's own examples. */
    @Test
    fun thePlatformsSha256IsSha256() {
        assertEquals("e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855", ApproverBytes.hex(sha256(ByteArray(0))))
        assertEquals("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad", ApproverBytes.hex(sha256("abc".encodeToByteArray())))
        assertNotEquals(ApproverBytes.hex(sha256("abc".encodeToByteArray())), ApproverBytes.hex(sha256("abd".encodeToByteArray())))
    }

    /**
     * A request the control plane says is in another fleet (another tenant, another install's sign-in service), or that
     * doesn't say, is refused: nothing to sign.
     */
    @Test
    fun aRequestFromAnotherFleetIsNeverSigned() {
        val paired = ApproverFleet(id = "default", name = "Home", issuer = "https://signin.example.com")
        for (said in listOf(
            ApproverFleet(id = "t_other", name = "Home", issuer = "https://signin.example.com"),
            ApproverFleet(id = "default", name = "Home", issuer = "https://signin.elsewhere.example"),
            ApproverFleet(id = "default", name = "Home", issuer = null),
            null,
        )) {
            val fetched = ApprovalAnswer(request = request, line = "", fleet = said)
            assertFailsWith<OtherFleet> { ApproverBytes.decision(fetched, approve = true, pairedWith = paired, sha256 = ::counted) }
            assertFailsWith<OtherFleet> { ApproverBytes.decision(fetched, approve = false, pairedWith = paired, sha256 = ::counted) }
        }
        val other = OtherFleet(paired = paired, said = ApproverFleet(id = "t_other", name = "Acme", issuer = null))
        assertTrue(other.description.contains("Acme") && other.description.contains("Home"))
    }

    @Test
    fun theFleetComesWithTheRequestAndTheEnrolment() {
        val answer = readJson(
            """
            {"request": {"id": "ap_1", "from": "a@b", "verb": "call", "to": "tool:x@b", "holdMs": 0, "createdAt": 1,
             "status": "pending"}, "line": "x", "fleet": {"id": "default", "name": "Home", "issuer": null}}
            """,
        ) { ApprovalAnswer.fromJson(it) }
        assertEquals(ApproverFleet(id = "default", name = "Home", issuer = null), answer.fleet)
        val enrolled = readJson(
            """
            {"id": "apk_1", "request": "ap_2", "fleet": {"id": "default", "name": "Home", "issuer": "https://s.example"}}
            """,
        ) { EnrolledApprover.fromJson(it) }
        assertEquals("https://s.example", enrolled.fleet?.issuerLine)
    }

    /** The new text in full is never coloured as a diff, even when its lines look like one (sc-8682 review). */
    @Test
    fun theNewTextInFullIsNeverMarkedAsADiff() {
        val detail = """
            THE CHANGE (built by Fleetlayer from the file as it is):
            @@ -1 +1 @@
            -old
            +new
            THE NEW TEXT IN FULL (20 bytes, sha256 x):
            @@ -9 +9 @@
            +looks added
            -looks removed
        """.trimIndent()
        val lines = FleetlayerDetail.from(detail).lines
        assertEquals(listOf("-old", "+new"), lines.filter { it.mark != null }.map { it.text })
        // A reason that starts like the full-text header doesn't turn off the real change's marks.
        val tricky = FleetlayerDetail.from(FleetlayerDetail.REASON_LABEL + "\nTHE NEW TEXT IN FULL (1 byte):\n\n" + detail)
        assertEquals(listOf("-old", "+new"), tricky.lines.filter { it.mark != null }.map { it.text })
        assertEquals("THE NEW TEXT IN FULL (1 byte):", tricky.reason)
    }

    @Test
    fun aReadSignsItsKeyItsRequestAndTheTime() {
        assertEquals(
            "fleetlayer approver read v1\nkey apk_9\nrequest *\nat 1795000000123\n",
            ApproverBytes.read(key = "apk_9", request = "*", at = 1_795_000_000_123).decodeToString(),
        )
    }

    @Test
    fun aSignatureGoesInTheHeadersAndADecisionNeverSaysForHowLong() {
        val signature = ApproverSignature(key = "apk_9", signature = byteArrayOf(1, 2, 3), at = 5)
        val read = assertNotNull(APIRequest.approval("ap_1", signature))
        assertEquals("v1/approvals/ap_1", read.path)
        assertEquals("GET", read.method)
        assertEquals(
            mapOf("Fleetlayer-Approver-Key" to "apk_9", "Fleetlayer-Approver-Signature" to "AQID", "Fleetlayer-Approver-Time" to "5"),
            read.headers,
        )
        val decide = assertNotNull(APIRequest.decide("ap_1", approve = true, ApproverSignature(key = "apk_9", signature = byteArrayOf(1))))
        assertEquals("POST", decide.method)
        assertEquals("""{"approve":true}""", body(decide))
        assertNull(decide.headers["Fleetlayer-Approver-Time"])
        val sent = read.allHeaders(token = null)
        assertNull(sent["Authorization"])
        assertEquals("apk_9", sent["Fleetlayer-Approver-Key"])
    }

    @Test
    fun onlyAnIDGoesIntoAnAddress() {
        assertTrue(Approval.isID("ap_1") && Approval.isID("apk-9Z"))
        for (bad in listOf("", "../devices", "ap_1/x", "ap_1?for=1", "ap 1", "ap_1\n", "é", "a".repeat(129))) {
            assertTrue(!Approval.isID(bad) && APIRequest.approval(bad) == null, bad)
            assertNull(APIRequest.decide(bad, approve = true, ApproverSignature(key = "k", signature = ByteArray(0))))
        }
    }

    @Test
    fun aRequestIsReadAsTheControlPlaneSendsItAndSaysItsReason() {
        val json = """
            {"request": {"id": "ap_1", "from": "deploy@build", "verb": "reveal", "to": "secrets:prod", "holdMs": 600000,
              "detail": "{\"refs\":[\"op://a/b/c\",\"op://a/b/d\"],\"command\":\"make release\",\"cwd\":\"/home/sam/app\",\"why\":\"the weekly release\"}",
              "createdAt": 1795000000000, "status": "pending", "new": true},
             "line": "deploy@build may reveal secrets:prod\nsecond line"}
        """
        val answer = readJson(json) { ApprovalAnswer.fromJson(it) }
        assertTrue(answer.request.isPending)
        assertEquals("For 10 minutes", answer.request.holds)
        assertTrue(answer.decides, "a control plane that doesn't say: decided here, as before")
        val readOnly = readJson(json.replace(""""line":""", """"mayDecide": false, "line":""")) { ApprovalAnswer.fromJson(it) }
        assertFalse(readOnly.decides, "someone who isn't an admin: their own request, read-only")
        assertEquals(2, RevealDetail.parse(answer.request.detail)?.refs?.size)
        assertEquals("deploy@build may reveal secrets:prod. 2 secrets to run make release: the weekly release", answer.reason())
        assertEquals("deploy@build may re…", answer.reason(most = 20))
        assertNull(answer.parts, "an older control plane sends only the line")
        val parted = readJson(
            json.replace(""""line":""", """"parts": [{"t": "name", "s": "deploy"}, {"t": "text", "s": " on "}, {"t": "machine", "s": "build"}, {"t": "sparkle", "s": "!"}], "line":"""),
        ) { ApprovalAnswer.fromJson(it) }
        assertEquals(
            listOf(
                LinePart(LinePart.Kind.NAME, "deploy"),
                LinePart(LinePart.Kind.TEXT, " on "),
                LinePart(LinePart.Kind.MACHINE, "build"),
                LinePart(LinePart.Kind.TEXT, "!"),
            ),
            parted.parts,
            "a kind it doesn't know is text",
        )
        assertEquals(20, answer.reason(most = 20).characterCount())
        // No detail, and a detail that's only words: neither is read as a reveal, and neither breaks the line.
        var plain = answer.copy(request = answer.request.copy(detail = "please\nnow"))
        assertTrue(RevealDetail.parse(plain.request.detail) == null && !plain.reason().contains("\n"))
        plain = plain.copy(request = plain.request.copy(holdMs = 0))
        assertEquals("This once", plain.request.holds)
        // Who asks, in the control plane's words where it sends them (sc-11074), for the screen's Asked by. The prompt is
        // the line alone, which names who asks in the same words (copy deck).
        val named = readJson(json.replace(""""line":""", """"askedBy": "The machine build", "line":""")) { ApprovalAnswer.fromJson(it) }
        assertEquals("The machine build", named.askedBy)
        assertEquals(answer.reason(), named.reason())
        // Asked by is said again only when the line doesn't already start with it.
        assertTrue(named.copy(line = "The machine build wants to run deploy.sh").askedByOpensLine)
        assertFalse(named.askedByOpensLine)
        assertFalse(answer.askedByOpensLine)
        assertNull(answer.askedBy, "a control plane that doesn't send it: the policy's name, as before")
        val row = readJson("""{"id": "ap_3", "line": "x", "from": "-@b", "askedBy": "The machine b", "verb": "close", "to": "s@c"}""") { ListedApproval.fromJson(it) }
        assertEquals("The machine b", row.askedBy)
    }

    @Test
    fun aKeysFingerprintIsThirtyTwoDigitsInFours() {
        assertEquals("0304 abab abab abab abab abab abab abab", ApproverBytes.fingerprint(byteArrayOf(4, 9, 9), sha256 = ::counted))
    }

    @Test
    fun aDecisionSomeoneElseMadeFirstIsNotAnError() = runTest {
        val signature = ApproverSignature(key = "k", signature = ByteArray(0))
        assertEquals(Decided.ANSWERED_ELSEWHERE, Client(Scripted { 404 to "{}" }).decide("ap_1", approve = true, signature))
        assertEquals(Decided.DONE, Client(Scripted { 200 to "{}" }).decide("ap_1", approve = true, signature))
        apiError { Client(Scripted { 403 to """{"error":"bad signature"}""" }).decide("ap_1", approve = true, signature) }
    }
}
