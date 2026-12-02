import Foundation

/// How much of one allowance is used, and when it starts again.
public struct UsageWindow: Equatable, Sendable {
    /// 0 to 100.
    public var percent: Double
    public var resets: Date?

    public init(percent: Double, resets: Date? = nil) {
        self.percent = percent
        self.resets = resets
    }
}

/// One Claude account's usage, from the newest readings any node sent about it.
public struct AccountUsage: Equatable, Sendable, Identifiable {
    /// The account's stable ID.
    public var id: String
    public var email: String?
    /// Its place among the fleet's accounts, when the hub numbers them.
    public var number: Int?
    public var tier: String?
    public var fiveHour: UsageWindow?
    public var sevenDay: UsageWindow?
    /// A week's allowance of one model, by the model's name, in name order.
    public var models: [Model]
    /// When the newest figure here was read.
    public var at: Date

    public struct Model: Equatable, Sendable, Identifiable {
        public var name: String
        public var window: UsageWindow
        public var id: String { name }
    }
}

/// A reading as `GET /v1/readings` gives it; only the fields usage needs.
public struct UsageReading: Decodable, Sendable {
    struct Window: Decodable, Sendable {
        var pct: Double?
        var resetsAt: String?
    }
    struct Fields: Decodable, Sendable {
        var fiveHour: Window?
        var sevenDay: Window?
        var models: [String: Window]?
        var email: String?
        var number: Int?
        var tier: String?
    }
    var kind: String
    var key: String
    var at: String?
    var data: Fields?
}

public struct ReadingsAnswer: Decodable, Sendable {
    public var readings: [UsageReading]
}

/// Each account's usage from a fleet's readings (`claude.usage`, named by `claude.signin_age`). Nodes report the same
/// account at different times and not every reading carries every figure, so each figure comes from the newest
/// reading that has it. An allowance whose reset time has passed is shown as started again.
public func claudeUsage(from readings: [UsageReading], now: Date = DisplayClock.now) -> [AccountUsage] {
    var accounts: [String: AccountUsage] = [:]
    /// When each figure in hand was read.
    var read: [String: Date] = [:]
    func window(_ w: UsageReading.Window?) -> UsageWindow? {
        guard let w, let pct = w.pct else { return nil }
        let resets = parseTime(w.resetsAt)
        if let resets, resets <= now { return UsageWindow(percent: 0) }
        return UsageWindow(percent: min(100, max(0, pct)), resets: resets)
    }
    for reading in readings where reading.kind == "claude.usage" {
        guard let data = reading.data else { continue }
        let at = parseTime(reading.at) ?? .distantPast
        var account = accounts[reading.key] ?? AccountUsage(id: reading.key, models: [], at: at)
        account.at = max(account.at, at)
        func newer(_ figure: String) -> Bool {
            let key = reading.key + " " + figure
            guard at >= read[key] ?? .distantPast else { return false }
            read[key] = at
            return true
        }
        if let five = window(data.fiveHour), newer("5h") { account.fiveHour = five }
        if let seven = window(data.sevenDay), newer("7d") { account.sevenDay = seven }
        for (name, one) in data.models ?? [:] {
            guard let one = window(one), newer("model " + name) else { continue }
            account.models.removeAll { $0.name == name }
            account.models.append(.init(name: name, window: one))
        }
        account.models.sort { $0.name < $1.name }
        accounts[reading.key] = account
    }
    for reading in readings where reading.kind == "claude.signin_age" {
        guard var account = accounts[reading.key], let data = reading.data else { continue }
        account.email = data.email ?? account.email
        account.number = data.number ?? account.number
        account.tier = data.tier ?? account.tier
        accounts[reading.key] = account
    }
    return accounts.values.sorted {
        ($0.number ?? .max, $0.email ?? "", $0.id) < ($1.number ?? .max, $1.email ?? "", $1.id)
    }
}

// Burn rate and forecasts (`GET /v1/usage/trend`). The control plane does the sums; this is its answer, and the few
// words the apps make of it.

/// `GET /v1/usage/trend`: each account's rates and each harness's pool of accounts.
public struct UsageTrend: Decodable, Equatable, Sendable {
    public var accounts: [Account]
    /// A pool per harness (`claude`, `codex`, `pi`).
    public var fleets: [String: Pool]

    public struct Window: Decodable, Equatable, Sendable {
        public var pct: Double?
        public var resetsAt: String?
        public var ratePerHour: Double?
        public var avgPerHour: Double?
        public var runsOutAt: String?
        public var beforeReset: Bool?

