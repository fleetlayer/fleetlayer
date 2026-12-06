package ai.fleetlayer.mobile.push

import java.util.Base64
import kotlin.test.Test
import kotlin.test.assertContentEquals
import kotlin.test.assertEquals
import kotlin.test.assertNull

/** Against age 1.3's own `age-keygen -pq` and `age -r`: a test key, made for this test and nothing else. */
class AgePqTests {
    private val identity = IDENTITY
    private val recipient = "age1pq1us6q4wlz0m4sh590xeyg97kg5lfkmd52vj7sv5t48q4nl6zukm4hdwl2hya20q8j2yvw0vqns3n5zeahk2dx8jnjw2exqd3jgg2nzgwqk2lxganre9nnwkcngwpxk3ek0v9xqfpczqx34sys99rrtd3c0zsyzgqf2z0ldg65p7r2j22uhhcsffpjglp9wdekp4stylg5dlfvsvqp7w32y4p8va72flh3p3yckpsdk6hlcjzfp2zk4vxtgclpvdy52waz9dtmgcpm8v394l5szffyxrq8kcu00dpeze0xx58vzfx3rdu0r7m2y0q2zuh43l3jhdhl8gpf2wd80gypwlwve3ufwu05uzlxve9wdddxurzpnv40eg5mpzp6q2tngamntw0rezp0xshp8jx94d9qjjcsnffkc3hf3y2p8ss493usrljkweav2f0sp00jxya3qcsdpdazs5e6v39wv6xkdzmkteg53aftyyvgnhjj2wcqc5hllxcpsmm8tkvjpc7c025lh9jyfjk8jvck7nefzu8xy3mwmzjx4arvc7e6mvwy4pxge0a7qx6qkvpccgg2hfmfp0zyvlcmczjswv6maqzp5x3mxlskdtth6gpstjwdhuecjev2s32xett42pz8lpx0x5u4v3pv00wa2dfejrz29zky75f95xy4skp93pj8c2uztg4k5rs4tmnrca75wcaacynf3usul9nt26r4578dh8aphsdvus55u2z8g5z8sqjsjv9l26ewqyrd33vvzypjnjrknqehqklgnhxdly44v3q59yh3xa7cufthmfq3dfcg8e56532w82fttjzz3s64cge64m969g9ft97652muy6yk3t49ylyjh9ndg0x3s6vdnkzuatg5nk79fh3s3wazpfltcft6rp5tm66fjaq2ntxflwym7cqustgee4zvedttgps8yjndq7zz9q2hmf7qn9f0jklks49709v55z5pug42t64mvst6je9pjsz89ypna5ezcr9uv097rpmwkaaxxnsre5khp2pad3rjx7t73yagjdyqyncer08j2dxsd8qf4vdznk7p9ne9whax4n62ww8gc5mva5gsz0zrg5pc2kdgpxy8j5u8ygyretpe3atdvcle648h775td8dynwkzkrdkjdd323854ve9z34gsex8rn8zff7mjeucz5tl8gugyphkpxkt30hclqzt23gsqlm6zegsv37pcm8ggqx65xv3tlnncvp8200ur8tprp8253awqu4g5zds8yvggq9r759xfyztq8j5c09u0tdu0fp572vtwsuye7zfduu23cwtxs7lhxej2pfwqzw8r9czkhmhxn5ek6m8j6c3z0ygclsmg06gw8uwk9ler4plf6rpmpw3elt74vlsnqefpxa0cjsh8rz509y79wwtx8y06jnnlcs4y0ych3fgyvl058rx3y5ww5rpmus5nzp3dts7m3yepqu7tvdu7kvqc3xyvv7yyvpuny9lkne6nylsnwaq9rjneds7z6rd8wsxky4kexr23rryk9duq7d2gg65anwznr6t2mt4qjxj3pzs6433jhs3zteyhd99gskwjzghl256cg7pft558j27j3qcjkq8surpyzhy33e2s9x2wyr5369sr7zv8hv5nmhrccec0v8njj7xlqydq3gthnss8phxk7pqa9e5fr3th0dk2l9e9g6zuwpyvd5355emgzn6wlejv072dfcjc4z5s84qnxkvvfms53603nr90usfcku679sjwnhpcl6scw6c82e3m53u3w3p84tj2jzk6wtyrvgeg8434754cjq8rntww7aksk5pw7eux8lweva52n0cpeqrt22hnjp3rn0z770uh0gwz3szngy76crchgfjdk07hj5phw4rwcedwekz37ghvwgf67mnd8aktyq6tv9dp78a"
    private val sealed = Base64.getDecoder().decode(
        "YWdlLWVuY3J5cHRpb24ub3JnL3YxCi0+IG1sa2VtNzY4eDI1NTE5IEs4a0JySVBFOVpVKzhqejQ1S2FXVkhLelNRaFBpaS8wTkZVb2ZZb2xJSnV5YVBLbUFsMkZlS3FMeTF4NXVNWFl4V0YzYUdzY1B6ZGlmQVkrN3UvczNRYWNjYzRzaGhITFViVG91czFDWk9XeUFqN1EyOU1BSWExODZ4M1U2RjVlcGhnaG9GVDJHTDBubXM3c0M0QmV5QW9nQkEzV0VNOVQrK05JMDAxbUw0enhkd0hjbzdtLzVVUTFVM2JCM0k3d2dkaWZmOVdJTzE3ZHdzY0xpOC80dmFCS2dmcXUxMW11dW1RaGVLQ0ZWNXFwQW43SnFBOXlkcDhtYTlwUFIyMDRCL3RxSU9ZUDNoSXB3Qk5QWWllSGhIYzNKNHRqQjNBNnZmRTdCczVmVUgxR0Z2ditLNEFXMWduRkJEMGNjNE1ncEVvSG5VckpJTHNOZHpIUUF3YkxIcENrY2FyTEd2LzZLRlBqTGZYUllYSHNzVVVkQXQzQ2Q1ajlRSzh4WUVNYnVXMHNUZ09abkdWTXhTaThHcURzMEw4SnIwM0lBUGlzcjFHaWoyc0dZd0xPdkd3ZndGTnh0U3VOL0dzVlRyQnNOYTVHeVc3Q1VoZFFXNGxvRUFnU0ExWmQzNnJ1aUZad2t6YTRVU05pT1pSa3YzMkYrdlhLYjNlTVloMHdtNHcyQVhtMFd4MGRqZWorYmp0WnJWckU5Mmg0OUtLWDl1L044UmtmM2gxYXUrRGlHcDlBcHV4bmV4Q0wrRTFtSS9YYjd5YXh3Y0p5ZmEzR25rWGpPWkZyVE8vUDJRQzJLWS9oOTduM0R0ekk2anVzZUZTTkdrd1c1TURyTnRZanNMbFU2S3ljaTVSaXplUHgyOUNxNUhoZ1ZGK0hFeDV1aFpmTkxoc0VHREF4T3pyZHY0SmZuWTRMQTV6SmRwbnQxc2F2OVZTZkhvakNOakR3NEduUGNtb3AxZHdFd2tpOVRkWm9GZnJKUzlmc2V0LzIzZkZJZkREZkRDd0N4bTEvV0Q3QlpDYWJHMC9BRjhERDQ3L2I5ZFpJaGRJSldTZE0ybFNqU0gzcTd3UTA3Ri9QbnFZY0ZFRDBnT2tIRzJBNWw2eTl5ZWtFUndoZ1RBVEJDai9acXFXN2xVZC95THBJc2Rucmw4UmRVQzRmVjR2b0hUb3ZjQmRkeUpENW5FRTErY0IyU2xIeU14U0RvVXJPYXk0TkNndThsRTJ3ekwxdFlwa1h2bm9qTVhnYVE0clYzanIxYWpmR2ZCN3VPMWw5VGtSakxGYlNSUU9qWXNlVEFiTEJCTUQ4cVVDSmlpVFphQytEa1h5ZUZ6Zm91c3FwQWdiMFlIZ0prVlMyRW1pTzhNWWo3TXAwWWliblhSbWhjdk1vS01xUkZQWlN5ZklCaWl2UHNPTXJqS2tlUXNOUHlueFFINnZvcll5cTU1TWJyQ1EyRzFtcUtwbnNDc1B5ZEdlemRWQ2R4clh1cE9PSTljeFJjRmEvWHJ4WksrOXBnMXZFZ2xoeVlYMUhob3NBRWhpZytXK3UxdFpBWExlUXQxL1pNaEFRM3ZId29US2ZzbHYyN1pHMXRmQWllYW1namFrQUQwT0UxaTNsTlRKZVdNeFRpSnM4QjRoMXpvSTRQRWNCRzdZcHZ1aWgwOEhtMGhlQ1VhUVo4Z3ZIS1IwRGZheDBsZ1RsbDgzVnpJUVBFakpiZ3hWWUs1V1hPSDBvY3N3eFBxWktYSDU0aE9YOElaMXpuNVEvdnRUcWVBcWxqVTFyLzZZckRMWWZQKzZ2T0FHZW11MGU4MDZRaGxrNG5CYzU2N1ZWNUtTSWJmeHFHeWUrZTFyUHZwbG95WDFlTndtQ1N3TzByMWpkRXRpV25sbWJWWXB5cis1dlQrVW54bVVrZ0V3U0dQeXVOL1F0NUlRRDQyT0ZCSWRjSWQxY3JVUzhTcVZWeEd4WTRnNEtqUGpqZVRyeHRRTmJFNDdTbXpzM1JLMHRFQQpyckRYWjYvdzQ3eEY3N0VFMXpvSVZkRXdQTk04T0tlcmtabUtETnJoS2xrCi0tLSBzLzg4c0JKbG5GUWdvNGpGcUJYcnRRaC8zZHZYWkFjaDJOMW40NmpsSXh3Cp5ug8WwZwd0kjdaTJxijGEUIYIJ2VAOjAVyZVUdMsyeZwr0lZENZpace99dQopeYDKdPcYKzXJpcxG3Z/wrLHS8xOmcPfs+hJRE+tPQjdBTjeJWmqj6g8UGcjsxDfXo13t4tJ9+lCMwgLH+EU72Knbhqk8rGF4mHE2GYjnPggRLeGw35qHHtisYhqkMpAc7NT3E2vqvpNQJvh6B9XYD+1+Tv44C",
    )
    private val plain = """{"v":1,"kind":"blocked","title":"deploy · mac","body":"Wants to run terraform apply","open":{"node":"mac","sessionId":"s1"},"at":1}"""

