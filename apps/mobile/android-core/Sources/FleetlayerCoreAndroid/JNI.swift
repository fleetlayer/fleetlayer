import CJNI
import FleetlayerCoreFacade
import Foundation

// The whole JNI surface: four functions of `dev.fleetlayer.core.Native`. Everything crosses as UTF-8 bytes
// (`byte[]`), never as a Java string: JNI's strings are "modified UTF-8", which mangles emoji. What the bytes mean
// (the methods and their JSON) is the facade's business, so this file doesn't change when the core does.

private typealias Env = UnsafeMutablePointer<JNIEnv?>

private func data(_ env: Env?, _ array: jbyteArray?) -> Data {
    let count = Int(fl_length(env, array))
    guard count > 0 else { return Data() }
    var out = Data(count: count)
    out.withUnsafeMutableBytes { fl_read(env, array, $0.baseAddress, jsize(count)) }
    return out
}

private func array(_ env: Env?, _ data: Data) -> jbyteArray? {
    data.withUnsafeBytes { fl_bytes(env, $0.baseAddress, jsize($0.count)) }
}

/// The Kotlin object that does the HTTP and hears results (`dev.fleetlayer.core.Host`).
private final class Host: @unchecked Sendable {
    let vm: UnsafeMutablePointer<JavaVM?>
    let object: jobject
    let send: jmethodID
    let done: jmethodID

    init?(_ env: Env?, _ host: jobject?) {
        guard let vm = fl_vm(env), let object = fl_global(env, host),
            let send = fl_method(env, host, "send", "(J[B[B)V"), let done = fl_method(env, host, "done", "(J[B[B)V")
        else { return nil }
        (self.vm, self.object, self.send, self.done) = (vm, object, send, done)
    }

    func call(_ method: jmethodID, _ id: Int64, _ first: Data, _ second: Data?) {
        first.withUnsafeBytes { a in
            if let second {
                second.withUnsafeBytes { b in
                    fl_host_call(vm, object, method, jlong(id), a.baseAddress, jsize(a.count), b.baseAddress, jsize(b.count))
                }
            } else {
                fl_host_call(vm, object, method, jlong(id), a.baseAddress, jsize(a.count), nil, -1)
            }
        }
    }
}

/// The HTTP requests Kotlin is carrying, each waiting for its answer.
private final class Waiting: @unchecked Sendable {
    static let shared = Waiting()
    private let lock = NSLock()
    private var host: Host?
    private var next: Int64 = 0
    private var held: [Int64: CheckedContinuation<(status: Int, body: Data), Error>] = [:]

    struct NoAnswer: Error {}

    func attach(_ host: Host?) { lock.withLock { self.host = host } }
    var current: Host? { lock.withLock { host } }

    func hold(_ continuation: CheckedContinuation<(status: Int, body: Data), Error>) -> Int64 {
        lock.withLock {
            next += 1
            held[next] = continuation
            return next
        }
    }

    func answer(_ id: Int64, status: Int, body: Data) {
        guard let continuation = lock.withLock({ held.removeValue(forKey: id) }) else { return }
        if status < 0 { continuation.resume(throwing: NoAnswer()) } else { continuation.resume(returning: (status, body)) }
    }
}

/// `Native.call(method, input)`: one of the facade's rules, answered at once.
@_cdecl("Java_dev_fleetlayer_core_Native_call")
public func fleetlayerCall(_ env: UnsafeMutablePointer<JNIEnv?>?, _ this: jobject?, _ method: jbyteArray?, _ input: jbyteArray?)
    -> jbyteArray?
{
    array(env, Facade.call(String(decoding: data(env, method), as: UTF8.self), data(env, input)))
}

/// `Native.attach(host)`: who carries HTTP requests and hears results.
@_cdecl("Java_dev_fleetlayer_core_Native_attach")
public func fleetlayerAttach(_ env: UnsafeMutablePointer<JNIEnv?>?, _ this: jobject?, _ host: jobject?) {
    Waiting.shared.attach(Host(env, host))
}

/// `Native.start(callId, method, input)`: one of the facade's calls to the control plane. It returns at once; the
/// result arrives as `host.done(callId, result, null)`, after the core has asked `host.send(...)` for each request.
@_cdecl("Java_dev_fleetlayer_core_Native_start")
public func fleetlayerStart(
    _ env: UnsafeMutablePointer<JNIEnv?>?, _ this: jobject?, _ call: jlong, _ method: jbyteArray?, _ input: jbyteArray?
) {
    let name = String(decoding: data(env, method), as: UTF8.self)
    let input = data(env, input)
    guard let host = Waiting.shared.current else { return }
    Task.detached {
        let result = await Facade.start(name, input) { request in
            let meta = (try? JSONEncoder().encode(request)) ?? Data("{}".utf8)
            return try await withCheckedThrowingContinuation { continuation in
                let id = Waiting.shared.hold(continuation)
                host.call(host.send, id, meta, request.body)
            }
        }
        host.call(host.done, Int64(call), result, nil)
    }
}

/// `Native.answer(requestId, status, body)`: the answer to a request `host.send` was given; a status below zero
/// means none came.
@_cdecl("Java_dev_fleetlayer_core_Native_answer")
public func fleetlayerAnswer(_ env: UnsafeMutablePointer<JNIEnv?>?, _ this: jobject?, _ request: jlong, _ status: jint, _ body: jbyteArray?) {
    Waiting.shared.answer(Int64(request), status: Int(status), body: data(env, body))
}