        /// When it runs out, if that's before it starts again.
        public var runsOut: Date? { beforeReset == true ? parseTime(runsOutAt) : nil }
    }

    public struct Windows: Decodable, Equatable, Sendable {
        public var sevenDay: Window?
        public var fiveHour: Window?
        public var models: [String: Window]?
    }

    public struct Tokens: Decodable, Equatable, Sendable {
        public var perHour: Double?
        public var avgPerHour: Double?
        public var costPerHour: Double?
        public var avgCostPerHour: Double?
    }

    public struct Account: Decodable, Equatable, Sendable {
        public var kind: String
        public var key: String
        public var email: String?
        public var number: Int?
        public var windows: Windows?
        public var tokens: Tokens?
    }

    /// When a pool runs dry and for how long.
    public struct Forecast: Decodable, Equatable, Sendable {
        public var dryAt: String?
        public var backAt: String?
        public var gapHours: Double?
        public var apiCost: Double?
    }

    public struct Point: Decodable, Equatable, Sendable {
        public var at: String
        public var left: Double?
    }

    public struct Pool: Decodable, Equatable, Sendable {
        public var accounts: Int?
        /// 100 for each account.
        public var capacity: Double?
        public var left: Double?
        public var ratePerHour: Double?
        public var avgPerHour: Double?
        public var nextResetAt: String?
        /// At the rate now, and at the last day's average: nil when it lasts.
        public var atRate: Forecast?
        public var atAvg: Forecast?
        public var costPerHour: Double?
        public var avgCostPerHour: Double?
        public var apiCostToNextReset: Double?
        public var series: [Point]?

        /// How much of the pool is left, 0 to 100.
        public var percentLeft: Double? {
            guard let left, let capacity, capacity > 0 else { return nil }
            return min(100, max(0, left / capacity * 100))
        }

        /// The forecast to show: at the rate now when that runs dry, else at the day's average when that does.
        public var outlook: Outlook? {
            func read(_ f: Forecast?, average: Bool) -> Outlook? {
                guard let f, let dry = parseTime(f.dryAt) else { return nil }
                return Outlook(dry: dry, back: parseTime(f.backAt), gapHours: f.gapHours, apiCost: f.apiCost, atAverage: average)
            }
            return read(atRate, average: false) ?? read(atAvg, average: true)
        }

        /// What's left over time, oldest first, for a chart.
        public var history: [(at: Date, left: Double)] {
            (series ?? []).compactMap { p in
                guard let at = parseTime(p.at), let left = p.left else { return nil }
                return (at, left)
            }
        }
    }

    public struct Outlook: Equatable, Sendable {
        public var dry: Date
        public var back: Date?
        public var gapHours: Double?
        public var apiCost: Double?
        /// True when it's the last day's average that runs dry, not the rate now.
        public var atAverage: Bool
    }

    /// The pools worth showing, Claude's first: the ones with accounts that have limits.
    public var pools: [(name: String, pool: Pool)] {
        fleets.filter { ($0.value.capacity ?? 0) > 0 }
            .sorted { ($0.key == "claude" ? "" : $0.key) < ($1.key == "claude" ? "" : $1.key) }
            .map { ($0.key, $0.value) }
    }

    /// One account's window by the name the usage list shows it under (`5h`, `7d`, or a model's name).
    public func window(of account: String, _ name: String) -> Window? {
        guard let w = accounts.first(where: { $0.key == account })?.windows else { return nil }
        switch name {
        case "5h": return w.fiveHour
        case "7d": return w.sevenDay
        default: return w.models?[name]
        }
    }
}

/// A span of hours in a few words: "40 minutes", "19 hours", "2 days".
public func hoursInWords(_ hours: Double) -> String {
    func some(_ n: Int, _ unit: String) -> String { "\(n) \(unit)\(n == 1 ? "" : "s")" }
    if hours < 1 { return some(max(1, Int((hours * 60).rounded())), "minute") }
    if hours < 48 { return some(Int(hours.rounded()), "hour") }
    return some(Int((hours / 24).rounded()), "day")
}

/// Dollars as a person reads them: cents under ten dollars, whole dollars above.
public func dollars(_ amount: Double) -> String {
    if amount < 10 { return "$" + String(format: "%.2f", amount) }
    let whole = Int(amount.rounded())
    var digits = String(whole), out = ""
    while digits.count > 3 {
        out = "," + digits.suffix(3) + out
        digits = String(digits.dropLast(3))
    }
    return "$" + digits + out
}
