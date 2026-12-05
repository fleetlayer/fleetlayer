import Foundation
import Testing

@testable import FleetlayerCore

/// SHA-256 (FIPS 180-4) for the tests, since Foundation on Linux has none; the apps pass the platform's.
func sha256(_ data: Data) -> Data {
    let k: [UInt32] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98, 0x12835b01,
        0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc,
        0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147,
        0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116, 0x1e376c08,
        0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208,
        0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ]
    var h: [UInt32] = [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19]
    var msg = [UInt8](data)
    let bitLength = UInt64(msg.count) * 8
    msg.append(0x80)
    while msg.count % 64 != 56 { msg.append(0) }
    for i in (0..<8).reversed() { msg.append(UInt8((bitLength >> (UInt64(i) * 8)) & 0xff)) }
    func rotr(_ x: UInt32, _ n: UInt32) -> UInt32 { (x >> n) | (x << (32 - n)) }
    for chunk in stride(from: 0, to: msg.count, by: 64) {
        var w = [UInt32](repeating: 0, count: 64)
        for i in 0..<16 {
            w[i] = (0..<4).reduce(UInt32(0)) { ($0 << 8) | UInt32(msg[chunk + i * 4 + $1]) }
        }
        for i in 16..<64 {
            let s0 = rotr(w[i - 15], 7) ^ rotr(w[i - 15], 18) ^ (w[i - 15] >> 3)
            let s1 = rotr(w[i - 2], 17) ^ rotr(w[i - 2], 19) ^ (w[i - 2] >> 10)
            w[i] = w[i - 16] &+ s0 &+ w[i - 7] &+ s1
        }
        var (a, b, c, d, e, f, g, hh) = (h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7])
        for i in 0..<64 {
            let t1 = hh &+ (rotr(e, 6) ^ rotr(e, 11) ^ rotr(e, 25)) &+ ((e & f) ^ (~e & g)) &+ k[i] &+ w[i]
            let t2 = (rotr(a, 2) ^ rotr(a, 13) ^ rotr(a, 22)) &+ ((a & b) ^ (a & c) ^ (b & c))
            (hh, g, f, e, d, c, b, a) = (g, f, e, d &+ t1, c, b, a, t1 &+ t2)
        }
        for (i, v) in [a, b, c, d, e, f, g, hh].enumerated() { h[i] = h[i] &+ v }
    }
    return Data(h.flatMap { v in (0..<4).reversed().map { UInt8((v >> (UInt32($0) * 8)) & 0xff) } })
}

private func unhex(_ s: String) -> Data {
    var out = Data()
    var i = s.startIndex
    while i < s.endIndex {
        let j = s.index(i, offsetBy: 2)
        out.append(UInt8(s[i..<j], radix: 16)!)
        i = j
    }
    return out
}

private func unb64url(_ s: String) -> Data {
    var t = s.replacingOccurrences(of: "-", with: "+").replacingOccurrences(of: "_", with: "/")
    while t.count % 4 != 0 { t += "=" }
    return Data(base64Encoded: t)!
}

/// The test vector `fleetlayer_plane::root::tests` pins on the Rust side. Change both together.
@Suite struct PlaneRootVector {
    let v1Hex =
        "666c6565746c6179657220706c616e6520726f6f742076310a706c616e652032393a66705f6162636465666768696a6b6c6d6e6f707172737475767778797a0a76657273696f6e20313a310a7072657620313a2d0a61742031303a313736353030303030300a7265636f766572792036343a646263323938323531633531333231623732363665373864316331353163326236326166663863623935623239333039366433343633303138353434666163650a61646d696e7320313a310a61646d696e2036363a67723271376766356c6836707a66646e20456444534120696f6a6a3358514a385a583955747374504c70646373706e436238646c42496238335349416251506231770a62792032323a61646d696e2067723271376766356c6836707a66646e0a"
    let plane = "fp_abcdefghijklmnopqrstuvwxyz"
    let a = PlaneRootAdmin(kid: "gr2q7gf5lh6pzfdn", alg: .EdDSA, key: "iojj3XQJ8ZX9UtstPLpdcspnCb8dlBIb83SIAbQPb1w")
    let recovery = "dbc298251c51321b7266e78d1c151c2b62aff8cb95b293096d3463018544face"

    @Test func sha256IsRight() {
        #expect(PlaneRoot.hex(sha256(Data("abc".utf8))) == "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
        #expect(PlaneRoot.hex(sha256(Data())) == "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855")
    }

