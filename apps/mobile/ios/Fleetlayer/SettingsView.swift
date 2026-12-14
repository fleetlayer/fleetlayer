import FleetlayerCore
import SwiftUI

struct SettingsView: View {
    @Environment(AppModel.self) private var model
    @State private var adding = false
    @State private var crashReports = CrashReports.wanted

    var body: some View {
        @Bindable var model = model
        NavigationStack {
            Form {
                Section {
                    NavigationLink("Status marks") { MarkSettings() }
                    NavigationLink("Icons") { IconSettings() }
                    Picker("Theme", selection: $model.settings.theme) {
                        Text("System").tag(Theme.system)
                        Text("Light").tag(Theme.light)
                        Text("Dark").tag(Theme.dark)
                    }
                    Picker("Interface size", selection: $model.settings.size) {
                        Text("Regular").tag(RowSize.regular)
                        Text("Compact").tag(RowSize.compact)
                    }
                    Toggle("Expand tool calls", isOn: $model.settings.expandTools)
                    Toggle("Disable all animations", isOn: $model.settings.still)
                }
                Section {
                    NavigationLink("Approve from this phone") { ApproverSettings() }
                }
                Section {
                    Toggle("Show conversation details", isOn: $model.settings.debug)
                }
                if CrashReports.available {
                    Section {
                        Toggle("Send crash reports", isOn: $crashReports)
                            .onChange(of: crashReports) { _, on in CrashReports.set(on) }
                    } footer: {
                        Text("Where in the app it crashed, its version, and the iPhone and iOS versions. Never your fleet, your sessions or who you are.")
                    }
                }
                Section {
                    // One fleet needs no list of them.
                    if model.accounts.count > 1 {
                        ForEach(model.accounts) { account in
                            Button {
                                model.show(account)
                            } label: {
                                HStack {
                                    VStack(alignment: .leading, spacing: 2) {
                                        Text(account.host).foregroundStyle(.primary)
                                        Text(account.handle).font(.footnote).foregroundStyle(.secondary)
                                    }
                                    Spacer()
                                    if let n = model.waiting[account.id], n > 0 {
                                        MarkView(mark: .needsYou, size: 9)
                                        Text("\(n)").font(.subheadline).foregroundStyle(.secondary).monospacedDigit()
                                    }
                                    if account == model.current {
                                        Image(systemName: "checkmark").font(.body.weight(.semibold)).foregroundStyle(.tint)
                                    }
                                }
                                .contentShape(Rectangle())
                            }
                            .buttonStyle(.plain)
                            .accessibilityAddTraits(account == model.current ? .isSelected : [])
                            // Not on a full swipe: it forgets what's typed and unsent for that fleet.
                            .swipeActions(edge: .trailing, allowsFullSwipe: false) {
                                Button("Sign out", role: .destructive) { model.disconnect(account) }
                            }
                        }
                    }
                    Button("Add a fleet") { adding = true }
                } header: {
                    if model.accounts.count > 1 { Text("Fleets") }
                }
                Section {
                    Button("Sign out", role: .destructive) { model.disconnect() }
                } footer: {
                    if let c = model.connection { Text("\(c.handle) · \(c.address.host() ?? "")") }
                }
            }
            .topTitle("Settings")
            .sheet(isPresented: $adding) {
                ConnectView(adding: true)
            }
            // Signed in to the new one: it's the fleet shown now.
            .onChange(of: model.current?.id) { adding = false }
        }
    }
}

/// How each status mark looks: a row per mark, drawn as it will be in the list.
struct MarkSettings: View {
    @Environment(AppModel.self) private var model
    private static let marks: [(StatusMark, String)] = [
        (.needsYou, "Needs you"), (.working, "Working"), (.justFinished, "Just finished"), (.unread, "Unread"),
        (.read, "Read"), (.mutedIdle, "Muted or idle"),
    ]

    var body: some View {
        @Bindable var model = model
        Form {
            Section {
                // A mark that's switched off isn't one to colour.
                ForEach(Self.marks.filter { $0.0 != .justFinished || model.settings.justFinished != nil }, id: \.1) { mark, name in
                    NavigationLink {
                        MarkColour(mark: mark, name: name)
                    } label: {
                        HStack(spacing: 12) {
                            MarkView(mark: mark, size: 12)
                            Text(name)
                        }
                    }
                }
            }
            Section("Working") {
                Picker("Working", selection: $model.settings.working) {
                    Text("Pulse").tag(WorkingStyle.pulse)
                    Text("Dot").tag(WorkingStyle.dot)
                }
                .pickerStyle(.segmented)
            }
            Section("Just finished") {
                Picker("Just finished", selection: $model.settings.justFinished) {
                    Text("Off").tag(Double?.none)
                    Text("1 min").tag(Double?.some(60))
                    Text("5 min").tag(Double?.some(300))
                    Text("15 min").tag(Double?.some(900))
                }
                .pickerStyle(.segmented)
            }
            if model.settings.colours != MarkColours() {
                Section {
                    Button("Reset colours") { model.settings.colours = MarkColours() }
                }
            }
        }
        .navigationTitle("Status marks")
        .navigationBarTitleDisplayMode(.inline)
    }
}

/// One mark's colour: a grid to pick from, or any colour at all.
private struct MarkColour: View {
    @Environment(AppModel.self) private var model
    @Environment(\.colorScheme) private var scheme
    let mark: StatusMark
    let name: String