    @Test
    fun opensWhatAgeSealed() {
        val id = AgePqIdentity.parse(identity)!!
        assertEquals(recipient, id.recipient)
        assertContentEquals(plain.encodeToByteArray(), id.open(sealed))
    }

    @Test
    fun anotherKeyOrAChangedFileDoesntOpen() {
        assertNull(AgePqIdentity.generate().open(sealed))
        val id = AgePqIdentity.parse(identity)!!
        for (at in listOf(30, 200, sealed.size - 40, sealed.size - 1)) {
            val changed = sealed.copyOf().also { it[at] = (it[at].toInt() xor 1).toByte() }
            assertNull(id.open(changed), "byte $at changed")
        }
        assertNull(id.open("not age".encodeToByteArray()))
    }

    @Test
    fun aNewKeysRecipientRoundTrips() {
        val id = AgePqIdentity.generate()
        val (hrp, data) = Bech32.decode(id.recipient)!!
        assertEquals("age1pq", hrp)
        assertEquals(1216, data.size)
    }

    companion object {
        /** A test key, made for these tests and nothing else (also `SealedDirectoryTests`' Rust-sealed fixture). */
        const val IDENTITY = "AGE-SECRET-KEY-PQ-14J3L5LNJZ0WDX8EM6JAUEP8K2CC2Y9XHGSMZLQ6LSJZR7FDPTSQS8JVTK0"
    }
}
