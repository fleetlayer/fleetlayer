import FleetlayerCore
import PhotosUI
import SwiftUI
import UniformTypeIdentifiers

/// One session: its conversation, what it's asking, and a box to say something.
struct SessionView: View {
    @Environment(AppModel.self) private var model
    let id: String
    @State private var looking: ToolRow?
    /// The subagent whose conversation is shown; nil: the session's own.
    @State private var agent: String?
    @State private var choosingAgent = false
    /// The reader has scrolled away from the newest message.
    @State private var away = false
    /// Raised to bring the list back to the newest message.
    @State private var jump = 0
    @State private var barHeight: CGFloat = 0
    /// A search's hit to bring into view.
    @State private var reveal: (id: String, count: Int)?
    /// What a Restart from the menu did, shown for a few seconds (sc-10353).
    @State private var restartSaid: String?

    var body: some View {
        if let session = model.session(id) {
            content(session)
        } else {
            ContentUnavailableView("This session is gone", systemImage: "terminal")
        }
    }

    private func content(_ session: Session) -> some View {
        let agent = agent
        let conversation = model.conversation(session, agent: agent)
        let entries = Perf.time("entries") { model.entries(session, agent: agent) }
        let user = model.user(of: session)
        let agents = model.subagents[session.id] ?? []
        return ChatList(entries: entries, animated: !model.settings.still, away: $away, jump: jump, reveal: reveal, bar: barHeight, nearTop: { Task { await model.older(session, agent: agent) } }) { entry in
            EntryView(entry: entry, session: session, agent: agent, user: user, conversation: conversation, look: { looking = $0 })
                .environment(model)
        }
        .id(agent ?? "")
        .overlay(alignment: .top) {
            if model.settings.debug {
                let t = conversation.timeline
                Text("\(t.items.count) items · newest \(t.items.last?.id.description ?? "none") · \(t.hasOlder ? "more above" : "from the start") · heard \(conversation.heardAt.map { $0.formatted(date: .omitted, time: .standard) } ?? "never")\(conversation.took.map { " in \(Int($0 / .milliseconds(1))) ms" } ?? "")\(conversation.problem.map { " · \($0)" } ?? "")")
                    .font(.caption2.monospaced())
                    .padding(.horizontal, 8)
                    .padding(.vertical, 4)
                    .background(.thinMaterial, in: RoundedRectangle(cornerRadius: 6))
                    .padding(.top, 4)
                    .allowsHitTesting(false)
            }
        }
        .overlay {
            if entries.isEmpty {
                if let problem = conversation.problem {
                    ContentUnavailableView(problem, systemImage: "exclamationmark.triangle")
                } else if let missing = session.missingPlugin {
                    ContentUnavailableView {
                        Label("Its machine has no plugin for it", systemImage: "exclamationmark.triangle")
                    } description: {
                        Text(missing)
                    }
                } else if !session.hasTranscript {
                    ContentUnavailableView("Its conversation stays in its terminal", systemImage: "terminal")
                } else if !conversation.loaded {
                    Placeholder()
                }
            }
        }
        .overlay(alignment: .bottomTrailing) {
            if away {
                Button {
                    jump += 1
                } label: {
                    Image(systemName: "chevron.down").font(.system(size: 15, weight: .semibold))
                        .foregroundStyle(Color(.label))
                        .frame(width: 38, height: 38)
                        .background(.regularMaterial, in: Circle())
                        .overlay(Circle().strokeBorder(.separator.opacity(0.6), lineWidth: 0.5))
                        .shadow(color: .black.opacity(0.18), radius: 4, y: 1)
                }
                .buttonStyle(.plain)
                .padding(.trailing, 12)
                .padding(.bottom, 10)
                .transition(.opacity.combined(with: .scale(scale: 0.8)))
                .accessibilityLabel("Latest message")
            }
        }
        .animation(.easeOut(duration: 0.15), value: away)
        .overlay(alignment: .topTrailing) {
            if let said = restartSaid {
                Text(said).font(.caption).foregroundStyle(.secondary).lineLimit(2)
                    .padding(.horizontal, 10)
                    .padding(.vertical, 5)
                    .background(.bar, in: Capsule())
                    .overlay(Capsule().strokeBorder(.separator.opacity(0.6), lineWidth: 0.5))
                    .padding(.top, 6)
                    .padding(.trailing, 16)
            }
        }
        .safeAreaInset(edge: .bottom, spacing: 0) {
            VStack(spacing: 0) {
                // Only while some are at work, or while one's conversation is open: the finished ones are in the menu.
                if agents.contains(where: { $0.running(now: DisplayClock.now) }) || agent != nil { agentBar(agents) }
                // A subagent's conversation is only read.
                if agent == nil { Composer(session: session) { jump += 1 }.id(session.address) }
            }
            .background(.bar)
            .background {
                GeometryReader { bar in
                    Color.clear
                        .onAppear { barHeight = bar.size.height }
                        .onChange(of: bar.size.height) { barHeight = bar.size.height }
                }
            }
        }
        .sheet(isPresented: $choosingAgent) {
            AgentList(agents: agents, chosen: agent) { self.agent = $0 }
        }
        .navigationTitle(session.name)
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItem(placement: .principal) {
                HStack(spacing: 7) {
                    MarkView(mark: statusMark(session, now: DisplayClock.now, justFinished: nil), size: 9)
                    Text(session.name).font(.headline).lineLimit(1)
                }
            }
            ToolbarItem(placement: .topBarTrailing) {
                @Bindable var model = model
                Menu {
                    Toggle("Expand tool calls", isOn: $model.settings.expandTools)
                    if !agents.isEmpty {
                        Button("Subagents (\(agents.count))", systemImage: "arrow.triangle.branch") { choosingAgent = true }
                    }
                    if session.running, ["claude", "codex"].contains(session.harness ?? "") {
                        Button(session.restartNeeded.isEmpty ? "Restart" : "Restart (update waiting)", systemImage: "arrow.clockwise") {
                            Task {
                                restartSaid = await model.restart(session)
                                try? await Task.sleep(for: .seconds(4))
                                restartSaid = nil
                            }
                        }
                    }
                } label: {
                    Image(systemName: "ellipsis.circle")
                }
            }
        }
        .sheet(item: $looking) { ToolDetail(session: session, agent: agent, tool: $0, user: user) }
        .task(id: "\(session.id)#\(agent ?? "")") { await follow(session, agent) }
        .task(id: model.reach) { await reach(session) }
    }

    /// Brings a search's hit into view: its conversation (a subagent's, if it's there), older pages until the hit's
    /// line is held, then the row it's in.
    private func reach(_ session: Session) async {
        guard let place = model.reach, place.session == session.id else { return }
        if agent != place.agent { agent = place.agent }
        let conversation = model.conversation(session, agent: place.agent)
        let give = Date.now.addingTimeInterval(20)
        while !conversation.loaded, conversation.problem == nil, Date.now < give {
            try? await Task.sleep(for: .milliseconds(100))
            if Task.isCancelled { return }
        }
        while conversation.timeline.hasOlder, (conversation.timeline.oldest ?? 0) > place.offset, Date.now < give {
            let before = conversation.timeline.oldest
            await model.older(session, agent: place.agent)
            if Task.isCancelled { return }
            // Another load was under way: wait for it rather than asking again at once.
            if conversation.timeline.oldest == before { try? await Task.sleep(for: .milliseconds(150)) }
        }
        model.reach = nil
        let entries = model.entries(session, agent: place.agent)
        var target: String?
        for entry in entries {
            guard case .row(let row) = entry.kind else { continue }
            if row.start <= place.offset { target = entry.id } else { break }
        }
        // Drawn first, then moved to.
        try? await Task.sleep(for: .milliseconds(50))
        if let target { reveal = (target, (reveal?.count ?? 0) + 1) }
    }

    /// Which conversation is shown and how many subagents there are; opens the list of them.
    private func agentBar(_ agents: [Subagent]) -> some View {
        let running = agents.count { $0.running(now: DisplayClock.now) }
        let shown = agent.flatMap { id in agents.first { $0.agentId == id } }
        return HStack(spacing: 10) {
            Button {
                choosingAgent = true
            } label: {
                HStack(spacing: 6) {
                    Image(systemName: "arrow.triangle.branch").font(.caption)
                    Text(shown?.name ?? "main").fontWeight(.medium).lineLimit(1)
                    Text(running > 0 ? "· \(running) subagent\(running == 1 ? "" : "s") running" : "· subagent")
                        .foregroundStyle(.secondary).lineLimit(1).layoutPriority(1)
                    Image(systemName: "chevron.up").font(.caption2).foregroundStyle(.secondary)
                }
                .font(.footnote)
                .frame(maxWidth: .infinity, alignment: .leading)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            if agent != nil {
                Button("main") { agent = nil }.buttonStyle(.bordered).controlSize(.mini)
            }
        }
        .padding(.horizontal, 16)
        // The composer under it brings its own space above, so less below here keeps the line centred.
        .padding(.top, 11)
        .padding(.bottom, agent == nil ? 3 : 11)
    }

    /// Keeps the conversation up to date while it's on screen: quickly while the session works, slowly otherwise.
    private func follow(_ session: Session, _ agent: String?) async {
        if session.mark.unread { model.mark(session, read: true) }
        model.tidySent()
        let conversation = model.conversation(session, agent: agent)
        var backoff = Backoff()
        var round = 0
        while !Task.isCancelled {
            // Which subagents there are changes slowly: asked on opening and every few rounds after.
            if round % 5 == 0 { Task { await model.loadSubagents(session) } }
            round += 1
            do throws(APIError) {
                try await model.refresh(session, agent: agent)
                // Reading the newest: what's far above isn't held on to. Scrolled up, everything stays.
                if !away { conversation.timeline.trim(over: 600, to: 300) }
                backoff.succeeded()
                let working = model.session(id)?.status == .working
                try? await Task.sleep(for: .seconds(working ? 1.5 : 4))
            } catch {
                if Task.isCancelled { return }
                conversation.problem =
                    switch error {
                    case .nodeOffline: "Its machine is offline"
                    // Its machine has no plugin for it: the view says so, and how to fix it
                    case .refused, .notFound: model.session(session.id)?.missingPlugin == nil ? "Its transcript can't be read" : nil
                    default: nil
                    }
                try? await Task.sleep(for: .seconds(backoff.next(jitter: .random(in: 0...1))))
            }
        }
    }
}

