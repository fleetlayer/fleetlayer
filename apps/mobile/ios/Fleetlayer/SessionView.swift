import FleetlayerCore
import SwiftUI

/// One session: its conversation, what it's asking, and a box to say something.
struct SessionView: View {
    @Environment(AppModel.self) private var model
    let id: String
    @State private var timeline = FleetlayerCore.Timeline()
    @State private var problem: String?
    @State private var loadingOlder = false
    @State private var draft = ""
    @State private var atEnd = true
    @FocusState private var typing: Bool

    var body: some View {
        if let session = model.session(id) {
            content(session)
        } else {
            ContentUnavailableView("This session is gone", systemImage: "terminal")
        }
    }

    private func content(_ session: Session) -> some View {
        let mode = model.settings.mode(for: session)
        let shown = rows(timeline.items, mode: mode)
        return ScrollViewReader { proxy in
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 14) {
                    if timeline.hasOlder && !timeline.items.isEmpty {
                        Button {
                            Task { await older(session) }
                        } label: {
                            if loadingOlder { ProgressView() } else { Text("Earlier") }
                        }
                        .frame(maxWidth: .infinity)
                        .font(.footnote)
                    }
                    ForEach(shown) { row in
                        RowView(row: row).id(row.id)
                    }
                    ForEach(model.outbox.pending(for: session.address)) { message in
                        PendingView(message: message)
                    }
                    if let prompt = session.prompt {
                        PromptView(session: session, prompt: prompt)
                    }
                    Color.clear.frame(height: 1).id("end")
                        .onAppear { atEnd = true }
                        .onDisappear { atEnd = false }
                }
                .padding(.horizontal, 16)
                .padding(.vertical, 12)
            }
            .defaultScrollAnchor(.bottom)
            .scrollDismissesKeyboard(.interactively)
            .overlay {
                if timeline.items.isEmpty {
                    if let problem {
                        ContentUnavailableView(problem, systemImage: "exclamationmark.triangle")
                    } else if timeline.next == nil {
                        ProgressView()
                    }
                }
            }
            // New items scroll into view only when the reader is already at the end: their place is never moved.
            .onChange(of: timeline.items.last?.id) {
                if atEnd { proxy.scrollTo("end", anchor: .bottom) }
            }
        }
        .safeAreaInset(edge: .bottom) { composer(session) }
        .navigationTitle(session.name)
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItem(placement: .principal) {
                HStack(spacing: 7) {
                    MarkView(mark: statusMark(session, now: .now, justFinished: nil), size: 9)
                    Text(session.name).font(.headline).lineLimit(1)
                }
            }
            ToolbarItem(placement: .topBarTrailing) {
                Menu {
                    Picker("Show", selection: modeBinding(session)) {
                        Text("Conversation").tag(TranscriptMode.conversation)
                        Text("With narration").tag(TranscriptMode.narration)
                        Text("Everything").tag(TranscriptMode.everything)
                    }
                } label: {
                    Image(systemName: "text.alignleft")
                }
            }
        }
        .task(id: session.id) { await follow(session) }
    }

    private func modeBinding(_ session: Session) -> Binding<TranscriptMode> {
        Binding(
            get: { model.settings.mode(for: session) },
            set: { model.settings.modes[session.id] = $0 })
    }

    @ViewBuilder
    private func composer(_ session: Session) -> some View {
        let trouble = draft.isEmpty ? nil : Sayable.problem(draft)
        VStack(alignment: .leading, spacing: 4) {
            if let trouble, trouble != .empty {
                Text(explain(trouble)).font(.caption).foregroundStyle(.red).padding(.horizontal, 20)
            }
            HStack(alignment: .bottom, spacing: 8) {
                TextField("Message", text: $draft, axis: .vertical)
                    .lineLimit(1...6)
                    .focused($typing)
                    .padding(.horizontal, 14)
                    .padding(.vertical, 9)
                    .background(.fill.tertiary, in: RoundedRectangle(cornerRadius: 20))
                Button {
                    model.say(draft, to: session)
                    draft = ""
                } label: {
                    Image(systemName: "arrow.up.circle.fill").font(.system(size: 30))
                }
                .disabled(Sayable.problem(draft) != nil)
                .accessibilityLabel("Send")
            }
            .padding(.horizontal, 12)
        }
        .padding(.vertical, 8)
        .background(.bar)
    }

    private func explain(_ problem: SayProblem) -> String {
        switch problem {
        case .empty: ""
        case .tooLong: "Too long to send."
        case .unsayableCharacter: "It holds a character that can't be typed."
        case .commandLine(let n): "Line \(n) starts with / or !, which would run as a command."
        }
    }

    /// Loads the newest page, then asks for what came since: quickly while the session works, slowly otherwise.
    private func follow(_ session: Session) async {
        if session.mark.unread { model.mark(session, read: true) }
        var backoff = Backoff()
        while !Task.isCancelled {
            let request: FleetlayerCore.Timeline.Request = timeline.next.map { .after($0) } ?? .newest
            do throws(APIError) {
                let page = try await model.timeline(session, request)
                if timeline.apply(page, for: request) == .reset, request != .newest { continue }
                problem = nil
                backoff.succeeded()
                let working = model.session(id)?.status == .working
                try? await Task.sleep(for: .seconds(working ? 1.5 : 5))
            } catch {
                if Task.isCancelled { return }
                problem =
                    switch error {
                    case .nodeOffline: "Its machine is offline"
                    case .refused, .notFound: "Its transcript can't be read"
                    default: nil
                    }
                try? await Task.sleep(for: .seconds(backoff.next(jitter: .random(in: 0...1))))
            }
        }
    }

    private func older(_ session: Session) async {
        guard let oldest = timeline.oldest, !loadingOlder else { return }
        loadingOlder = true
        defer { loadingOlder = false }
        if let page = try? await model.timeline(session, .before(oldest)) {
            _ = timeline.apply(page, for: .before(oldest))
        }
    }
}

