import Charts
import FleetlayerCore
import SwiftUI

/// Each Claude account's usage: how much of its allowances is used and when they start again.
struct UsageView: View {
    @Environment(AppModel.self) private var model
    @State private var accounts: [AccountUsage]?
    @State private var failed = false
    @State private var trend: UsageTrend?

    var body: some View {
        List {
            if let trend {
                let pools = trend.pools
                ForEach(pools, id: \.name) { one in
                    PoolSection(name: pools.count > 1 ? one.name.capitalized : nil, pool: one.pool)
                }
            }
            if let accounts {
                if accounts.isEmpty {
                    Text("No usage reported yet").foregroundStyle(.secondary)
                }
                ForEach(accounts) { account in
                    Section {
                        if let five = account.fiveHour {
                            UsageBar(name: "5 hours", window: five, runsOut: trend?.window(of: account.id, "5h")?.runsOut)
                        }
                        if let seven = account.sevenDay {
                            UsageBar(name: "7 days", window: seven, runsOut: trend?.window(of: account.id, "7d")?.runsOut)
                        }
                        ForEach(account.models) {
                            UsageBar(name: $0.name, window: $0.window, runsOut: trend?.window(of: account.id, $0.name)?.runsOut)
                        }
                    } header: {
                        Text(account.email ?? account.number.map { "Account \($0)" } ?? "Account")
                            .textCase(nil)
                    } footer: {
                        // Only when it's old enough to matter: a hub that's asleep stops reporting.
                        if account.at.timeIntervalSinceNow < -3600 {
                            Text("Read \(account.at.formatted(.relative(presentation: .named)))")
                        }
                    }
                }
            } else if failed {
                Button("Couldn't reach the fleet. Try again.") { Task { await load() } }
            } else {
                ProgressView().frame(maxWidth: .infinity)
            }
        }
        .topTitle("Usage")
        .refreshable { await load() }
        .task { await load() }
    }

    private func load() async {
        failed = false
        async let forecast = model.usageTrend()
        if let fresh = await model.usage() { accounts = fresh } else if accounts == nil { failed = true }
        // Kept when a read fails; a fleet from before forecasts shows the allowances alone.
        if let fresh = await forecast { trend = fresh }
    }
}

/// All of one harness's accounts together: what's left, how fast it goes, and when it runs dry.
private struct PoolSection: View {
    let name: String?
    let pool: UsageTrend.Pool

    var body: some View {
        Section {
            VStack(alignment: .leading, spacing: 10) {
                HStack(alignment: .firstTextBaseline) {
                    if let left = pool.percentLeft {
                        Text("\(Int(left.rounded()))% left").font(.title2.weight(.semibold)).monospacedDigit()
                    }
                    Spacer()
                    if let count = pool.accounts { Text("\(count) account\(count == 1 ? "" : "s")").font(.footnote).foregroundStyle(.secondary) }
                }
                let history = pool.history
                if history.count > 2, let capacity = pool.capacity {
                    Chart(history, id: \.at) { point in
                        AreaMark(x: .value("When", point.at), y: .value("Left", point.left))
                            .foregroundStyle(.tint.opacity(0.15))
                        LineMark(x: .value("When", point.at), y: .value("Left", point.left))
                            .lineStyle(StrokeStyle(lineWidth: 1.5))
                    }
                    .chartYScale(domain: 0...capacity)
                    .chartXAxis(.hidden)
                    .chartYAxis(.hidden)
                    .frame(height: 56)
                    .accessibilityHidden(true)
                }
                if let outlook = pool.outlook {
                    let soon = outlook.dry.timeIntervalSinceNow < 6 * 3600
                    HStack(alignment: .firstTextBaseline, spacing: 8) {
                        Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(soon ? .red : .orange)
                        VStack(alignment: .leading, spacing: 2) {
                            Text("Runs dry \(outlook.dry.formatted(.dateTime.weekday(.abbreviated).hour().minute()))")
                                .foregroundStyle(soon ? .red : .orange)
                            Text(away(outlook)).font(.footnote).foregroundStyle(.secondary)
                        }
                    }
                    .accessibilityElement(children: .combine)
                }
            }
            .padding(.vertical, 4)
            .alignmentGuide(.listRowSeparatorLeading) { _ in 0 }
            if let rate = pool.ratePerHour { LabeledContent("Now", value: pace(rate)) }
            if let average = pool.avgPerHour { LabeledContent("Last day", value: pace(average)) }
            if let cost = pool.costPerHour ?? pool.avgCostPerHour, cost > 0 {
                LabeledContent("On the API", value: "\(dollars(cost)) an hour")
            }
        } header: {
            if let name { Text(name).textCase(nil) }
        } footer: {
            if pool.ratePerHour != nil || pool.avgPerHour != nil { Text("Pace is in percent of one account's week.") }
        }
    }

    private func pace(_ rate: Double) -> String {
        "\(rate.formatted(.number.precision(.fractionLength(1))))% an hour"
    }

    /// How long there'd be nothing, and which pace says so.
    private func away(_ outlook: UsageTrend.Outlook) -> String {
        var parts: [String] = []
        if let gap = outlook.gapHours, gap > 0 { parts.append("Back \(hoursInWords(gap)) later") }
        if outlook.atAverage { parts.append("at the last day's pace") }
        let text = parts.joined(separator: ", ")
        return text.prefix(1).uppercased() + text.dropFirst()
    }
}

private struct UsageBar: View {
    let name: String
    let window: UsageWindow
    /// When it runs out at the pace it's going, if that's before it starts again.
    var runsOut: Date? = nil

    private var colour: Color { window.percent >= 90 ? .red : window.percent >= 70 ? .orange : .accentColor }

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(alignment: .firstTextBaseline) {
                Text(name)
                Spacer()
                if let runsOut, runsOut > Date() {
                    Text("runs out \(runsOut.formatted(.relative(presentation: .named)))").font(.footnote).foregroundStyle(.orange)
                } else if let resets = window.resets {
                    Text("resets \(resets.formatted(.relative(presentation: .named)))").font(.footnote).foregroundStyle(.secondary)
                }
                Text("\(Int(window.percent.rounded()))%").monospacedDigit().foregroundStyle(window.percent >= 90 ? .red : .primary)
            }
            GeometryReader { space in
                ZStack(alignment: .leading) {
                    Capsule().fill(.fill.tertiary)
                    Capsule().fill(colour).frame(width: max(window.percent > 0 ? 4 : 0, space.size.width * window.percent / 100))
                }
            }
            .frame(height: 6)
        }
        .padding(.vertical, 3)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("\(name), \(Int(window.percent.rounded())) percent used")
    }
}
