import Foundation
import os

/// Finds what holds the main thread: timed sections, and a watcher on another thread that notes which section was
/// running whenever the main thread didn't answer for a while. Written to `perf.json` in the app's folder, for
/// reading off the phone while a slowness is being looked into.
nonisolated enum Perf {
    private struct State {
        var current = "idle"
        var sections: [String: [Double]] = [:]  // name: [count, total ms, worst ms]
        var stalls: [String: [Double]] = [:]  // section running when the main thread stalled: [count, total ms, worst ms]
        var began = Date.now
    }

    private static let state = OSAllocatedUnfairLock(initialState: State())
    private static let started = OSAllocatedUnfairLock(initialState: false)

    /// Times `work` under `name`. Sections nest: the innermost is the one a stall is blamed on.
    @discardableResult
    static func time<T>(_ name: String, _ work: () throws -> T) rethrows -> T {
        let outer = state.withLock { s -> String in
            let outer = s.current
            s.current = name
            return outer
        }
        let began = DispatchTime.now().uptimeNanoseconds
        defer {
            let ms = Double(DispatchTime.now().uptimeNanoseconds - began) / 1_000_000
            state.withLock { s in
                s.current = outer
                var v = s.sections[name] ?? [0, 0, 0]
                v[0] += 1
                v[1] += ms
                v[2] = max(v[2], ms)
                s.sections[name] = v
            }
        }
        return try work()
    }

    /// Starts the watcher, once.
    static func watch() {
        guard started.withLock({ was -> Bool in
            defer { was = true }
            return !was
        }) else { return }
        let thread = Thread {
            var ticks = 0
            while true {
                let asked = DispatchTime.now().uptimeNanoseconds
                let answered = DispatchSemaphore(value: 0)
                DispatchQueue.main.async { answered.signal() }
                // Which section is running while the main thread is late.
                var blamed: String?
                while answered.wait(timeout: .now() + .milliseconds(100)) == .timedOut {
                    if blamed == nil { blamed = state.withLock { $0.current } }
                }
                let ms = Double(DispatchTime.now().uptimeNanoseconds - asked) / 1_000_000
                if let blamed {
                    state.withLock { s in
                        var v = s.stalls[blamed] ?? [0, 0, 0]
                        v[0] += 1
                        v[1] += ms
                        v[2] = max(v[2], ms)
                        s.stalls[blamed] = v
                    }
                }
                Thread.sleep(forTimeInterval: 0.05)
                ticks += 1
                if ticks % 100 == 0 { write() }
            }
        }
        thread.qualityOfService = .userInteractive
        thread.start()
    }

    private static func write() {
        let (sections, stalls, began) = state.withLock { ($0.sections, $0.stalls, $0.began) }
        let out: [String: Any] = [
            "since": ISO8601DateFormatter().string(from: began), "at": ISO8601DateFormatter().string(from: .now),
            "sections [count, total ms, worst ms]": sections, "stalls over 100 ms, by what was running": stalls,
        ]
        guard let data = try? JSONSerialization.data(withJSONObject: out, options: [.prettyPrinted, .sortedKeys]) else { return }
        let folder = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
        try? data.write(to: folder.appendingPathComponent("perf.json"), options: .atomic)
    }
}
