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
public func claudeUsage(from readings: [UsageReading], now: Date = Date()) -> [AccountUsage] {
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
