package ai.fleetlayer.mobile.core

import java.security.KeyPairGenerator
import java.security.Signature
import java.security.interfaces.ECPublicKey
import java.security.spec.ECGenParameterSpec
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith
import kotlin.test.assertFalse
import kotlin.test.assertTrue

/**
 * The plane root's rules, the same as `fleetlayer_plane::root`'s tests, and its shared vector: the bytes, hashes and IDs
 * the Rust side and the Swift core pin (crates/fleetlayer-plane/src/root.rs, PlaneRootTests.swift). Change them together.
 */
class PlaneRootTests {
    private val crypto = BouncyCastlePlaneRootCrypto
    private val plane = "fp_abcdefghijklmnopqrstuvwxyz"
    private val now = 1_765_000_000L

    private fun seed(n: Int) = ByteArray(32) { n.toByte() }
    private fun ed(n: Int) = PlaneRootAdmin.of(PlaneRootAlg.EdDSA, crypto.ed25519Public(seed(n)))
    private fun signEd(d: PlaneRootDraft, n: Int) = d.signed(crypto.ed25519Sign(seed(n), d.bytes))

    private fun started(): Pair<List<PlaneRootVersion>, PlaneRootState> {
        val v1 = signEd(PlaneRoot.first(plane, ed(1), crypto.ed25519Public(seed(9)), now), 1)
        return listOf(v1) to PlaneRoot.check(null, v1, now, crypto)
    }

    private fun nextByAdmin(s: PlaneRootState, signer: String, admins: List<PlaneRootAdmin>, at: Long) = PlaneRootDraft(
        plane = s.plane, version = s.version + 1, prev = s.hash, at = at, recovery = s.recovery, admins = admins, by = PlaneRootBy.Admin(signer),
    )

    /** A P-256 key as a phone's Secure Enclave key signs: ECDSA over SHA-256, ASN.1 DER. */
    private class P256 {
        val pair = KeyPairGenerator.getInstance("EC").apply { initialize(ECGenParameterSpec("secp256r1")) }.generateKeyPair()
        val public: ByteArray = (pair.public as ECPublicKey).w.let { w ->
            fun fixed(b: java.math.BigInteger) = b.toByteArray().let { if (it.size > 32) it.copyOfRange(it.size - 32, it.size) else ByteArray(32 - it.size) + it }
            byteArrayOf(4) + fixed(w.affineX) + fixed(w.affineY)
        }
        fun sign(bytes: ByteArray): ByteArray = Signature.getInstance("SHA256withECDSA").run { initSign(pair.private); update(bytes); sign() }
    }

    @Test
    fun theSharedVectorHolds() {
        val (chain, s) = started()
        assertEquals("0100879a1483f46ce5d7a2a80d1647522bd92ff8ecb22f96e04ac24a0ac46455", s.hash)
        assertEquals("fr_kxcqjhl3luc6xztrkjyuf2hvuh", s.root)
        assertEquals("dbc298251c51321b7266e78d1c151c2b62aff8cb95b293096d3463018544face", s.recovery)
        val a = ed(1)
        assertEquals("gr2q7gf5lh6pzfdn" to "iojj3XQJ8ZX9UtstPLpdcspnCb8dlBIb83SIAbQPb1w", a.kid to a.key)
        val es = byteArrayOf(4) + ByteArray(64) { (it * 7 + 1).toByte() }
        val b = PlaneRootAdmin(PlaneRoot.kid(es), PlaneRootAlg.ES256, PlaneRoot.base64url(es))
        assertEquals("wcpglst7mhjkj7um", b.kid)
        val d = nextByAdmin(s, a.kid, listOf(a, b), now + 60)
        val expected = "fleetlayer plane root v1\nplane 29:$plane\nversion 1:2\nprev 64:${s.hash}\nat 10:1765000060\n" +
            "recovery 64:${s.recovery}\nadmins 1:2\nadmin ${16 + 7 + a.key.length}:${a.kid} EdDSA ${a.key}\n" +
            "admin ${16 + 7 + b.key.length}:${b.kid} ES256 ${b.key}\nby 22:admin ${a.kid}\n"
        assertEquals(expected, d.bytes.decodeToString())
        assertEquals("ee09a3ff8bcf3cedc98bb3f8590d4686028a44691dc7de37c1e43d43be1f8220", PlaneRoot.hash(d.bytes))
        assertEquals("FLR1-FIVCU-KRKFI-VCUKR-KFIVC-UKRKF-IVCUK-RKFIV-CUKRK-FIVCU-KRKFI-VBDUA", PlaneRoot.recoveryCode(seed(42)))
        assertEquals(1, chain.size)
    }

