import FleetlayerCore
import SwiftUI

struct SessionsView: View {
    @Environment(AppModel.self) private var model
    @Environment(\.colorScheme) private var scheme
    @AppStorage(Place.sessions) private var open = ""
    @State private var choosingView = false
    @State private var iconFor: Session?
    @State private var now = DisplayClock.now
    @State private var search = ""
    /// The search box has the keyboard.
    @FocusState private var searchOn: Bool
    /// The transcripts searched for what's in the box: kept only while it's on screen.
    @State private var found: Found?

    /// The search box and the view button, at the top of the screen. It's the screen's own, not the system's search
    /// bar: that one sits under a large title, and leaving it slides the whole page down and snaps it back.
    private var top: some View {
        VStack(alignment: .leading, spacing: Measure.titleBottom) {
            // The tab's title, as Machines, Usage and Settings have one; it makes way while the person searches.
            if !searchOn && search.isEmpty {
                Text("Sessions").font(.largeTitle.bold())
                    // Lined up with the other tabs' titles, which sit at Measure.side.
                    .padding(.horizontal, Measure.side - 16)
                    .accessibilityAddTraits(.isHeader)
            }
            searchRow
        }
        .padding(.horizontal, 16)
        .padding(.top, Measure.titleTop)
        .padding(.bottom, Measure.titleBottom)
        .background(Color(.systemGroupedBackground))
    }