    var body: some View {
        let current = model.settings.colour(of: mark, dark: scheme == .dark)
        let standard = MarkColours.standard(mark, working: model.settings.working, dark: scheme == .dark)
        Form {
            Section {
                LazyVGrid(columns: Array(repeating: GridItem(.flexible(), spacing: 14), count: 6), spacing: 14) {
                    ForEach([standard] + MarkColours.palette.filter { $0 != standard }, id: \.self) { colour in
                        Button {
                            set(colour == standard ? nil : colour)
                        } label: {
                            Circle().fill(Color(colour))
                                .overlay { Circle().strokeBorder(.primary.opacity(0.15)) }
                                .overlay {
                                    if colour == current { Circle().strokeBorder(.primary, lineWidth: 2.5).padding(-5) }
                                }
                                .aspectRatio(1, contentMode: .fit)
                        }
                        .buttonStyle(.plain)
                        .accessibilityLabel(colour.description)
                        .accessibilityAddTraits(colour == current ? .isSelected : [])
                    }
                }
                .padding(.vertical, 8)
            }
            Section {
                ColorPicker(
                    "Custom",
                    selection: Binding(
                        get: { Color(current) },
                        set: { if let hex = HexColour($0) { set(hex == standard ? nil : hex) } }),
                    supportsOpacity: false)
            }
        }
        .navigationTitle(name)
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItem(placement: .principal) {
                HStack(spacing: 8) {
                    MarkView(mark: mark, size: 11)
                    Text(name).font(.headline)
                }
            }
        }
    }

    private func set(_ colour: HexColour?) {
        switch mark {
        case .needsYou: model.settings.colours.needsYou = colour
        case .working: model.settings.colours[working: model.settings.working] = colour
        case .justFinished: model.settings.colours.justFinished = colour
        case .unread: model.settings.colours.unread = colour
        case .read: model.settings.colours.read = colour
        case .mutedIdle, .stopped: model.settings.colours.mutedIdle = colour
        }
    }
}

extension HexColour {
    init?(_ colour: Color) {
        var (r, g, b, a): (CGFloat, CGFloat, CGFloat, CGFloat) = (0, 0, 0, 0)
        guard UIColor(colour).getRed(&r, green: &g, blue: &b, alpha: &a) else { return nil }
        let byte = { (v: CGFloat) in Int((min(max(v, 0), 1) * 255).rounded()) }
        self.init(String(format: "#%02x%02x%02x", byte(r), byte(g), byte(b)))
    }
}

/// The machines of the fleet and the nodes on each.
struct MachinesView: View {
    @Environment(AppModel.self) private var model

    var body: some View {
        // A node listed only for a session shared with them is no machine of theirs.
        let nodes = model.fleet.nodes.filter { $0.shared != true }
        let machines = Dictionary(grouping: nodes) { $0.machine ?? $0.name }
        let names = machines.keys.sorted { $0.localizedStandardCompare($1) == .orderedAscending }
        // A machine with one node of the same name would be named twice, as a header over its one row: those share
        // one section with no header, and only a machine with several nodes gets its name above them.
        let single = names.filter { machines[$0]?.count == 1 && machines[$0]?.first?.name == $0 }
        let grouped = names.filter { !single.contains($0) }
        let compact = model.settings.size == .compact
        return NavigationStack {
            List {
                if !single.isEmpty {
                    Section {
                        ForEach(single.compactMap { machines[$0]?.first }) { node in row(node, compact: compact) }
                    }
                }
                ForEach(grouped, id: \.self) { machine in
                    Section(machine) {
                        ForEach(machines[machine] ?? []) { node in row(node, compact: compact) }
                    }
                }
            }
            .overlay { if nodes.isEmpty { ContentUnavailableView {
                    Text("Your computers show up here")
                } description: {
                    Text("Run the installer on a computer to add it.")
                } } }
            .listMeasures(compact: compact)
            .topTitle("Machines")
        }
    }

    private func row(_ node: Node, compact: Bool) -> some View {
        let count = model.fleet.sessions.count { $0.node == node.name }
        return HStack(spacing: Measure.rowGap(compact)) {
            Circle().fill(node.online == false ? Color.secondary.opacity(0.4) : Color.green)
                .frame(width: Measure.mark(compact), height: Measure.mark(compact))
            VStack(alignment: .leading, spacing: Measure.lineGap(compact)) {
                Text(node.name).font(Measure.name(compact))
                // Before the first session, what to know is that there's none yet; the account and version wait until
                // there's more to tell machines apart (as on the web's first run).
                Text(
                    model.fleet.sessions.isEmpty && node.online != false
                        ? Copy.Empty.Machines.noSessionsYet
                        : [node.user, node.version.map { "v\($0)" }].compactMap { $0 }.joined(separator: " · ")
                )
                .font(Measure.detail(compact)).foregroundStyle(.secondary)
            }
            Spacer()
            if node.online == false {
                Text("Offline").font(.footnote).foregroundStyle(.secondary)
            } else if count > 0 {
                Text("\(count)").font(.footnote).foregroundStyle(.secondary).monospacedDigit()
            }
        }
        .padding(.vertical, Measure.rowPadding(compact))
        .listRowInsets(Measure.rowInsets(compact))
    }
}