extension ToolRow: @retroactive Identifiable {
    public var id: String { call.id.description }
}

/// A session's conversations: its own first, then its subagents, the running ones on top.
private struct AgentList: View {
    @Environment(\.dismiss) private var dismiss
    let agents: [Subagent]
    let chosen: String?
    let choose: (String?) -> Void
    @State private var search = ""

    var body: some View {
        let now = DisplayClock.now
        let found = subagentOrder(agents, now: now).filter {
            search.isEmpty || $0.name.localizedCaseInsensitiveContains(search) || ($0.kind ?? "").localizedCaseInsensitiveContains(search)
        }
        NavigationStack {
            List {
                if search.isEmpty {
                    row(nil, "main", nil, state: nil)
                }
                ForEach(found) { agent in
                    row(agent.agentId, agent.name, detail(agent, now), state: agent.running(now: now))
                }
            }
            .searchable(text: $search)
            .navigationTitle("Subagents")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar { ToolbarItem(placement: .confirmationAction) { Button("Done") { dismiss() } } }
        }
        .presentationDetents([.medium, .large])
    }

    private func detail(_ agent: Subagent, _ now: Date) -> String {
        let kind = agent.description == nil ? nil : agent.kind
        let when = parseTime(agent.updatedAt).map { RelativeDateTimeFormatter().localizedString(for: $0, relativeTo: now) }
        return [kind, agent.running(now: now) ? "running" : when].compactMap { $0 }.joined(separator: " · ")
    }