    @Test func versionOneHasTheSameBytesHashAndRootID() {
        let draft = PlaneRootDraft(plane: plane, version: 1, prev: nil, at: 1_765_000_000, recovery: recovery, admins: [a], by: .admin(kid: a.kid))
        #expect(PlaneRoot.hex(draft.bytes) == v1Hex)
        #expect(PlaneRoot.hash(draft.bytes, sha256: sha256) == "0100879a1483f46ce5d7a2a80d1647522bd92ff8ecb22f96e04ac24a0ac46455")
        #expect(PlaneRoot.rootID(first: draft.bytes, sha256: sha256) == "fr_kxcqjhl3luc6xztrkjyuf2hvuh")
        #expect(PlaneRoot.kid(unb64url(a.key), sha256: sha256) == a.kid)
        #expect(PlaneRootAdmin(alg: .EdDSA, publicKey: unb64url(a.key), sha256: sha256) == a)
    }

    @Test func versionTwoAddsAPhoneKey() {
        // The P-256 point the Rust test makes: 0x04, then n * 7 + 1 for n in 0..<64.
        let point = Data([4] + (0..<64).map { UInt8(truncatingIfNeeded: $0 * 7 + 1) })
        let b = PlaneRootAdmin(alg: .ES256, publicKey: point, sha256: sha256)
        #expect(b.kid == "wcpglst7mhjkj7um")
        let draft = PlaneRootDraft(
            plane: plane, version: 2, prev: "0100879a1483f46ce5d7a2a80d1647522bd92ff8ecb22f96e04ac24a0ac46455", at: 1_765_000_060,
            recovery: recovery, admins: [a, b], by: .admin(kid: a.kid))
        let text = String(decoding: draft.bytes, as: UTF8.self)
        #expect(text.hasPrefix("fleetlayer plane root v1\nplane 29:fp_abcdefghijklmnopqrstuvwxyz\nversion 1:2\nprev 64:0100879a"))
        #expect(text.hasSuffix("by 22:admin gr2q7gf5lh6pzfdn\n"))
        #expect(PlaneRoot.hash(draft.bytes, sha256: sha256) == "ee09a3ff8bcf3cedc98bb3f8590d4686028a44691dc7de37c1e43d43be1f8220")
    }

    @Test func aVersionRoundTripsThroughTheServersJSON() throws {
        let json = #"{"plane":"fp_abcdefghijklmnopqrstuvwxyz","version":1,"at":1765000000,"recovery":"\#(recovery)","admins":[{"kid":"gr2q7gf5lh6pzfdn","alg":"EdDSA","key":"iojj3XQJ8ZX9UtstPLpdcspnCb8dlBIb83SIAbQPb1w"}],"by":{"kind":"admin","kid":"gr2q7gf5lh6pzfdn"},"sig":"c2ln"}"#
        let v = try JSONDecoder().decode(PlaneRootVersion.self, from: Data(json.utf8))
        #expect(PlaneRoot.hex(v.draft.bytes) == v1Hex)
        #expect(v.draft.prev == nil && v.sig == "c2ln")
        let again = try JSONDecoder().decode(PlaneRootVersion.self, from: try JSONEncoder().encode(v))
        #expect(again == v)
    }

    @Test func recoveryCodesMatchRustsAndCatchTypos() throws {
        let seed = Data(repeating: 42, count: 32)
        let code = PlaneRoot.recoveryCode(seed: seed, sha256: sha256)
        #expect(code == "FLR1-FIVCU-KRKFI-VCUKR-KFIVC-UKRKF-IVCUK-RKFIV-CUKRK-FIVCU-KRKFI-VBDUA")
        #expect(try PlaneRoot.parseRecoveryCode(code.lowercased().replacingOccurrences(of: "-", with: " "), sha256: sha256) == seed)
        #expect(throws: PlaneRoot.CodeError.check) {
            try PlaneRoot.parseRecoveryCode(code.replacingOccurrences(of: "FIVCU-KRKFI-VCUKR", with: "FIVCU-KRKFI-VCUKS"), sha256: sha256)
        }
        #expect(throws: PlaneRoot.CodeError.prefix) { try PlaneRoot.parseRecoveryCode("hello", sha256: sha256) }
        #expect(throws: PlaneRoot.CodeError.length) { try PlaneRoot.parseRecoveryCode("FLR1-AAAAA", sha256: sha256) }
    }
}

/// The vector `fleetlayer_plane::envelope::tests::vector` pins on the Rust side. Change both together.
@Suite struct EnvelopeVector {
    let a = PlaneRootAdmin(kid: "gr2q7gf5lh6pzfdn", alg: .EdDSA, key: "iojj3XQJ8ZX9UtstPLpdcspnCb8dlBIb83SIAbQPb1w")
    let epoch = "bfb811e3c8e34b1aa18e847268f02d2bf76194b0591ef5133573b7c16fa9b0bc"
    let to = ["2222333344445555", "aaaabbbbccccdddd"]