    private var searchRow: some View {
        HStack(spacing: 10) {
            if model.accounts.count > 1, !searchOn, search.isEmpty { fleets }
            HStack(spacing: 7) {
                Image(systemName: "magnifyingglass").foregroundStyle(.secondary)
                TextField("Search", text: $search)
                    .focused($searchOn)
                    .autocorrectionDisabled()
                    .textInputAutocapitalization(.never)
                    .submitLabel(.search)
                    .onSubmit { searchTranscripts() }
                if !search.isEmpty {
                    Button {
                        search = ""
                    } label: {
                        Image(systemName: "xmark.circle.fill").foregroundStyle(.secondary)
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel("Clear text")
                }
            }
            .padding(.horizontal, 12)
            .frame(height: 40)
            .background(.fill.tertiary, in: RoundedRectangle(cornerRadius: 12))
            .contentShape(Rectangle())
            .onTapGesture { searchOn = true }
            if searchOn || !search.isEmpty {
                Button("Cancel") {
                    search = ""
                    searchOn = false
                }
            } else {
                Button {
                    choosingView = true
                } label: {
                    Image(systemName: "line.3.horizontal.decrease").font(.body.weight(.medium)).frame(width: 40, height: 40)
                }
                .accessibilityLabel("View")
            }
        }
    }

    /// Which fleet is shown, with the others a tap away: only when the phone is signed in to several.
    private var fleets: some View {
        let others = model.waiting.values.reduce(0, +)
        return Menu {
            Picker("Fleet", selection: Binding(get: { model.current?.id ?? "" }, set: { id in
                if let account = model.accounts.first(where: { $0.id == id }) { model.show(account) }
            })) {
                ForEach(model.accounts) { account in
                    let n = model.waiting[account.id] ?? 0
                    Text(n > 0 ? "\(account.host) · \(n) waiting" : account.host).tag(account.id)
                }
            }
        } label: {
            Text((model.current?.host.first).map { String($0).uppercased() } ?? "F")
                .font(.subheadline.weight(.semibold))
                .frame(width: 40, height: 40)
                .background(.fill.tertiary, in: RoundedRectangle(cornerRadius: 12))
                .overlay(alignment: .topTrailing) {
                    // Something waits on the person in a fleet that isn't the one shown.
                    if others > 0 { MarkView(mark: .needsYou, size: 9).offset(x: 3, y: -3) }
                }
        }
        .accessibilityLabel("Fleet")
        .accessibilityValue(model.current?.host ?? "")
    }

    /// The section a dragged session is held over.
    @State private var target: String?
    /// Restart sessions on a node's heading (sc-10469): the one being confirmed, and what each start said, for a while.
    @State private var restartAsk: RestartAsk?
    @State private var restartSaid: [String: String] = [:]

    struct RestartAsk: Identifiable {
        var node: String
        var needed: Bool
        var count: Int
        var id: String { "\(node):\(needed)" }
    }

    /// The running Claude Code and Codex sessions of a node's section, and those of them that need a restart, when
    /// sessions are grouped by node and it's linked.
    private func agents(_ section: SessionSection) -> (all: Int, needing: Int)? {
        guard model.settings.grouping == .node, let title = section.title,
              model.fleet.nodes.first(where: { $0.name == title })?.online == true else { return nil }
        let agents = section.sessions.filter { $0.running && ["claude", "codex"].contains($0.harness ?? "") }
        return agents.isEmpty ? nil : (agents.count, agents.filter { !$0.restartNeeded.isEmpty }.count)
    }

    private func restartNode(_ ask: RestartAsk) {
        Task {
            restartSaid[ask.node] = await model.restartNode(ask.node, needed: ask.needed)
            try? await Task.sleep(for: .seconds(6))
            restartSaid[ask.node] = nil
        }
    }

    /// Stop restarting on a node's heading (sc-10491): only for whoever started it; the session under way finishes.
    private func stopRestart(_ node: String) {
        Task {
            restartSaid[node] = await model.stopNodeRestart(node)
            try? await Task.sleep(for: .seconds(6))
            restartSaid[node] = nil
        }
    }

    /// Sessions dragged onto a section of the person's own groups (or onto the ungrouped ones) move there.
    private func drop(_ dropped: [String], on section: SessionSection) -> Bool {
        guard model.settings.grouping == .custom else { return false }
        let known = Set(model.fleet.sessions.map(\.address))
        let moving = dropped.filter { known.contains($0) && model.view.group(of: $0)?.id != section.group }
        guard !moving.isEmpty else { return false }
        model.changeView { view in
            for address in moving { view.move(address, to: section.group) }
        }
        target = nil
        return true
    }

    /// How many sessions need the person, are working, or have finished since they looked.
    private var counts: some View {
        let marks = model.fleet.sessions.filter(\.running)
            .map { statusMark($0, now: now, justFinished: model.settings.justFinished) }
        let all: [(StatusMark, String, Int)] = [
            (.needsYou, "Need you", marks.count { $0 == .needsYou }),
            (.working, "Working", marks.count { $0 == .working }),
            (.unread, "Finished", marks.count { $0 == .unread || $0 == .justFinished }),
        ]
        return HStack(spacing: 0) {
            ForEach(all, id: \.1) { mark, title, n in
                HStack(spacing: 6) {
                    MarkView(mark: mark, size: 8)
                    Text("\(n)").font(.subheadline.weight(.semibold)).monospacedDigit()
                        .foregroundStyle(n == 0 ? .tertiary : .primary)
                    Text(title).font(.caption).foregroundStyle(.secondary).lineLimit(1)
                }
                .frame(maxWidth: .infinity)
                .accessibilityElement(children: .combine)
            }
        }
        // As far from the first heading under it as from the search box above it: the list's own space before a
        // heading is taken back.
        .padding(.top, 9)
        .padding(.bottom, -5)
    }

    /// What every session said, searched for the text in the box: on asking, never as it's typed (the fleet takes
    /// ten searches a minute).
    @ViewBuilder private var transcripts: some View {
        let text = search.trimmingCharacters(in: .whitespacesAndNewlines)
        if TranscriptSearch.problem(with: text) == nil || found?.text == text {
            Section {
                if let found, found.text == text {
                    if let problem = found.problem {
                        Text(problem).foregroundStyle(.secondary)
                    } else if let answer = found.answer {
                        if answer.hits.isEmpty { Text("Nothing found").foregroundStyle(.secondary) }
                        let terms = TranscriptSearch.terms(text)
                        ForEach(answer.hits) { hit in
                            let session = model.session(hit.session)
                            Button {
                                model.reach = Reach(session: hit.session, agent: hit.agentId, offset: hit.offset)
                                open = hit.session
                            } label: {
                                HitRow(hit: hit, name: hit.tab ?? session?.name ?? String(hit.sessionId.prefix(8)), terms: terms, gone: session == nil)
                            }
                            .buttonStyle(.plain)
                            .disabled(session == nil)
                        }
                    } else {
                        HStack {
                            ProgressView()
                            Spacer()
                        }
                    }
                } else {
                    Button {
                        searchTranscripts()
                    } label: {
                        Label("Search transcripts", systemImage: "text.magnifyingglass")
                    }
                }
            } header: {
                Text("Transcripts")
            } footer: {
                if let answer = found?.answer, found?.text == text { SearchNotes(answer: answer) }
            }
        }
    }

    private func searchTranscripts() {
        let text = search.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty, found?.text != text || found?.problem != nil else { return }
        if let problem = TranscriptSearch.problem(with: text) {
            found = Found(text: text, problem: problem)
            return
        }
        found = Found(text: text)
        Task {
            var answer = Found(text: text)
            do throws(APIError) {
                answer.answer = try await model.search(text)
            } catch {
                answer.problem = Found.words(error)
            }
            if found?.text == text { found = answer }
        }
    }

    var body: some View {
        let typed = !search.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        // From the moment the box is tapped: the sessions come up under it, with nothing between.
        let searching = typed || searchOn
        let sections = searched(model.sections, for: search)
        return NavigationStack(path: Place.path($open)) {
            List {
                if model.link == .waiting || model.link == .signedOut {
                    Label(
                        model.link == .signedOut ? "This device was removed" : "Waiting for network…",
                        systemImage: model.link == .signedOut ? "person.crop.circle.badge.xmark" : "wifi.slash"
                    )
                    .font(.footnote)
                    .foregroundStyle(.secondary)
                }
                if model.loaded && !model.sections.isEmpty && !searching {
                    Section { counts }
                        .listRowInsets(EdgeInsets())
                        .listRowBackground(Color.clear)
                        .listSectionSpacing(.compact)
                }
                ForEach(sections) { section in
                    let key = "\(model.settings.grouping.rawValue):\(section.id)"
                    // A search looks inside folded sections too.
                    let folded = section.title != nil && model.settings.collapsed.contains(key) && !typed
                    Section {
                        ForEach(folded ? [] : section.sessions) { session in
                            NavigationLink(value: session.id) {
                                SessionRow(session: session, now: now, showsNode: model.settings.grouping == .none)
                            }
                            .listRowInsets(Measure.rowInsets(model.settings.size == .compact))
                            .draggable(session.address)
                            .dropDestination(for: String.self) { dropped, _ in drop(dropped, on: section) }
                            .contextMenu {
                                Button {
                                    iconFor = session
                                } label: {
                                    Label("Icon", systemImage: "app.badge")
                                }
                                if model.settings.grouping == .custom, !model.view.groups.isEmpty {
                                    let address = session.address
                                    let current = model.view.group(of: address)?.id
                                    Menu {
                                        ForEach(model.view.groups) { group in
                                            Button {
                                                model.changeView { $0.move(address, to: group.id) }
                                            } label: {
                                                if group.id == current { Label(group.label, systemImage: "checkmark") } else { Text(group.label) }
                                            }
                                        }
                                        if current != nil {
                                            Divider()
                                            Button("Ungrouped") { model.changeView { $0.move(address, to: nil) } }
                                        }
                                    } label: {
                                        Label("Move to group", systemImage: "folder")
                                    }
                                }
                            } preview: {
                                // The row itself, drawn for the menu: the list's own cell isn't lifted, so its
                                // background doesn't flash as the menu opens.
                                SessionRow(session: session, now: now, showsNode: model.settings.grouping == .none)
                                    .padding(.horizontal, 16)
                                    .padding(.vertical, 10)
                                    .frame(width: 340, alignment: .leading)
                                    .environment(model)
                            }
                            .swipeActions(edge: .leading) {
                                // Read and unread are about a finished turn: a session that's working, or one
                                // waiting on the person, has neither.
                                let mark = statusMark(session, now: now, justFinished: model.settings.justFinished)
                                if mark != .working && mark != .needsYou {
                                Button {
                                    model.mark(session, read: session.mark.unread)
                                } label: {
                                    Label(
                                        session.mark.unread ? "Read" : "Unread",
                                        systemImage: session.mark.unread ? "circle" : "circle.fill")
                                }
                                .tint(Color(model.settings.colour(of: .unread, dark: scheme == .dark)))
                                }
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
                        if let title = section.title {
                            Button {
                                if folded { model.settings.collapsed.remove(key) } else { model.settings.collapsed.insert(key) }
                            } label: {
                                HStack(spacing: 6) {
                                    Image(systemName: "chevron.right")
                                        .font(.caption2.weight(.semibold))
                                        .rotationEffect(.degrees(folded ? 0 : 90))
                                    if let icon = section.icon { IconSquare(icon: icon, size: 18) }
                                    Text(title)
                                    Spacer()
                                    if let progress = restartSaid[title] ?? model.fleet.nodes.first(where: { $0.name == title })?.restarting?.words(name: { id in
                                        section.sessions.first(where: { $0.sessionId == id }).map(\.name)
                                    }) {
                                        Text(progress).font(.footnote).foregroundStyle(.secondary).lineLimit(1)
                                    }
                                    if folded {
                                        // Folded shut, it still says how much is in it and whether anything waits.
                                        if section.sessions.contains(where: { $0.status == .blocked }) {
                                            MarkView(mark: .needsYou, size: 9)
                                        }
                                        Text("\(section.sessions.count)").monospacedDigit()
                                    }
                                }
                                .contentShape(Rectangle())
                            }
                            .buttonStyle(.plain)
                            .contextMenu {
                                if model.fleet.nodes.first(where: { $0.name == title })?.restarting?.canStop == true {
                                    Button {
                                        stopRestart(title)
                                    } label: {
                                        Label("Stop restarting", systemImage: "stop.fill")
                                    }
                                } else if let a = agents(section) {
                                    if a.needing > 0 {
                                        Button {
                                            restartAsk = RestartAsk(node: title, needed: true, count: a.needing)
                                        } label: {
                                            Label("Restart the \(a.needing) that need it", systemImage: "arrow.clockwise")
                                        }
                                    }
                                    Button {
                                        restartAsk = RestartAsk(node: title, needed: false, count: a.all)
                                    } label: {
                                        Label("Restart all \(a.all) sessions", systemImage: "arrow.clockwise")
                                    }
                                }
                            }
                            .accessibilityHint(folded ? "Expand" : "Collapse")
                            .padding(.vertical, 4)
                            .background(
                                Color.accentColor.opacity(target == section.id ? 0.18 : 0),
                                in: RoundedRectangle(cornerRadius: 8)
                            )
                            .dropDestination(for: String.self) { dropped, _ in
                                drop(dropped, on: section)
                            } isTargeted: { over in
                                if over { target = section.id } else if target == section.id { target = nil }
                            }
                        }
                    }
                }
                if typed { transcripts }
                let offline = model.fleet.nodes.filter { $0.online == false }
                if !offline.isEmpty && !searching {
                    Section("Offline") {
                        ForEach(offline) { node in
                            Label(node.name, systemImage: "wifi.slash").foregroundStyle(.secondary)
                        }
                    }
                }
            }
            .listStyle(.insetGrouped)
            .overlay {
                if !model.loaded && model.link == .connecting {
                    ProgressView()
                } else if model.loaded && model.sections.isEmpty {
                    // What shows up here and how, with no picture (DESIGN.md's empty states).
                    ContentUnavailableView {
                        Text("Your sessions show up here")
                    } description: {
                        Text("Start one in your terminal on any of your computers.")
                    }
                } else if typed && sections.isEmpty && TranscriptSearch.problem(with: search) != nil {
                    ContentUnavailableView.search(text: search)
                }
            }
            .contentMargins(.top, 4, for: .scrollContent)
            .listMeasures(compact: model.settings.size == .compact)
            .scrollDismissesKeyboard(.immediately)
            .safeAreaInset(edge: .top, spacing: 0) { top }
            .toolbar(.hidden, for: .navigationBar)
            .navigationTitle("Sessions")
            // The hidden bar must not be a large-title one: that kind makes a pulled-down list settle in two steps.
            .navigationBarTitleDisplayMode(.inline)
            .alert(
                "Not saved",
                isPresented: Binding(get: { model.viewProblem != nil }, set: { if !$0 { model.viewProblem = nil } })
            ) {
                Button("OK", role: .cancel) {}
            } message: {
                Text(model.viewProblem ?? "")
            }
            .navigationDestination(for: String.self) { SessionView(id: $0) }
            // Set from the list, by where the person is going: the tabs come back as the conversation slides away,
            // not after it has gone.
            .toolbar(open.isEmpty ? .visible : .hidden, for: .tabBar)
            .sheet(item: $iconFor) { session in
                let address = session.address
                let rest = model.fleet.sessions.filter { $0.address != address }
                let own = model.settings.imageIcons[address].map { IconChoice(image: $0) } ?? model.view.icons[address].map { IconChoice(icon: $0) }
                IconEditor(title: session.name, icon: own, others: rest.map(\.name)) { icon in
                    model.setIcon(icon, for: [address])
                } saveOthers: { part, icon in
                    let to = rest.filter { $0.name.range(of: part, options: [.caseInsensitive, .diacriticInsensitive]) != nil }
                    model.setIcon(icon, for: to.map(\.address))
                }
            }
            .sheet(isPresented: $choosingView) { ViewSheet().presentationDetents([.medium, .large]) }
            .confirmationDialog(
                restartAsk.map { "Restart \($0.count == 1 ? "1 session" : "\($0.count) sessions") on \($0.node)?" } ?? "",
                isPresented: Binding(get: { restartAsk != nil }, set: { if !$0 { restartAsk = nil } }),
                titleVisibility: .visible, presenting: restartAsk
            ) { ask in
                Button("Restart") { restartNode(ask) }
            } message: { _ in
                Text("Each closes and comes back in its tab, one at a time. A working one waits for its turn to end.")
            }
            .onChange(of: search) { if search.isEmpty { found = nil } }
            // "Just finished" ends by the clock, not by anything the control plane sends.
            .task {
                while !Task.isCancelled {
                    try? await Task.sleep(for: .seconds(10))
                    now = DisplayClock.now
                }
            }
        }
    }
}

/// A search of the transcripts, for the text it was asked for.
private struct Found {
    var text: String
    var answer: TranscriptSearch?
    var problem: String?

    static func words(_ error: APIError) -> String {
        switch error {
        case .tooManyRequests: "Ten searches a minute at most. Try again in a moment."
        case .notFound: "This fleet's control plane doesn't search transcripts yet."
        case .unreachable: "Couldn't reach the fleet."
        case .refused(let why), .conflict(let why): why
        case .signedOut: "This device was removed."
        case .nodeOffline, .server: "The search failed. Try again in a moment."
        case .unreadable: "The answer couldn't be read."
        }
    }
}

/// One place a search found: whose transcript, when, and the words around it, all as plain text.
private struct HitRow: View {
    let hit: TranscriptSearch.Hit
    let name: String
    let terms: [String]
    /// Its session isn't in the fleet any more, so it can't be opened here.
    let gone: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: 3) {
            HStack(spacing: 5) {
                if let icon { Image(systemName: icon).font(.caption).foregroundStyle(.secondary).accessibilityHidden(true) }
                Text(verbatim: name).font(.subheadline.weight(.semibold)).foregroundStyle(.primary).lineLimit(1)
                Text(verbatim: hit.agentId == nil ? "@\(hit.node)" : "@\(hit.node) · subagent")
                    .font(.subheadline).foregroundStyle(.secondary).lineLimit(1)
                Spacer(minLength: 6)
                if let at = hit.timestamp {
                    Text(shortly(at))
                        .font(.caption).foregroundStyle(.secondary).monospacedDigit()
                }
                if !gone { Image(systemName: "chevron.right").font(.caption.weight(.semibold)).foregroundStyle(.tertiary) }
            }
            Text(excerpt).font(.subheadline).foregroundStyle(.secondary).lineLimit(4)
        }
        .padding(.vertical, 2)
        .contentShape(Rectangle())
        .opacity(gone ? 0.6 : 1)
        .accessibilityElement(children: .combine)
    }

    private var icon: String? {
        switch hit.kind {
        case "user": "person.fill"
        case "peer": "arrow.left.arrow.right"
        case "assistant": "sparkle"
        case "tool", "result": "wrench.and.screwdriver"
        default: nil
        }
    }

    /// The excerpt as written, never read as markup, with the words searched for in bold.
    private var excerpt: AttributedString {
        let text = hit.excerpt.replacingOccurrences(of: "\n", with: " ")
        var out = AttributedString(text)
        for range in TranscriptSearch.matches(of: terms, in: text) {
            guard let at = Range(range, in: out) else { continue }
            out[at].foregroundColor = .primary
            out[at].font = .subheadline.weight(.semibold)
        }
        return out
    }
}

/// What a search couldn't cover, never left out: nodes not searched, nodes still indexing, and more hits than shown.
private struct SearchNotes: View {
    let answer: TranscriptSearch