    private func row(_ id: String?, _ name: String, _ detail: String?, state: Bool?) -> some View {
        Button {
            choose(id)
            dismiss()
        } label: {
            HStack(spacing: 11) {
                switch state {
                case true?: MarkView(mark: .working, size: 10)
                case false?: MarkView(mark: .read, size: 10)
                case nil: Image(systemName: "bubble.left").font(.caption).frame(width: 10)
                }
                VStack(alignment: .leading, spacing: 2) {
                    Text(name).foregroundStyle(.primary).lineLimit(2)
                    if let detail, !detail.isEmpty { Text(detail).font(.caption).foregroundStyle(.secondary) }
                }
                Spacer(minLength: 0)
                if id == chosen { Image(systemName: "checkmark").fontWeight(.semibold) }
            }
            .contentShape(Rectangle())
        }
    }
}

/// Shown for the moment before anything is known about a conversation: never a blank screen.
private struct Placeholder: View {
    var body: some View {
        VStack(alignment: .leading, spacing: 18) {
            Spacer()
            ForEach([0.7, 0.9, 0.5, 0.8], id: \.self) { width in
                RoundedRectangle(cornerRadius: 8).fill(.fill.tertiary).frame(height: 44)
                    .containerRelativeFrame(.horizontal) { length, _ in length * width }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(16)
        .accessibilityLabel("Loading")
    }
}

private struct EntryView: View {
    @Environment(AppModel.self) private var model
    let entry: ChatEntry
    let session: Session
    let agent: String?
    let user: String?
    let conversation: Conversation
    let look: (ToolRow) -> Void

    var body: some View {
        switch entry.kind {
        case .row(let row):
            // The session's copy of a message sent from here with pictures: the pictures stay over it. Its files show
            // as the phone sent them, and any other message's as its node named them.
            let mine = entry.id.hasPrefix("sent-") ? model.sent.first { $0.id == entry.id.dropFirst(5) } : nil
            let own = mine?.images ?? []
            let ownFiles = mine?.files ?? []
            let named: [String] = { if case .item(let item, _) = row, item.kind == .user { return sentFiles(item.text ?? "") } else { return [] } }()
            if own.isEmpty && ownFiles.isEmpty && named.isEmpty {
                line(row)
            } else {
                VStack(alignment: .trailing, spacing: 5) {
                    OutgoingRow(names: own).frame(maxWidth: .infinity, alignment: .trailing)
                    FileRows(files: ownFiles, names: named).frame(maxWidth: .infinity, alignment: .trailing)
                    line(row)
                }
            }
        case .mine(let message, let state): MineView(message: message, state: state)
        case .queued(let text, let last, let images, let files):
            // One sent from this phone can be taken back and changed.
            QueuedView(
                session: session, text: text, last: last, images: images, files: files,
                id: entry.id.hasPrefix("sent-") ? String(entry.id.dropFirst(5)) : nil)
        case .prompt(let prompt): PromptView(session: session, prompt: prompt)
        case .working: WorkingLine()
        case .older:
            ProgressView().frame(maxWidth: .infinity).opacity(conversation.loadingOlder ? 1 : 0)
        }
    }

    @ViewBuilder
    private func line(_ row: TimelineRow) -> some View {
        switch row {
        case .item(let item, _): ItemView(item: item, user: user, session: session, agent: agent)
        case .fold(let fold):
            Button {
                if conversation.open.contains(row.id) { conversation.open.remove(row.id) } else { conversation.open.insert(row.id) }
            } label: {
                HStack(spacing: 6) {
                    Image(systemName: "chevron.right")
                        .font(.caption2.weight(.semibold))
                        .rotationEffect(.degrees(fold.expanded ? 90 : 0))
                    Text(fold.summary + (fold.seconds.map { " · \(duration($0))" } ?? ""))
                }
                .font(.footnote)
                .foregroundStyle(.secondary)
                .frame(maxWidth: .infinity, alignment: .leading)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            // With every run open by the setting, the row is a heading, not a switch.
            .disabled(model.settings.expandTools)
        case .tool(let tool):
            Button {
                look(tool)
            } label: {
                HStack(alignment: .firstTextBaseline, spacing: 8) {
                    Image(systemName: tool.result == nil ? "circle.dotted" : tool.failed ? "xmark.circle" : "checkmark.circle")
                        .foregroundStyle(tool.failed ? AnyShapeStyle(.red) : AnyShapeStyle(.secondary))
                    VStack(alignment: .leading, spacing: 2) {
                        Text(tool.call.tool?.label ?? "Tool").font(.footnote.weight(.medium))
                        if let summary = tool.call.tool?.summary, !summary.isEmpty {
                            Text(homeAsTilde(summary, user: user)).font(.caption.monospaced()).foregroundStyle(.secondary).lineLimit(3)
                        }
                    }
                    Spacer(minLength: 0)
                    if let s = tool.seconds { Text(duration(s)).font(.caption).foregroundStyle(.tertiary).monospacedDigit() }
                    Image(systemName: "chevron.right").font(.caption2).foregroundStyle(.tertiary)
                }
                .padding(.leading, 14)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
        }
    }

    private func duration(_ seconds: Int) -> String {
        seconds < 60 ? "\(seconds)s" : "\(seconds / 60)m \(seconds % 60)s"
    }
}

/// A bubble for what a person said: the same whether it's a message just sent from here or the session's copy.
private struct Bubble: View {
    let text: String
    var from: String?
    var quiet = false

    var body: some View {
        VStack(alignment: .trailing, spacing: 3) {
            if let from { Text(from).font(.caption).foregroundStyle(.secondary) }
            Text(text)
                .textSelection(.enabled)
                .padding(.horizontal, 13)
                .padding(.vertical, 9)
                .background(
                    quiet ? AnyShapeStyle(.fill.tertiary) : AnyShapeStyle(Color.accentColor.opacity(0.18)),
                    in: RoundedRectangle(cornerRadius: 17))
        }
        .frame(maxWidth: .infinity, alignment: .trailing)
        .padding(.leading, 44)
    }
}

private struct ItemView: View {
    let item: TimelineItem
    let user: String?
    let session: Session
    let agent: String?

    var body: some View {
        switch item.kind {
        case .user:
            // Only pictures or files, with no words: no empty bubble under them.
            if !item.said.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || item.speaker != nil {
                Bubble(text: item.said, from: item.speaker?.name)
            }
        case .peer: Bubble(text: item.text ?? "", from: item.from, quiet: true)
        case .assistant:
            let parts = Perf.time("message parts") { ShownImage.parts(of: item.text ?? "") }
            VStack(alignment: .leading, spacing: 10) {
                ForEach(Array(parts.enumerated()), id: \.offset) { _, part in
                    switch part {
                    case .text(let text):
                        Text(markdown(text))
                            .textSelection(.enabled)
                            .frame(maxWidth: .infinity, alignment: .leading)
                    case .image(let shown):
                        ChatImage(session: session, agent: agent, item: item.id, shown: shown)
                    }
                }
            }
        case .thought:
            Text(item.text ?? "").font(.footnote).italic().foregroundStyle(.tertiary)
                .frame(maxWidth: .infinity, alignment: .leading)
        case .notice:
            Text(item.text ?? "").font(.caption).foregroundStyle(.secondary).frame(maxWidth: .infinity)
        case .result, .tool, .other:
            Text(homeAsTilde(item.text ?? item.tool?.summary ?? "", user: user))
                .font(.caption.monospaced()).foregroundStyle(.secondary).lineLimit(6)
                .frame(maxWidth: .infinity, alignment: .leading)
        }
    }

    private func markdown(_ text: String) -> AttributedString {
        Perf.time("markdown") { parsed(text) }
    }

    /// Inline Markdown, with fenced code kept as it was written: its own lines, no language tag, nothing in it parsed.
    private func parsed(_ text: String) -> AttributedString {
        guard text.contains("```") else { return inline(text) }
        var out = AttributedString()
        var prose: [Substring] = []
        var code: [Substring]?
        func flush() {
            guard !prose.isEmpty else { return }
            out += inline(prose.joined(separator: "\n"))
            prose = []
        }
        for line in text.split(separator: "\n", omittingEmptySubsequences: false) {
            let fence = line.drop(while: { $0 == " " || $0 == "\t" }).hasPrefix("```")
            if let lines = code {
                guard fence else { code = lines + [line]; continue }
                var block = AttributedString(lines.joined(separator: "\n"))
                block.inlinePresentationIntent = .code
                out += block
                code = nil
                prose = [""]
            } else if fence {
                prose.append("")
                flush()
                code = []
            } else {
                prose.append(line)
            }
        }
        // A fence still open (the answer is still being written) shows what there is of it.
        if let lines = code {
            var block = AttributedString(lines.joined(separator: "\n"))
            block.inlinePresentationIntent = .code
            out += block
        }
        flush()
        return out
    }

    private func inline(_ text: String) -> AttributedString {
        let options = AttributedString.MarkdownParsingOptions(interpretedSyntax: .inlineOnlyPreservingWhitespace)
        return (try? AttributedString(markdown: text, options: options)) ?? AttributedString(text)
    }
}

/// A message waiting in a working session: an outline, not yet a bubble. The last one can be pushed in now.
private struct QueuedView: View {
    @Environment(AppModel.self) private var model
    let session: Session
    let text: String
    let last: Bool
    var images: [String] = []
    var files: [OutboxFile] = []
    var id: String?
    @State private var sending = false
    @State private var problem: String?

    var body: some View {
        VStack(alignment: .trailing, spacing: 6) {
            OutgoingRow(names: images).opacity(0.6)
            FileRows(files: files).opacity(0.6)
            if !text.isEmpty {
                Text(text)
                .foregroundStyle(.secondary)
                .padding(.horizontal, 13)
                .padding(.vertical, 9)
                .overlay {
                    RoundedRectangle(cornerRadius: 17)
                        .strokeBorder(.secondary.opacity(0.6), style: StrokeStyle(lineWidth: 1, dash: [3, 3]))
                }
                .contentShape(.contextMenuPreview, RoundedRectangle(cornerRadius: 17))
                .contextMenu {
                    if let id, images.isEmpty, files.isEmpty, session.queueCanBeEdited {
                        Button("Edit", systemImage: "pencil") {
                            Task { problem = await model.edit(id, in: session, shown: text) }
                        }
                    }
                }
                // On the message alone: on the whole row it hid Send now from VoiceOver.
                .accessibilityLabel("Queued: \(text)")
            }
            if last, session.status == .working, session.queueCanBeSentNow {
                Button("Send now") {
                    sending = true
                    Task {
                        problem = await model.sendNow(session)
                        sending = false
                    }
                }
                .buttonStyle(.bordered)
                .controlSize(.mini)
                .disabled(sending)
            }
            if let problem { Text(problem).font(.caption).foregroundStyle(.red) }
        }
        .frame(maxWidth: .infinity, alignment: .trailing)
        .padding(.leading, 44)
    }
}

/// The message box. A view of its own, holding what's typed: a keystroke redraws this and nothing else, however long
/// the conversation above it is.
private struct Composer: View {
    @Environment(AppModel.self) private var model
    let session: Session
    /// Called as a message is sent: the conversation goes back to its end.
    var sent: () -> Void = {}
    @State private var draft = ""
    /// What was just sent, and when: the keyboard can put it back into the field well after it was emptied.
    @State private var justSent: (text: String, at: Date)?
    @State private var stopping = false
    @State private var stopProblem: String?
    /// The pictures going with the message, by the names they're kept under.
    @State private var attached: [String] = []
    @State private var pictureSizes: [String: Int] = [:]
    /// Its files.
    @State private var files: [OutboxFile] = []
    @State private var picks: [PhotosPickerItem] = []
    @State private var picking = false
    @State private var choosingFiles = false
    @State private var camera = false
    @State private var reading = 0

    /// Whether what's written and attached can be sent.
    private var sendable: Bool {
        if reading > 0 { return false }
        if attached.isEmpty && files.isEmpty { return Sayable.problem(draft) == nil }
        let problem = Sayable.problem(draft)
        return problem == nil || problem == .empty
    }

    private var limits: AttachLimits {
        AttachLimits(session, pictures: session.takesPictures ?? Outgoing.offered(by: model.fleet.nodes.first { $0.name == session.node }?.version))
    }

    private func attach(_ data: Data) async {
        if let problem = await add(name: nil, data: data, size: data.count) { stopProblem = problem }
    }

    /// Adds one picked item as a picture or a file, as the session takes them; the reason when it can't go.
    private func add(name: String?, data: Data?, size: Int) async -> String? {
        let limits = limits
        let shown = name.flatMap(sayFileName)
        guard let data else { return "\(shown ?? "That file") is too big to send: at most \(fileSize(limits.fileBytes)) a file." }
        reading += 1
        defer { reading -= 1 }
        let picture = pictureLike(data)
        if picture && limits.pictures > 0 {
            if attached.count >= limits.pictures { return "At most \(limits.pictures) pictures with one message." }
            let most = limits.pictureBytes
            guard let kept = await Task.detached(priority: .userInitiated, operation: { Outgoing.keep(data, most: most) }).value else {
                return "That picture can't be sent."
            }
            attached.append(kept)
            pictureSizes[kept] = Outgoing.read(kept)?.count ?? 0
        } else {
            if limits.files == 0 { return limits.pictures > 0 ? "This session takes pictures, not other files." : "This session takes words only." }
            if files.count >= limits.files { return "At most \(limits.files) files with one message." }
            if picture {
                // A picture to a session that takes files but not pictures is still drawn afresh, so its metadata stays here.
                let most = limits.fileBytes
                guard let kept = await Task.detached(priority: .userInitiated, operation: { Outgoing.keep(data, most: most) }).value else {
                    return "That picture can't be sent."
                }
                files.append(OutboxFile(name: sayFileName(pictureFileName(name)) ?? "picture.jpg", stored: kept, size: Outgoing.read(kept)?.count ?? 0))
            } else {
                if data.count > limits.fileBytes { return "\(shown ?? "That file") is too big to send: at most \(fileSize(limits.fileBytes)) a file." }
                guard let kept = Outgoing.keepFile(data) else { return "That file couldn't be kept to send." }
                files.append(OutboxFile(name: shown ?? "file", stored: kept, size: data.count))
            }
        }
        if pictureSizes.values.reduce(0, +) + files.reduce(0, { $0 + $1.size }) > limits.total {
            // The last one added goes back off.
            if picture && limits.pictures > 0, let last = attached.popLast() {
                Outgoing.remove(last)
                pictureSizes[last] = nil
            } else if let last = files.popLast() {
                Outgoing.remove(last.stored)
            }
            return "Those come to over \(fileSize(limits.total)) together: send some in another message."
        }
        return nil
    }

    /// A file from the Files app, read only when it's a picture or no bigger than a file may be.
    private func pickFile(_ url: URL) async {
        let open = url.startAccessingSecurityScopedResource()
        defer { if open { url.stopAccessingSecurityScopedResource() } }
        let limit = limits.fileBytes
        guard let mapped = try? Data(contentsOf: url, options: .mappedIfSafe) else {
            stopProblem = "That file couldn't be read."
            return
        }
        let most = pictureLike(mapped.prefix(16)) ? 64 << 20 : limit
        // Copied out of the mapping, which ends with the access to the file.
        let data = mapped.count <= most ? mapped.withUnsafeBytes { Data($0) } : nil
        if let problem = await add(name: url.lastPathComponent, data: data, size: mapped.count) { stopProblem = problem }
    }

    var body: some View {
        let key = session.address
        let trouble = Perf.time("composer") { draft.isEmpty ? nil : Sayable.problem(draft) }
        VStack(alignment: .leading, spacing: 4) {
            if let trouble, trouble != .empty {
                Text(explain(trouble)).font(.caption).foregroundStyle(.red).padding(.horizontal, 20)
            } else if let stopProblem {
                Text(stopProblem).font(.caption).foregroundStyle(.red).padding(.horizontal, 20)
            }
            if !attached.isEmpty || !files.isEmpty || reading > 0 {
                ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 8) {
                    ForEach(attached, id: \.self) { name in
                        OutgoingThumb(name: name)
                            .overlay(alignment: .topTrailing) {
                                Button {
                                    attached.removeAll { $0 == name }
                                    pictureSizes[name] = nil
                                    Outgoing.remove(name)
                                } label: {
                                    Image(systemName: "xmark.circle.fill").symbolRenderingMode(.palette)
                                        .foregroundStyle(.white, .black.opacity(0.6)).font(.system(size: 20))
                                }
                                .offset(x: 6, y: -6)
                                .accessibilityLabel("Remove picture")
                            }
                    }
                    ForEach(files, id: \.self) { file in
                        FileChip(name: file.name, size: file.size)
                            .overlay(alignment: .topTrailing) {
                                Button {
                                    files.removeAll { $0 == file }
                                    Outgoing.remove(file.stored)
                                } label: {
                                    Image(systemName: "xmark.circle.fill").symbolRenderingMode(.palette)
                                        .foregroundStyle(.white, .black.opacity(0.6)).font(.system(size: 20))
                                }
                                .offset(x: 6, y: -6)
                                .accessibilityLabel("Remove \(file.name)")
                            }
                    }
                    if reading > 0 { ProgressView().frame(width: 64, height: 64) }
                }
                // Room for each one's mark at the top right, which the scrolling would otherwise cut off.
                .padding(.horizontal, 16)
                .padding(.top, 12)
                }
                .padding(.top, -6)
            }
            HStack(alignment: .bottom, spacing: 8) {
                if limits.pictures > 0 || limits.files > 0 {
                    Menu {
                        Button("Photo Library", systemImage: "photo.on.rectangle") { picking = true }
                        if Camera.there { Button("Take Photo", systemImage: "camera") { camera = true } }
                        if limits.files > 0 { Button("Choose File", systemImage: "folder") { choosingFiles = true } }
                    } label: {
                        Image(systemName: "plus").font(.system(size: 17, weight: .semibold)).foregroundStyle(Color(.label))
                            .frame(width: 38, height: 38)
                            .background(.fill.tertiary, in: Circle())
                    }
                    .disabled(attached.count >= limits.pictures && files.count >= limits.files)
                    .accessibilityLabel(limits.files > 0 ? "Add pictures or files" : "Add a picture")
                    .padding(.bottom, MessageField.under)
                }
                if session.takesMessages {
                    MessageField(text: $draft)
                        .background { RoundedRectangle(cornerRadius: 19).fill(.fill.tertiary).padding(.bottom, MessageField.under) }
                } else {
                    // Its node can't type into this kind of session yet: said here, not found out by a refused message.
                    Text("Messages go to this session from its terminal.")
                        .font(.footnote).foregroundStyle(.secondary)
                        .frame(maxWidth: .infinity, minHeight: 38, alignment: .leading)
                        .padding(.bottom, MessageField.under)
                }
                if session.status == .working, session.canBeStopped {
                    Button {
                        stopping = true
                        stopProblem = nil
                        Task {
                            stopProblem = await model.stop(session)
                            stopping = false
                        }
                    } label: {
                        Image(systemName: "stop.fill").font(.system(size: 13, weight: .bold)).foregroundStyle(.black)
                            .frame(width: 38, height: 38)
                            .background(Color(.systemGray), in: Circle())
                    }
                    .disabled(stopping)
                    .accessibilityLabel("Stop")
                    .padding(.bottom, MessageField.under)
                }
                Button {
                    let text = draft
                    draft = ""
                    // Now, not when the view next hears of the change: a redraw in between must not bring it back.
                    model.drafts[key] = nil
                    justSent = (text, .now)
                    model.say(text, to: session, images: attached, files: files)
                    attached = []
                    pictureSizes = [:]
                    files = []
                    sent()
                } label: {
                    Image(systemName: "arrow.up.circle.fill").resizable().frame(width: 38, height: 38)
                }
                .disabled(!sendable)
                .opacity(session.takesMessages ? 1 : 0)
                .accessibilityHidden(!session.takesMessages)
                .accessibilityLabel("Send")
                .padding(.bottom, MessageField.under)
            }
            .padding(.horizontal, 12)
        }
        // No space under the row: the message box reaches down into it (`MessageField.under`).
        .padding(.top, 8)
        .photosPicker(isPresented: $picking, selection: $picks, maxSelectionCount: max(1, limits.pictures - attached.count), matching: .images)
        .fileImporter(isPresented: $choosingFiles, allowedContentTypes: [.data], allowsMultipleSelection: true) { result in
            guard case .success(let urls) = result else { return }
            stopProblem = nil
            Task { for url in urls.prefix(max(1, limits.files - files.count + limits.pictures - attached.count)) { await pickFile(url) } }
        }
        .onChange(of: picks) {
            let chosen = picks
            guard !chosen.isEmpty else { return }
            picks = []
            Task {
                for item in chosen {
                    if let data = try? await item.loadTransferable(type: Data.self) { await attach(data) }
                }
            }
        }
        .fullScreenCover(isPresented: $camera) {
            Camera { data in Task { await attach(data) } }.ignoresSafeArea()
        }
        // Typed but not sent: the session's own, kept by the model so it's still here after leaving or a restart.
        .onAppear { if draft.isEmpty { draft = model.drafts[key] ?? "" } }
        // A waiting message taken back to be changed: above whatever was being typed.
        .onChange(of: model.edits[key], initial: true) { _, text in
            guard let text else { return }
            model.edits[key] = nil
            justSent = nil
            draft = draft.isEmpty ? text : text + "\n" + draft
        }
        .onChange(of: draft) {
            // The sent message, back in the field: the keyboard committed it late. It was sent, so it goes.
            if let justSent, justSent.at.timeIntervalSinceNow > -15,
                draft.trimmingCharacters(in: .whitespacesAndNewlines) == justSent.text.trimmingCharacters(in: .whitespacesAndNewlines)
            {
                draft = ""
                return
            }
            model.drafts[key] = draft.isEmpty ? nil : draft
        }
    }

    private func explain(_ problem: SayProblem) -> String {
        switch problem {
        case .empty: ""
        case .tooLong: "Too long to send."
        case .unsayableCharacter: "It holds a character that can't be typed."
        case .commandLine(let n): "Line \(n) starts with / or !, which would run as a command."
        }
    }
}

/// A message sent from this phone that the session hasn't shown yet: already in its place, with a quiet word under
/// it only when something needs saying.
private struct MineView: View {
    @Environment(AppModel.self) private var model
    let message: SentMessage
    let state: OutboxMessage.State?

    var body: some View {
        VStack(alignment: .trailing, spacing: 5) {
            OutgoingRow(names: message.images ?? [])
            FileRows(files: message.files ?? [])
            if !message.text.isEmpty { Bubble(text: message.text) }
            status
        }
    }

    @ViewBuilder private var status: some View {
        let held = model.outbox.messages.first { $0.id == message.id }
        switch state {
        case nil: EmptyView()
        case .queued, .sending:
            let ahead = model.outbox.stoppedAhead(of: message.id)
            if ahead > 0 {
                Text("Waiting behind \(ahead) message\(ahead == 1 ? "" : "s")").font(.caption).foregroundStyle(.secondary)
                let id = message.id
                Button("Send this first") { model.skipAhead(id) }.buttonStyle(.bordered).controlSize(.mini)
            } else if let why = held?.waiting, message.at.timeIntervalSinceNow < -8 {
                // Still waiting after a while, and the control plane said why: said, so nobody is left guessing.
                Text("Not delivered yet: \(why)").font(.caption).foregroundStyle(.secondary)
            }
        case .held(let why):
            Text(why == .leftGone ? (held?.waiting ?? "It wasn't sent") : "It may or may not have been sent")
                .font(.caption).foregroundStyle(.orange).multilineTextAlignment(.trailing)
            actions(send: "Send again")
        case .failed(let why):
            Text(why).font(.caption).foregroundStyle(.red).multilineTextAlignment(.trailing)
            actions(send: nil)
        }
    }

    private func actions(send: String?) -> some View {
        HStack(spacing: 10) {
            let id = message.id
            Button("Delete", role: .destructive) { model.discard(id) }
            if let send {
                let fresh = OutboxMessage.newID()
                Button(send) { model.change { $0.sendAnyway(id, newID: fresh) } }
            }
        }
        .buttonStyle(.bordered)
        .controlSize(.mini)
    }
}

/// Shown under the conversation while the agent works: a word with a light passing across it.
private struct WorkingLine: View {
    @Environment(AppModel.self) private var model
    @State private var across = false

    var body: some View {
        if model.settings.still {
            Text("Working…").font(.subheadline.weight(.medium)).foregroundStyle(.secondary)
                .frame(maxWidth: .infinity, alignment: .leading)
        } else {
            moving
        }
    }

    private var moving: some View {
        Text("Working…")
            .font(.subheadline.weight(.medium))
            .foregroundStyle(.secondary)
            .overlay {
                GeometryReader { box in
                    LinearGradient(colors: [.clear, .primary.opacity(0.5), .clear], startPoint: .leading, endPoint: .trailing)
                        .frame(width: box.size.width * 0.6)
                        .offset(x: across ? box.size.width : -box.size.width * 0.6)
                }
                .mask(Text("Working…").font(.subheadline.weight(.medium)))
                .allowsHitTesting(false)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .onAppear {
                withAnimation(.linear(duration: 2.6).repeatForever(autoreverses: false)) { across = true }
            }
            .accessibilityLabel("Working")
    }
}

/// One tool call in full: what it was given and what came back.
private struct ToolDetail: View {
    @Environment(AppModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    let session: Session
    let agent: String?
    let tool: ToolRow
    let user: String?
    @State private var input: String?
    @State private var output: String?

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: 18) {
                    part("Input", input ?? tool.call.tool?.summary)
                    if tool.result != nil { part(tool.failed ? "Error" : "Output", output ?? tool.result?.text) }
                }
                .padding(16)
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            .navigationTitle(tool.call.tool?.label ?? "Tool")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar { ToolbarItem(placement: .confirmationAction) { Button("Done") { dismiss() } } }
        }
        .task {
            input = await model.record(session, of: tool.call.id, agent: agent)
            if let result = tool.result { output = await model.record(session, of: result.id, agent: agent) }
        }
    }

    @ViewBuilder
    private func part(_ title: String, _ text: String?) -> some View {
        if let text, !text.isEmpty {
            VStack(alignment: .leading, spacing: 6) {
                Text(title).font(.caption.weight(.semibold)).foregroundStyle(.secondary)
                Text(homeAsTilde(text, user: user)).font(.caption.monospaced()).textSelection(.enabled)
            }
        }
    }
}

/// The tool call a permission prompt asks about: what it is on one line, and what it would run on a tap.
private struct ToolAsked: View {
    let tool: BlockedPrompt.Tool
    @State private var open = false

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            Button {
                open.toggle()
            } label: {
                HStack(alignment: .firstTextBaseline, spacing: 8) {
                    Image(systemName: tool.command != nil ? "terminal" : "wrench.and.screwdriver")
                        .font(.footnote).foregroundStyle(.secondary)
                    VStack(alignment: .leading, spacing: 2) {
                        Text(tool.title).font(.subheadline.weight(.semibold))
                        if let line = tool.description ?? tool.detail?.split(separator: "\n").first.map(String.init) {
                            Text(line).font(.footnote).foregroundStyle(.secondary).lineLimit(open ? nil : 1)
                        }
                    }
                    Spacer(minLength: 8)
                    if tool.detail != nil {
                        Image(systemName: "chevron.right").font(.caption.weight(.semibold)).foregroundStyle(.tertiary)
                            .rotationEffect(.degrees(open ? 90 : 0))
                    }
                }
                .multilineTextAlignment(.leading)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .disabled(tool.detail == nil)
            .accessibilityHint(open ? "Hides the command" : "Shows the command")
            if open, let detail = tool.detail {
                ScrollView(.horizontal, showsIndicators: false) {
                    Text(detail).font(.caption.monospaced()).textSelection(.enabled)
                        .fixedSize(horizontal: true, vertical: true)
                        .padding(10)
                }
                .background(.fill.tertiary, in: RoundedRectangle(cornerRadius: 10))
                .accessibilityIdentifier("command")
            }
        }
    }
}

