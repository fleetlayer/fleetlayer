package ai.fleetlayer.mobile.core

import kotlin.test.Test
import kotlin.test.assertContentEquals
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith
import kotlin.test.assertNull

/**
 * The vector `fleetlayer_plane::envelope::tests::vector` pins on the Rust side and `EnvelopeVector` in the Swift core.
 * Change them together.
 */
class EnvelopeTests {
    private val a = PlaneRootAdmin("gr2q7gf5lh6pzfdn", PlaneRootAlg.EdDSA, "iojj3XQJ8ZX9UtstPLpdcspnCb8dlBIb83SIAbQPb1w")
    private val epoch = "bfb811e3c8e34b1aa18e847268f02d2bf76194b0591ef5133573b7c16fa9b0bc"
    private val to = listOf("2222333344445555", "aaaabbbbccccdddd")

    @Test
    fun epochSignedBytesAndBindingMatchRusts() {
        assertEquals(epoch, Envelopes.epoch(listOf("aaaabbbbccccdddd", "2222333344445555")))
        val bytes = Envelopes.signedBytes("summary", "fs_abc", a, 3, 1_765_000_000, epoch, to, "hello".encodeToByteArray())
        assertEquals(
            "666c6565746c6179657220656e76656c6f70652076310a6b696e6420373a73756d6d6172790a7375626a65637420363a66735f6162630a66726f6d2036363a67723271376766356c6836707a66646e20456444534120696f6a6a3358514a385a583955747374504c70646373706e436238646c42496238335349416251506231770a73657120313a330a61742031303a313736353030303030300a65706f63682036343a626662383131653363386533346231616131386538343732363866303264326266373631393462303539316566353133333537336237633136666139623062630a746f20313a320a7265616465722031363a323232323333333334343434353535350a7265616465722031363a616161616262626263636363646464640a626f64792d7368613235362036343a326366323464626135666230613330653236653833623261633562396532396531623136316535633166613734323565373330343333363239333862393832340a",
            PlaneRoot.hex(bytes),
        )
        assertEquals(
            "666c6565746c61796572207365616c206b65792076310a726f6f742032393a66725f6b7863716a686c336c756336787a74726b6a79756632687675680a7369676e65722036363a67723271376766356c6836707a66646e20456444534120696f6a6a3358514a385a583955747374504c70646373706e436238646c42496238335349416251506231770a726563697069656e742031343a616765317071316578616d706c650a61742031303a313736353030303030300a",
            PlaneRoot.hex(Envelopes.bindingBytes("fr_kxcqjhl3luc6xztrkjyuf2hvuh", a, "age1pq1example", 1_765_000_000)),
        )
    }

    @Test
    fun theOpenersChecksRefuseARelabelledOrMisdirectedEnvelope() {
        val env = SealedEnvelope(1, "age-pq/1", "summary", a.kid, epoch, to, "")
        val inside = EnvelopeInside("summary", "fs_abc", a, 3, 1_765_000_000, epoch, to, "aGVsbG8", "c2ln")
        val trust: (String) -> PlaneRootAdmin? = { if (it == a.kid) a else null }
        val good: (PlaneRootAdmin, ByteArray, ByteArray) -> Boolean = { who, bytes, sig ->
            who == a && bytes.decodeToString().startsWith("fleetlayer envelope v1\n") && sig.decodeToString() == "sig"
        }
        val expect = "summary" to "fs_abc"
        assertContentEquals("hello".encodeToByteArray(), Envelopes.check(env, inside, to[1], trust, expect, good))
        fun refused(why: OpenError, block: () -> Unit) = assertEquals(why, assertFailsWith<EnvelopeProblem> { block() }.why)
        refused(OpenError.Signature) { Envelopes.check(env, inside, to[1], trust, expect) { _, _, _ -> false } }
        val zeros = "0".repeat(64)
        refused(OpenError.Relabelled) { Envelopes.check(env.copy(epoch = zeros), inside.copy(epoch = zeros), to[1], trust, expect, good) }
        refused(OpenError.NotAReader) { Envelopes.check(env, inside, "zzzz", trust, expect, good) }
        refused(OpenError.Relabelled) { Envelopes.check(env.copy(kind = "hook.body"), inside, to[1], trust, "hook.body" to "fs_abc", good) }
        refused(OpenError.WrongSubject) { Envelopes.check(env, inside, to[1], trust, "summary" to "fs_other", good) }
        refused(OpenError.Untrusted) { Envelopes.check(env, inside, to[1], { null }, expect, good) }
        refused(OpenError.Version) { Envelopes.check(env.copy(suite = "x"), inside, to[1], trust, expect, good) }
    }

    @Test
    fun armorIsTheBeginAndEndLinesAroundBase64In64Columns() {
        val bytes = ByteArray(100) { it.toByte() }
        val b64 = java.util.Base64.getEncoder().encodeToString(bytes)
        val armored = "-----BEGIN AGE ENCRYPTED FILE-----\n${b64.chunked(64).joinToString("\n")}\n-----END AGE ENCRYPTED FILE-----\n"
        assertContentEquals(bytes, Envelopes.dearmor(armored))
        assertContentEquals(bytes, Envelopes.dearmor(armored.replace("\n", "\r\n")))
        assertNull(Envelopes.dearmor(armored.replace("BEGIN AGE", "BEGIN PGP")))
        assertNull(Envelopes.dearmor("-----BEGIN AGE ENCRYPTED FILE-----\n${b64.chunked(50).joinToString("\n")}\n-----END AGE ENCRYPTED FILE-----"))
        assertNull(Envelopes.dearmor(armored.replace(b64.take(4), "!!!!")))
        assertNull(Envelopes.dearmor("hello"))
    }

    @Test
    fun anEnvelopesJsonIsReadOrRefused() {
        val json = kotlinx.serialization.json.Json.parseToJsonElement(
            """{"v":1,"suite":"age-pq/1","kind":"summary","from":"k","epoch":"e","to":["a","b"],"sealed":"x"}""",
        )
        assertEquals(SealedEnvelope(1, "age-pq/1", "summary", "k", "e", listOf("a", "b"), "x"), SealedEnvelope.fromJson(json))
        assertNull(SealedEnvelope.fromJson(kotlinx.serialization.json.Json.parseToJsonElement("""{"v":1}""")))
        assertNull(SealedEnvelope.fromJson(kotlinx.serialization.json.JsonPrimitive("Sealed")))
    }
}