    var body: some View {
        let notes = lines
        if !notes.isEmpty {
            VStack(alignment: .leading, spacing: 4) {
                ForEach(notes, id: \.self) { Text(verbatim: $0) }
            }
        }
    }

    private var lines: [String] {
        var out: [String] = []
        if !answer.missing.isEmpty {
            out.append("Not searched: \(answer.missing.map { "\($0.node) (\($0.why))" }.joined(separator: ", ")).")
        }
        if !answer.indexing.isEmpty {
            out.append("Still indexing, so searched newest first rather than ranked: \(answer.indexing.joined(separator: ", ")).")
        }
        if answer.partial { out.append("There's more: add words to narrow it down.") }
        return out
    }
}

struct SessionRow: View {
    @Environment(AppModel.self) private var model
    let session: Session
    let now: Date
    let showsNode: Bool

    var body: some View {
        let mark = statusMark(session, now: now, justFinished: model.settings.justFinished)
        let compact = model.settings.size == .compact
        let icon = model.icon(of: session)
        // With an icon, the mark and the icon sit at the row's middle, the icon as tall as the row's two lines.
        return HStack(alignment: icon == nil ? .firstTextBaseline : .center, spacing: Measure.rowGap(compact)) {
            MarkView(mark: mark, size: Measure.mark(compact)).alignmentGuide(.firstTextBaseline) { $0[.bottom] - 3 }
            if let icon { IconView(choice: icon, size: compact ? 34 : 40) }
            VStack(alignment: .leading, spacing: Measure.lineGap(compact)) {
                HStack(alignment: .firstTextBaseline) {
                    Text(session.name)
                        .font(Measure.name(compact).weight(mark == .unread || mark == .needsYou || mark == .justFinished ? .semibold : .regular))
                        .lineLimit(1)
                    if session.mark.muted {
                        Image(systemName: "bell.slash.fill").font(.caption2).foregroundStyle(.tertiary)
                    }
                    Spacer(minLength: 8)
                    if let changed = session.changedAt {
                        Text(shortly(changed))
                            .font(.caption).foregroundStyle(.tertiary).monospacedDigit()
                    }
                }
                if let line = session.summary ?? (showsNode ? nil : session.cwd.map { homeAsTilde($0, user: model.user(of: session)) }) {
                    Text(line).font(Measure.detail(compact)).foregroundStyle(.secondary).lineLimit(compact ? 1 : 2)
                }
                if showsNode {
                    Text(session.node).font(.caption).foregroundStyle(.tertiary)
                }
                if let pause = session.pausedForUsage {
                    HStack(spacing: 4) {
                        Image(systemName: "pause.circle.fill")
                        Text(paused(pause))
                    }
                    .font(.caption).foregroundStyle(.orange)
                    .accessibilityElement(children: .combine)
                }
            }
        }
        .padding(.vertical, Measure.rowPadding(compact))
    }
}

/// A paused session's line: that usage ran low, and when it carries on if the fleet can tell.
func paused(_ pause: Session.UsagePause, now: Date = DisplayClock.now) -> String {
    guard let resumes = pause.resumes, resumes > now else { return "Paused: usage is low" }
    let sameDay = Calendar.current.isDate(resumes, inSameDayAs: now)
    let when = resumes.formatted(sameDay ? .dateTime.hour().minute() : .dateTime.weekday(.abbreviated).hour().minute())
    return "Paused for usage until \(when)"
}

/// Grouping and order for Sessions, kept on the phone. The tick moves at once, from the sheet's own state; the
/// list behind it is rearranged a moment later, so a tap never waits for it.
private struct ViewSheet: View {
    @Environment(AppModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    @State private var grouping = Grouping.machine
    @State private var order = SessionOrder.manager

    var body: some View {
        NavigationStack {
            Form {
                Section("Group by") {
                    choice("Machine", grouping == .machine) { grouping = .machine }
                    choice("Node", grouping == .node) { grouping = .node }
                    choice("None", grouping == .none) { grouping = .none }
                    choice("Custom", grouping == .custom) { grouping = .custom }
                    if grouping == .custom {
                        NavigationLink("Groups") { GroupsEditor() }
                    }
                }
                Section("Order") {
                    choice("Default", order == .manager) { order = .manager }
                    choice("Recently updated", order == .recent) { order = .recent }
                    choice("Alphabetical", order == .alphabetical) { order = .alphabetical }
                }
                Section {
                    NavigationLink("Status marks") { MarkSettings() }
                    NavigationLink("Icons") { IconSettings() }
                }
            }
            .navigationTitle("View")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar { ToolbarItem(placement: .confirmationAction) { Button("Done") { dismiss() } } }
        }
        .onAppear {
            grouping = model.settings.grouping
            order = model.settings.order
        }
        .onChange(of: grouping) { apply() }
        .onChange(of: order) { apply() }
    }

    private func choice(_ title: String, _ chosen: Bool, _ choose: @escaping () -> Void) -> some View {
        Button(action: choose) {
            HStack {
                Text(title).foregroundStyle(.primary)
                Spacer()
                if chosen { Image(systemName: "checkmark").fontWeight(.semibold) }
            }
            .contentShape(Rectangle())
        }
        .accessibilityAddTraits(chosen ? .isSelected : [])
    }

    private func apply() {
        let (grouping, order) = (grouping, order)
        Task {
            // After the tick has been drawn.
            try? await Task.sleep(for: .milliseconds(60))
            model.settings.grouping = grouping
            model.settings.order = order
        }
    }
}
