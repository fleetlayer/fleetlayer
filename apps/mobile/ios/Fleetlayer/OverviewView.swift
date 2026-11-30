import FleetlayerCore
import SwiftUI

/// The fleet at a glance: how many sessions need the person, are working or have finished, and the ones to look at.
struct OverviewView: View {
    @Environment(AppModel.self) private var model
    @Environment(\.colorScheme) private var scheme
    @AppStorage(Place.fleet) private var open = ""
    @State private var now = Date.now

    var body: some View {
        let running = model.fleet.sessions.filter(\.running)
        let marks = running.map { ($0, statusMark($0, now: now, justFinished: model.settings.justFinished)) }
        let needs = marks.filter { $0.1 == .needsYou }.map(\.0)
        let working = marks.filter { $0.1 == .working }.map(\.0)
        let finished = marks.filter { $0.1 == .unread || $0.1 == .justFinished }.map(\.0)
            .sorted { ($0.changedAt ?? .distantPast) > ($1.changedAt ?? .distantPast) }
        let offline = model.fleet.nodes.filter { $0.online == false }
        NavigationStack(path: Place.path($open)) {
            List {
                Section {
                    HStack(spacing: 10) {
                        count(needs.count, "Need you", .needsYou)
                        count(working.count, "Working", .working)
                        count(finished.count, "Finished", .unread)
                    }
                    .listRowInsets(EdgeInsets())
                    .listRowBackground(Color.clear)
                }
                if !needs.isEmpty { Section("Need you") { rows(needs) } }
                if !finished.isEmpty { Section("Finished") { rows(finished) } }
                if !working.isEmpty { Section("Working") { rows(working) } }
                if !offline.isEmpty {
                    Section("Offline") {
                        ForEach(offline) { node in
                            Label(node.name, systemImage: "wifi.slash").foregroundStyle(.secondary)
                        }
                    }
                }
            }
            .listStyle(.insetGrouped)
            .overlay {
                if !model.loaded && model.link == .connecting { ProgressView() }
            }
            .navigationTitle("Fleet")
            .navigationDestination(for: String.self) { SessionView(id: $0) }
            .task {
                while !Task.isCancelled {
                    try? await Task.sleep(for: .seconds(10))
                    now = .now
                }
            }
        }
    }

    private func rows(_ sessions: [Session]) -> some View {
        ForEach(sessions) { session in
            NavigationLink(value: session.id) { SessionRow(session: session, now: now, showsNode: true) }
        }
    }

    private func count(_ n: Int, _ title: String, _ mark: StatusMark) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 6) {
                MarkView(mark: mark, size: 9)
                Text(title).font(.caption).foregroundStyle(.secondary)
            }
            Text("\(n)").font(.system(size: 30, weight: .semibold, design: .rounded)).monospacedDigit()
                .foregroundStyle(n == 0 ? .tertiary : .primary)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(14)
        .background(.background.secondary, in: RoundedRectangle(cornerRadius: 14))
        .accessibilityElement(children: .combine)
    }
}
