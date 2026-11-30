import FleetlayerCore
import SwiftUI

/// Each Claude account's usage: how much of its allowances is used and when they start again.
struct UsageView: View {
    @Environment(AppModel.self) private var model
    @State private var accounts: [AccountUsage]?
    @State private var failed = false

    var body: some View {
        List {
            if let accounts {
                if accounts.isEmpty {
                    Text("No usage reported yet").foregroundStyle(.secondary)
                }
                ForEach(accounts) { account in
                    Section {
                        if let five = account.fiveHour { UsageBar(name: "5 hours", window: five) }
                        if let seven = account.sevenDay { UsageBar(name: "7 days", window: seven) }
                        ForEach(account.models) { UsageBar(name: $0.name, window: $0.window) }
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
        .navigationTitle("Claude usage")
        .navigationBarTitleDisplayMode(.inline)
        .refreshable { await load() }
        .task { await load() }
    }

    private func load() async {
        failed = false
        if let fresh = await model.usage() { accounts = fresh } else if accounts == nil { failed = true }
    }
}

private struct UsageBar: View {
    let name: String
    let window: UsageWindow

    private var colour: Color { window.percent >= 90 ? .red : window.percent >= 70 ? .orange : .accentColor }

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(alignment: .firstTextBaseline) {
                Text(name)
                Spacer()
                if let resets = window.resets {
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
