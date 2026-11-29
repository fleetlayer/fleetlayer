import FleetlayerCore
import SwiftUI

struct SessionsView: View {
    @Environment(AppModel.self) private var model
    @State private var choosingView = false
    @State private var now = Date.now

    var body: some View {
        NavigationStack {
            List {
                if model.link == .waiting || model.link == .signedOut {
                    Label(
                        model.link == .signedOut ? "This device was removed" : "Waiting for network…",
                        systemImage: model.link == .signedOut ? "person.crop.circle.badge.xmark" : "wifi.slash"
                    )
                    .font(.footnote)
                    .foregroundStyle(.secondary)
                }
                ForEach(model.sections) { section in
                    Section {
                        ForEach(section.sessions) { session in
                            NavigationLink(value: session.id) {
                                SessionRow(session: session, now: now, showsNode: model.settings.grouping == .none)
                            }
                            .swipeActions(edge: .leading) {
                                Button {
                                    model.mark(session, read: session.mark.unread)
                                } label: {
                                    Label(
                                        session.mark.unread ? "Read" : "Unread",
                                        systemImage: session.mark.unread ? "envelope.open" : "envelope.badge")
                                }
                                .tint(.blue)
                            }
                            .swipeActions(edge: .trailing) {
                                Button {
                                    model.mark(session, muted: !session.mark.muted)
                                } label: {
                                    Label(
                                        session.mark.muted ? "Unmute" : "Mute",
                                        systemImage: session.mark.muted ? "bell" : "bell.slash")
                                }
                                .tint(.gray)
                            }
                        }
                    } header: {
                        if let title = section.title { Text(title) }
                    }
                }
            }
            .listStyle(.insetGrouped)
            .overlay {
                if !model.loaded && model.link == .connecting {
                    ProgressView()
                } else if model.loaded && model.sections.isEmpty {
                    ContentUnavailableView("No sessions", systemImage: "terminal")
                }
            }
            .navigationTitle("Sessions")
            .navigationDestination(for: String.self) { SessionView(id: $0) }
            .toolbar {
                ToolbarItem(placement: .topBarTrailing) {
                    Button {
                        choosingView = true
                    } label: {
                        Image(systemName: "line.3.horizontal.decrease")
                    }
                    .accessibilityLabel("View")
                }
            }
            .sheet(isPresented: $choosingView) { ViewSheet().presentationDetents([.medium, .large]) }
            // "Just finished" ends by the clock, not by anything the control plane sends.
            .task {
                while !Task.isCancelled {
                    try? await Task.sleep(for: .seconds(10))
                    now = .now
                }
            }
        }
    }
}

private struct SessionRow: View {
    @Environment(AppModel.self) private var model
    let session: Session
    let now: Date
    let showsNode: Bool

    var body: some View {
        let mark = statusMark(session, now: now, justFinished: model.settings.justFinished)
        HStack(alignment: .firstTextBaseline, spacing: 12) {
            MarkView(mark: mark).alignmentGuide(.firstTextBaseline) { $0[.bottom] - 3 }
            VStack(alignment: .leading, spacing: 3) {
                HStack(alignment: .firstTextBaseline) {
                    Text(session.name)
                        .font(.body.weight(mark == .unread || mark == .needsYou || mark == .justFinished ? .semibold : .regular))
                        .lineLimit(1)
                    if session.mark.muted {
                        Image(systemName: "bell.slash.fill").font(.caption2).foregroundStyle(.tertiary)
                    }
                    Spacer(minLength: 8)
                    if let changed = session.changedAt {
                        Text(changed, format: .relative(presentation: .numeric, unitsStyle: .narrow))
                            .font(.caption).foregroundStyle(.tertiary).monospacedDigit()
                    }
                }
                if let line = session.summary ?? (showsNode ? nil : session.cwd) {
                    Text(line).font(.subheadline).foregroundStyle(.secondary).lineLimit(2)
                }
                if showsNode {
                    Text(session.node).font(.caption).foregroundStyle(.tertiary)
                }
            }
        }
        .padding(.vertical, 2)
    }
}

/// Grouping and order for Sessions, kept on the phone.
private struct ViewSheet: View {
    @Environment(AppModel.self) private var model
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        @Bindable var model = model
        NavigationStack {
            Form {
                Picker("Group by", selection: $model.settings.grouping) {
                    Text("Machine").tag(Grouping.machine)
                    Text("Node").tag(Grouping.node)
                    Text("None").tag(Grouping.none)
                }
                .pickerStyle(.inline)
                Picker("Order", selection: $model.settings.order) {
                    Text("Default").tag(SessionOrder.manager)
                    Text("Recently updated").tag(SessionOrder.recent)
                    Text("Alphabetical").tag(SessionOrder.alphabetical)
                }
                .pickerStyle(.inline)
                Section {
                    Button("Disconnect", role: .destructive) {
                        model.disconnect()
                        dismiss()
                    }
                } footer: {
                    if let c = model.connection { Text("\(c.handle) · \(c.address.host() ?? "")") }
                }
            }
            .navigationTitle("View")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar { ToolbarItem(placement: .confirmationAction) { Button("Done") { dismiss() } } }
        }
    }
}