    @Test
    fun versionOneMustBeSignedByADeviceItLists() {
        val d = PlaneRoot.first(plane, ed(1), crypto.ed25519Public(seed(9)), now)
        assertFailsWith<PlaneRootProblem> { PlaneRoot.check(null, signEd(d, 2), now, crypto) }
        assertFailsWith<PlaneRootProblem> { PlaneRoot.check(null, signEd(d.copy(by = PlaneRootBy.Admin(ed(2).kid)), 2), now, crypto) }
        assertFailsWith<PlaneRootProblem>("dated in the future") { PlaneRoot.check(null, signEd(d.copy(at = now + 301), 1), now, crypto) }
    }

    @Test
    fun aPhonesP256KeyAddsADeviceButCantTouchTheRecoveryKey() {
        val (chain, s) = started()
        val phone = P256()
        val admin = PlaneRootAdmin.of(PlaneRootAlg.ES256, phone.public)
        val v2 = signEd(nextByAdmin(s, ed(1).kid, listOf(ed(1), admin), now + 1), 1)
        val s2 = PlaneRoot.check(s, v2, now + 1, crypto)
        // The phone, now an admin, removes the first device with an ES256 signature.
        val d3 = nextByAdmin(s2, admin.kid, listOf(admin), now + 2)
        val s3 = PlaneRoot.check(s2, d3.signed(phone.sign(d3.bytes)), now + 2, crypto)
        assertEquals(listOf(admin), s3.admins)
        assertEquals(s3, PlaneRoot.replay(chain + v2 + d3.signed(phone.sign(d3.bytes)), s.root, now + 2, crypto))
        // An admin changing the recovery key is refused; so is one who isn't an admin any more.
        val sneaky = d3.copy(version = 4, prev = s3.hash, recovery = "0".repeat(64))
        assertFailsWith<PlaneRootProblem> { PlaneRoot.check(s3, sneaky.signed(phone.sign(sneaky.bytes)), now + 2, crypto) }
        val gone = nextByAdmin(s3, ed(1).kid, listOf(ed(1)), now + 3)
        assertFailsWith<PlaneRootProblem> { PlaneRoot.check(s3, signEd(gone, 1), now + 3, crypto) }
    }

    @Test
    fun theRecoveryKeyReplacesEveryAdminAndItself() {
        val (_, s) = started()
        val d = PlaneRoot.nextByRecovery(s, crypto.ed25519Public(seed(9)), listOf(ed(3)), crypto.ed25519Public(seed(10)), now + 5)
        val s2 = PlaneRoot.check(s, signEd(d, 9), now + 5, crypto)
        assertTrue(s2.recovered)
        assertEquals(listOf(ed(3)), s2.admins)
        // A spent kit is refused, and so is a recovery that keeps the recovery key.
        val again = PlaneRoot.nextByRecovery(s2, crypto.ed25519Public(seed(9)), listOf(ed(4)), crypto.ed25519Public(seed(11)), now + 6)
        assertFailsWith<PlaneRootProblem> { PlaneRoot.check(s2, signEd(again, 9), now + 6, crypto) }
        val same = PlaneRoot.nextByRecovery(s, crypto.ed25519Public(seed(9)), listOf(ed(3)), crypto.ed25519Public(seed(9)), now + 5)
        assertFailsWith<PlaneRootProblem> { PlaneRoot.check(s, signEd(same, 9), now + 5, crypto) }
    }

    @Test
    fun aVersionMustFollowTheOneBeforeAndCoverEveryField() {
        val (_, s) = started()
        val good = nextByAdmin(s, ed(1).kid, listOf(ed(1), ed(2)), now + 1)
        for (bad in listOf(good.copy(version = 3), good.copy(prev = "0".repeat(64)), good.copy(at = now - 1), good.copy(plane = "fp_bbcdefghijklmnopqrstuvwxyz"))) {
            assertFailsWith<PlaneRootProblem> { PlaneRoot.check(s, signEd(bad, 1), now + 1, crypto) }
        }
        // A signature over one version doesn't cover another with a field changed.
        val signed = signEd(good, 1)
        assertFailsWith<PlaneRootProblem> { PlaneRoot.check(s, signed.copy(draft = good.copy(admins = listOf(ed(1), ed(3)))), now + 1, crypto) }
    }