    @Test func epochSignedBytesAndBindingMatchRusts() {
        #expect(Envelopes.epoch(["aaaabbbbccccdddd", "2222333344445555"], sha256: sha256) == epoch)
        let bytes = Envelopes.signedBytes(
            kind: "summary", subject: "fs_abc", from: a, seq: 3, at: 1_765_000_000, epoch: epoch, to: to, body: Data("hello".utf8),
            sha256: sha256)
        #expect(PlaneRoot.hex(bytes) == "666c6565746c6179657220656e76656c6f70652076310a6b696e6420373a73756d6d6172790a7375626a65637420363a66735f6162630a66726f6d2036363a67723271376766356c6836707a66646e20456444534120696f6a6a3358514a385a583955747374504c70646373706e436238646c42496238335349416251506231770a73657120313a330a61742031303a313736353030303030300a65706f63682036343a626662383131653363386533346231616131386538343732363866303264326266373631393462303539316566353133333537336237633136666139623062630a746f20313a320a7265616465722031363a323232323333333334343434353535350a7265616465722031363a616161616262626263636363646464640a626f64792d7368613235362036343a326366323464626135666230613330653236653833623261633562396532396531623136316535633166613734323565373330343333363239333862393832340a")
        #expect(PlaneRoot.hex(Envelopes.bindingBytes(root: "fr_kxcqjhl3luc6xztrkjyuf2hvuh", signer: a, recipient: "age1pq1example", at: 1_765_000_000)) == "666c6565746c61796572207365616c206b65792076310a726f6f742032393a66725f6b7863716a686c336c756336787a74726b6a79756632687675680a7369676e65722036363a67723271376766356c6836707a66646e20456444534120696f6a6a3358514a385a583955747374504c70646373706e436238646c42496238335349416251506231770a726563697069656e742031343a616765317071316578616d706c650a61742031303a313736353030303030300a")
    }

    @Test func theOpenersChecksRefuseARelabelledOrMisdirectedEnvelope() throws {
        let env = SealedEnvelope(v: 1, suite: "age-pq/1", kind: "summary", from: a.kid, epoch: epoch, to: to, sealed: "")
        let inside = EnvelopeInside(
            kind: "summary", subject: "fs_abc", from: a, seq: 3, at: 1_765_000_000, epoch: epoch, to: to, body: "aGVsbG8", sig: "c2ln")
        let trust: (String) -> PlaneRootAdmin? = { $0 == a.kid ? a : nil }
        // The verifier is handed the signer, the bytes the vector pins and the signature.
        let good: (PlaneRootAdmin, Data, Data) -> Bool = { who, bytes, sig in
            who == a && bytes.starts(with: Data("fleetlayer envelope v1\n".utf8)) && sig == Data("sig".utf8)
        }
        let body = try Envelopes.check(
            env, inside: inside, me: to[1], trusted: trust, expect: ("summary", "fs_abc"), sha256: sha256, verify: good)
        #expect(body == Data("hello".utf8))
        #expect(throws: Envelopes.OpenError.signature) {
            try Envelopes.check(
                env, inside: inside, me: to[1], trusted: trust, expect: ("summary", "fs_abc"), sha256: sha256, verify: { _, _, _ in false })
        }
        // An epoch that isn't the readers' hash, even if outside and inside agree.
        var wrongEpoch = (env, inside)
        wrongEpoch.0.epoch = String(repeating: "0", count: 64)
        wrongEpoch.1.epoch = wrongEpoch.0.epoch
        #expect(throws: Envelopes.OpenError.relabelled) {
            try Envelopes.check(
                wrongEpoch.0, inside: wrongEpoch.1, me: to[1], trusted: trust, expect: ("summary", "fs_abc"), sha256: sha256, verify: good)
        }
        #expect(throws: Envelopes.OpenError.notAReader) {
            try Envelopes.check(env, inside: inside, me: "zzzz", trusted: trust, expect: ("summary", "fs_abc"), sha256: sha256, verify: good)
        }
        var relabelled = env
        relabelled.kind = "hook.body"
        #expect(throws: Envelopes.OpenError.relabelled) {
            try Envelopes.check(relabelled, inside: inside, me: to[1], trusted: trust, expect: ("hook.body", "fs_abc"), sha256: sha256, verify: good)
        }
        #expect(throws: Envelopes.OpenError.wrongSubject) {
            try Envelopes.check(env, inside: inside, me: to[1], trusted: trust, expect: ("summary", "fs_other"), sha256: sha256, verify: good)
        }
        #expect(throws: Envelopes.OpenError.untrusted) {
            try Envelopes.check(env, inside: inside, me: to[1], trusted: { _ in nil }, expect: ("summary", "fs_abc"), sha256: sha256, verify: good)
        }
    }
}