/// What a blocked session is asking, with its options as buttons.
private struct PromptView: View {
    @Environment(AppModel.self) private var model
    let session: Session
    let prompt: BlockedPrompt
    @State private var problem: String?
    @State private var sending = false

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            switch prompt.kind {
            case .question:
                if let q = prompt.questions.first {
                    Text(q.question).font(.subheadline.weight(.semibold))
                    options(q.options.filter { $0.n != q.other })
                }
                if prompt.questions.count > 1 || prompt.questions.first?.multiSelect == true {
                    Text("Answer this one in its terminal.").font(.caption).foregroundStyle(.secondary)
                }
            case .permission:
                if let tool = prompt.tool {
                    ToolAsked(tool: tool)
                } else {
                    Text("Tool call").font(.subheadline.weight(.semibold))
                }
                options(prompt.options)
                // The node reads the choices off the session's screen a moment after the prompt shows.
                if prompt.options.isEmpty { Text("Answer this one in its terminal.").font(.caption).foregroundStyle(.secondary) }
            case .plan:
                Text("Plan to approve").font(.subheadline.weight(.semibold))
                if let plan = prompt.plan { Text(plan).font(.footnote).lineLimit(12) }
                options(prompt.options)
            case .other:
                Text("Waiting on a prompt in its terminal.").font(.footnote).foregroundStyle(.secondary)
            }
            if let problem { Text(problem).font(.caption).foregroundStyle(.red) }
        }
        .padding(14)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(.red.opacity(0.08), in: RoundedRectangle(cornerRadius: 14))
    }

    @ViewBuilder
    private func options(_ options: [BlockedPrompt.Option]) -> some View {
        let single = prompt.kind != .question || (prompt.questions.count == 1 && prompt.questions[0].multiSelect != true)
        if single {
            ForEach(options) { option in
                Button {
                    guard session.canAnswer(prompt) else { return }
                    sending = true
                    Task {
                        problem = await model.answer(session, prompt: prompt, [PromptAnswer(pick: option.n)])
                        sending = false
                    }
                } label: {
                    // A card of its own, not the system's bordered button: that one is a capsule, which a few lines
                    // of description turn into an oval, and it tints and centres all its text.
                    VStack(alignment: .leading, spacing: 3) {
                        Text(option.label).font(.subheadline.weight(.semibold)).foregroundStyle(.primary)
                        if let d = option.description { Text(d).font(.footnote).foregroundStyle(.secondary) }
                    }
                    .multilineTextAlignment(.leading)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.horizontal, 12)
                    .padding(.vertical, 10)
                    .background(.fill.tertiary, in: RoundedRectangle(cornerRadius: 12))
                    .contentShape(RoundedRectangle(cornerRadius: 12))
                }
                .buttonStyle(.plain)
                .opacity(sending ? 0.5 : 1)
                .disabled(sending || !session.canAnswer(prompt))
            }
            if !session.canAnswer(prompt), !options.isEmpty {
                Text("Answer this one in its terminal.").font(.caption).foregroundStyle(.secondary)
            }
        }
    }
}