    @Test
    fun adminsAreChecked() {
        val (_, s) = started()
        val offCurve = byteArrayOf(4) + ByteArray(64) { (it * 7 + 1).toByte() }
        val bad = PlaneRootAdmin(PlaneRoot.kid(offCurve), PlaneRootAlg.ES256, PlaneRoot.base64url(offCurve))
        assertFalse(crypto.p256OnCurve(offCurve))
        assertTrue(crypto.p256OnCurve(P256().public))
        assertFailsWith<PlaneRootProblem>("a point off the curve") { PlaneRoot.check(s, signEd(nextByAdmin(s, ed(1).kid, listOf(ed(1), bad), now), 1), now, crypto) }
        val wrongKid = ed(2).copy(kid = ed(3).kid)
        assertFailsWith<PlaneRootProblem> { PlaneRoot.check(s, signEd(nextByAdmin(s, ed(1).kid, listOf(ed(1), wrongKid), now), 1), now, crypto) }
        assertFailsWith<PlaneRootProblem> { PlaneRoot.check(s, signEd(nextByAdmin(s, ed(1).kid, listOf(ed(1), ed(1)), now), 1), now, crypto) }
        assertFailsWith<PlaneRootProblem> { PlaneRoot.check(s, signEd(nextByAdmin(s, ed(1).kid, (1..17).map { ed(it) }, now), 1), now, crypto) }
    }

    @Test
    fun aPinCatchesAnotherRootARollbackAndAFork() {
        val (chain, s) = started()
        val v2 = signEd(nextByAdmin(s, ed(1).kid, listOf(ed(1), ed(2)), now + 1), 1)
        val s2 = PlaneRoot.check(s, v2, now + 1, crypto)
        val pin = PlaneRootPin.of(s2, ed(1).kid)
        PlaneRoot.checkPin(pin, chain + v2, s2)
        PlaneRoot.checkPin(null, chain, s)
        assertFailsWith<PlaneRootProblem>("rolled back") { PlaneRoot.checkPin(pin, chain, s) }
        val fork = signEd(nextByAdmin(s, ed(1).kid, listOf(ed(1), ed(3)), now + 1), 1)
        assertFailsWith<PlaneRootProblem>("forked") { PlaneRoot.checkPin(pin, chain + fork, PlaneRoot.check(s, fork, now + 1, crypto)) }
        val other = signEd(PlaneRoot.first(plane, ed(5), crypto.ed25519Public(seed(9)), now), 5)
        assertFailsWith<PlaneRootProblem>("another root") { PlaneRoot.checkPin(pin, listOf(other), PlaneRoot.check(null, other, now, crypto)) }
        assertEquals(pin, PlaneRootPin.fromJson(pin.toJson()))
    }

    @Test
    fun recoveryCodesRoundTripAndCatchTypos() {
        val code = PlaneRoot.recoveryCode(seed(42))
        assertTrue(PlaneRoot.parseRecoveryCode(code.lowercase().replace("-", " ")).contentEquals(seed(42)))
        assertFailsWith<PlaneRootProblem> { PlaneRoot.parseRecoveryCode(code.replaceRange(6, 7, if (code[6] == 'A') "B" else "A")) }
        assertFailsWith<PlaneRootProblem> { PlaneRoot.parseRecoveryCode(code.dropLast(5)) }
        assertFailsWith<PlaneRootProblem> { PlaneRoot.parseRecoveryCode("XYZ1-" + code.drop(5)) }
    }

    @Test
    fun versionsRoundTripThroughJsonAndUnknownFieldsAreRefused() {
        val (chain, _) = started()
        val text = chain[0].toJson().toString()
        assertEquals(chain[0], readJson(text) { PlaneRootVersion.fromJson(it) })
        assertFailsWith<JsonShapeException> { readJson(text.replace("\"sig\"", "\"extra\":1,\"sig\"")) { PlaneRootVersion.fromJson(it) } }
        assertFailsWith<JsonShapeException> { readJson(text.replace("\"kid\":", "\"name\":\"x\",\"kid\":")) { PlaneRootVersion.fromJson(it) } }
    }
}