private struct RowView: View {
    let row: TimelineRow

    var body: some View {
        switch row {
        case .item(let item, let final): ItemView(item: item, final: final)
        case .fold(let fold):
            Label(
                "\(fold.toolCalls) tool call\(fold.toolCalls == 1 ? "" : "s")" + (fold.seconds.map { " · \(duration($0))" } ?? ""),
                systemImage: "wrench.and.screwdriver"
            )
            .font(.footnote).foregroundStyle(.secondary)
        case .tool(let tool):
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                Image(systemName: tool.result == nil ? "circle.dotted" : tool.failed ? "xmark.circle" : "checkmark.circle")
                    .foregroundStyle(tool.failed ? .red : .secondary)
                VStack(alignment: .leading, spacing: 2) {
                    Text(tool.call.tool?.name ?? "Tool").font(.footnote.weight(.medium))
                    if let summary = tool.call.tool?.summary, !summary.isEmpty {
                        Text(summary).font(.caption.monospaced()).foregroundStyle(.secondary).lineLimit(3)
                    }
                }
                Spacer(minLength: 0)
                if let s = tool.seconds { Text(duration(s)).font(.caption).foregroundStyle(.tertiary).monospacedDigit() }
            }
        }
    }

    private func duration(_ seconds: Int) -> String {
        seconds < 60 ? "\(seconds)s" : "\(seconds / 60)m \(seconds % 60)s"
    }
}

private struct ItemView: View {
    let item: TimelineItem
    let final: Bool

    var body: some View {
        switch item.kind {
        case .user, .peer:
            VStack(alignment: .trailing, spacing: 3) {
                if item.kind == .peer, let from = item.from {
                    Text(from).font(.caption).foregroundStyle(.secondary)
                }
                Text(item.text ?? "")
                    .textSelection(.enabled)
                    .padding(.horizontal, 13)
                    .padding(.vertical, 9)
                    .background(item.kind == .user ? AnyShapeStyle(Color.accentColor.opacity(0.16)) : AnyShapeStyle(.fill.tertiary), in: RoundedRectangle(cornerRadius: 16))
            }
            .frame(maxWidth: .infinity, alignment: .trailing)
            .padding(.leading, 40)
        case .assistant:
            Text(markdown(item.text ?? ""))
                .textSelection(.enabled)
                .foregroundStyle(final ? .primary : .secondary)
                .frame(maxWidth: .infinity, alignment: .leading)
        case .thought:
            Text(item.text ?? "").font(.footnote).italic().foregroundStyle(.tertiary)
        case .notice:
            Text(item.text ?? "").font(.caption).foregroundStyle(.secondary).frame(maxWidth: .infinity)
        case .result, .tool, .other:
            Text(item.text ?? item.tool?.summary ?? "").font(.caption.monospaced()).foregroundStyle(.secondary).lineLimit(6)
        }
    }

    private func markdown(_ text: String) -> AttributedString {
        let options = AttributedString.MarkdownParsingOptions(interpretedSyntax: .inlineOnlyPreservingWhitespace)
        return (try? AttributedString(markdown: text, options: options)) ?? AttributedString(text)
    }
}

/// A message that hasn't been typed in the session yet, and what the person can do about one that's stuck.
private struct PendingView: View {
    @Environment(AppModel.self) private var model
    let message: OutboxMessage

    var body: some View {
        VStack(alignment: .trailing, spacing: 5) {
            Text(message.text)
                .padding(.horizontal, 13)
                .padding(.vertical, 9)
                .background(Color.accentColor.opacity(0.08), in: RoundedRectangle(cornerRadius: 16))
                .foregroundStyle(.secondary)
            switch message.state {
            case .queued, .sending:
                Label("Waiting to send", systemImage: "clock").font(.caption).foregroundStyle(.tertiary)
            case .held(let why):
                Text(why == .movedOn ? "The session moved on since you wrote this" : "It may or may not have been sent")
                    .font(.caption).foregroundStyle(.orange)
                actions(send: why == .movedOn ? "Send anyway" : "Send again")
            case .failed(let why):
                Text(why).font(.caption).foregroundStyle(.red)
                actions(send: nil)
            }
        }
        .frame(maxWidth: .infinity, alignment: .trailing)
        .padding(.leading, 40)
    }

    private func actions(send: String?) -> some View {
        HStack(spacing: 16) {
            let id = message.id
            Button("Discard", role: .destructive) { model.change { $0.discard(id) } }
            if let send {
                let fresh = OutboxMessage.newID()
                Button(send) { model.change { $0.sendAnyway(id, newID: fresh) } }
            }
        }
        .font(.caption.weight(.medium))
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
                Text("Wants to run \(prompt.tool?.name ?? "a tool")").font(.subheadline.weight(.semibold))
                options(prompt.options)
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
                    sending = true
                    Task {
                        problem = await model.answer(session, prompt: prompt, [PromptAnswer(pick: option.n)])
                        sending = false
                    }
                } label: {
                    VStack(alignment: .leading, spacing: 2) {
                        Text(option.label).font(.subheadline.weight(.medium))
                        if let d = option.description { Text(d).font(.caption).foregroundStyle(.secondary) }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
                .buttonStyle(.bordered)
                .disabled(sending)
            }
        }
    }
}
