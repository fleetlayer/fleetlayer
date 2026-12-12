import Foundation

/// A time as the control plane writes it (RFC 3339, with or without fractions of a second).
public func parseTime(_ text: String?) -> Date? {
    guard let text else { return nil }
    // Format styles, not a formatter: making a formatter costs a few hundred microseconds, and this is read for
    // every session each time the list is sorted or drawn.
    if let d = try? Date(text, strategy: Date.ISO8601FormatStyle(includingFractionalSeconds: true)) { return d }
    return try? Date(text, strategy: Date.ISO8601FormatStyle())
}

/// An agent's status, as its session manager reports it.
public enum Status: String, Codable, Sendable {
    case idle, done, working, blocked, unknown

    public init(from decoder: Decoder) throws {
        self = Status(rawValue: try decoder.singleValueContainer().decode(String.self)) ?? .unknown
    }
}

/// What this person has marked on a session, as the control plane works it out.
public struct SessionMark: Codable, Equatable, Sendable {
    public var unread: Bool
    public var muted: Bool

    public init(unread: Bool = false, muted: Bool = false) {
        self.unread = unread
        self.muted = muted
    }
}

/// One session in `GET /v1/fleet`, as this person may see it.
public struct Session: Equatable, Sendable, Identifiable {
    public var node: String
    public var sessionId: String
    public var title: String?
    public var cwd: String?
    public var harness: String?
    public var tab: String?
    /// Its place in its session manager's own list, when the manager gives one.
    public var order: Int?
    public var status: Status
    public var statusChangedAt: String?
    public var running: Bool
    /// What it is waiting for the person to answer, when it's blocked on a prompt.
    public var prompt: BlockedPrompt?
    public var hasPrompt: Bool { prompt != nil }
    /// The latest summary line, when the fleet makes them.
    public var summary: String?
    public var mark: SessionMark
    /// What's typed ahead in it and not yet taken in, oldest first; nil when its harness doesn't say.
    public var queued: [QueuedMessage]?
    /// Why it should be restarted to pick up a change (a newer Claude Code, Fleetlayer's tools), in words (sc-10469).
    public var restartNeeded: [String] = []
    /// What its node would carry out for it; nil from a node that doesn't say yet (before 0.4.22).
    public var capabilities: Capabilities?
    /// Its usage tier (1 pauses first), when the person gave it one.
    public var usageTier: Int?
    /// Set while it's paused because usage ran low.
    public var pausedForUsage: UsagePause?

    public struct UsagePause: Decodable, Equatable, Sendable {
        public var since: String?
        /// When it's expected to carry on, when the control plane can tell.
        public var until: String?
        public var why: String?

        public init(since: String? = nil, until: String? = nil, why: String? = nil) {
            (self.since, self.until, self.why) = (since, until, why)
        }

        public var resumes: Date? { parseTime(until) }
    }

    public var id: String { "\(sessionId)@\(node)" }
    /// The name a person knows it by: its tab, its title, or the start of its ID.
    public var name: String { tab ?? title ?? String(sessionId.prefix(8)) }
    /// How to address it: `<tab or ID>@<node>`.
    public var address: String { "\(tab ?? sessionId)@\(node)" }
    public var changedAt: Date? { parseTime(statusChangedAt) }

    public init(
        node: String, sessionId: String, title: String? = nil, cwd: String? = nil, harness: String? = nil,
        tab: String? = nil, order: Int? = nil, status: Status = .unknown, statusChangedAt: String? = nil,
        running: Bool = true, prompt: BlockedPrompt? = nil, summary: String? = nil, mark: SessionMark = .init(),
        queued: [QueuedMessage]? = nil, capabilities: Capabilities? = nil
    ) {
        self.node = node
        self.sessionId = sessionId
        self.title = title
        self.cwd = cwd
        self.harness = harness
        self.tab = tab
        self.order = order
        self.status = status
        self.statusChangedAt = statusChangedAt
        self.running = running
        self.prompt = prompt
        self.summary = summary
        self.mark = mark
        self.queued = queued
        self.capabilities = capabilities
    }
}

/// What a session's node would carry out for it, by its harness, its session manager and the node's settings. A member
/// that's missing, or false, isn't supported.
public struct Capabilities: Decodable, Equatable, Sendable {
    public struct Say: Decodable, Equatable, Sendable {
        /// What happens to a message said while it works: it waits its turn, it's taken in at once, or it's refused.
        public enum WhileWorking: String, Decodable, Sendable {
            case queue, steer, wait
            public init(from decoder: Decoder) throws {
                self = WhileWorking(rawValue: try decoder.singleValueContainer().decode(String.self)) ?? .wait
            }
        }
        public struct Pictures: Decodable, Equatable, Sendable {
            public var max: Int?
            public var maxBytes: Int?
            public var totalBytes: Int?
            public var types: [String]?
        }
        /// Files of any kind with a message: how many, how big each, and how big with the pictures together.
        public struct Files: Decodable, Equatable, Sendable {
            public var max: Int?
            public var maxBytes: Int?
            public var totalBytes: Int?
        }
        public var whileWorking: WhileWorking?
        public var multiline: Bool?
        public var pictures: Pictures?
        public var files: Files?
    }
    public struct Queue: Decodable, Equatable, Sendable {
        public var edit: Bool?
        public var sendNow: Bool?
    }
    public struct Prompts: Decodable, Equatable, Sendable {
        public struct Answer: Decodable, Equatable, Sendable {
            public var multiSelect: Bool?
            public var multiQuestion: Bool?
            public var other: Bool?
            /// The only kinds that can be answered from elsewhere; missing or empty, every kind it shows.
            public var only: [String]?
        }
        public var kinds: [String]?
        /// Missing: its prompts are shown, and answered in its terminal.
        public var answer: Answer?
    }
    public var say: Say?
    public var queue: Queue?
    public var interrupt: Bool?
    public var prompts: Prompts?
    public var commands: Bool?
    public var subagents: Bool?
    public var transcript: Bool?
    /// Its machine runs no plugin for its harness, though Fleetlayer has one: why, and how to fix it (sc-12591).
    public var missingPlugin: String?
}

extension Session {
    // With no capabilities at all (an older node) each of these answers as the app always behaved.

    /// Whether a message can be said to it from here.
    public var takesMessages: Bool { capabilities.map { $0.say != nil } ?? true }
    /// Whether pictures can go with a message; nil when its node doesn't say, and its version decides.
    public var takesPictures: Bool? { capabilities.map { $0.say?.pictures != nil } }
    /// Whether files of any kind can go with a message: only when its node says so (an older one would drop them).
    public var takesFiles: Bool { capabilities?.say?.files != nil }
    public var canBeStopped: Bool { capabilities.map { $0.interrupt == true } ?? true }
    public var queueCanBeEdited: Bool { capabilities.map { $0.queue?.edit == true } ?? true }
    public var queueCanBeSentNow: Bool { capabilities.map { $0.queue?.sendNow == true } ?? true }
    /// Whether its prompts can be answered from here, or only read.
    public var promptsCanBeAnswered: Bool { capabilities.map { $0.prompts?.answer != nil } ?? true }
    /// Whether this prompt can be answered from here: its session answers prompts, and of this kind.
    public func canAnswer(_ prompt: BlockedPrompt) -> Bool {
        guard promptsCanBeAnswered else { return false }
        guard let only = capabilities?.prompts?.answer?.only, !only.isEmpty else { return true }
        return only.contains(prompt.kind.rawValue)
    }
    public var listsSubagents: Bool { capabilities.map { $0.subagents == true } ?? true }
    public var hasTranscript: Bool { capabilities.map { $0.transcript == true } ?? true }
    /// Why its transcript, messages and approvals can't reach Fleetlayer: its machine has no plugin for its harness.
    public var missingPlugin: String? { capabilities?.missingPlugin }
    /// Whether a message said while it works waits in its queue (drawn as waiting). One that takes it into its
    /// running turn at once ("steer") has it drawn as sent; a node that doesn't say queues.
    public var queuesWhileWorking: Bool { (capabilities?.say?.whileWorking ?? .queue) == .queue }
    /// The most pictures one message to it may carry.
    public var mostPictures: Int { max(1, capabilities?.say?.pictures?.max ?? SayImage.most) }
    /// The most bytes one picture may be, so that as many as it takes always fit in one message.
    public var pictureBytes: Int {
        let pictures = capabilities?.say?.pictures
        return max(1, min(pictures?.maxBytes ?? SayImage.maxBytes, (pictures?.totalBytes ?? SayImage.maxTotal) / mostPictures))
    }
    /// The most files one message to it may carry: none when it takes no files.
    public var mostFiles: Int { capabilities?.say?.files.map { max(1, $0.max ?? SayFile.most) } ?? 0 }
    /// The most bytes one file may be.
    public var fileBytes: Int { max(1, capabilities?.say?.files?.maxBytes ?? SayFile.maxBytes) }
    /// The most bytes a message's pictures and files may come to together.
    public var attachedBytes: Int { max(1, capabilities?.say?.files?.totalBytes ?? SayImage.maxTotal) }
}

/// A message waiting in a working session until the agent takes it in.
public struct QueuedMessage: Codable, Equatable, Sendable {
    public var text: String
    public var at: String?
    /// `person:<handle>` when Fleetlayer typed it for someone; nil when it was typed in the terminal.
    public var from: String?
    /// The ID its sender gave it, when it was said through Fleetlayer (from 0.4.16).
    public var messageId: String?

    public init(text: String, at: String? = nil, from: String? = nil, messageId: String? = nil) {
        self.text = text
        self.at = at
        self.from = from
        self.messageId = messageId
    }
}

extension Session: Decodable {
    private enum Keys: String, CodingKey { case node, sessionId, title, cwd, meta, summary, mark, ended, usageTier, pausedForUsage }
    private enum MetaKeys: String, CodingKey {
        case harness, tab, order, status, statusChangedAt, running, prompt, queued, capabilities, restartNeeded
    }
    private enum SummaryKeys: String, CodingKey { case text, line, summary }

    /// A value that is there and isn't `null`, whatever its shape.
    private struct Anything: Decodable {
        init(from decoder: Decoder) throws {}
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Keys.self)
        node = try c.decode(String.self, forKey: .node)
        sessionId = try c.decode(String.self, forKey: .sessionId)
        title = try c.decodeIfPresent(String.self, forKey: .title)
        cwd = try c.decodeIfPresent(String.self, forKey: .cwd)
        mark = try c.decodeIfPresent(SessionMark.self, forKey: .mark) ?? .init()
        usageTier = (try? c.decodeIfPresent(Int.self, forKey: .usageTier)) ?? nil
        pausedForUsage = (try? c.decodeIfPresent(UsagePause.self, forKey: .pausedForUsage)) ?? nil
        // A summary is a line of text, or an object holding one.
        if let line = try? c.decodeIfPresent(String.self, forKey: .summary) {
            summary = line
        } else if let s = try? c.nestedContainer(keyedBy: SummaryKeys.self, forKey: .summary) {
            summary = [SummaryKeys.text, .line, .summary].lazy.compactMap { try? s.decode(String.self, forKey: $0) }.first
        } else {
            summary = nil
        }
        let ended = (try? c.decodeIfPresent(Anything.self, forKey: .ended)) != nil
        if let m = try? c.nestedContainer(keyedBy: MetaKeys.self, forKey: .meta) {
            harness = try m.decodeIfPresent(String.self, forKey: .harness)
            tab = try m.decodeIfPresent(String.self, forKey: .tab)
            order = try m.decodeIfPresent(Int.self, forKey: .order)
            status = try m.decodeIfPresent(Status.self, forKey: .status) ?? .unknown
            statusChangedAt = try m.decodeIfPresent(String.self, forKey: .statusChangedAt)
            running = (try m.decodeIfPresent(Bool.self, forKey: .running) ?? true) && !ended
            prompt = (try? m.decodeIfPresent(BlockedPrompt.self, forKey: .prompt)) ?? nil
            queued = (try? m.decodeIfPresent([QueuedMessage].self, forKey: .queued)) ?? nil
            capabilities = (try? m.decodeIfPresent(Capabilities.self, forKey: .capabilities)) ?? nil
            restartNeeded = ((try? m.decodeIfPresent([String].self, forKey: .restartNeeded)) ?? nil) ?? []
        } else {
            harness = nil
            tab = nil
            order = nil
            status = .unknown
            statusChangedAt = nil
            running = !ended
            prompt = nil
            capabilities = nil
        }
    }
}

/// What a blocked session is waiting for: a question with options, a permission to run a tool, or a plan to approve.
public struct BlockedPrompt: Decodable, Equatable, Sendable, Identifiable {
    public enum Kind: String, Decodable, Sendable {
        case question, permission, plan, other
        public init(from decoder: Decoder) throws {
            self = Kind(rawValue: try decoder.singleValueContainer().decode(String.self)) ?? .other
        }
    }
    public struct Option: Decodable, Equatable, Sendable, Identifiable {
        public var n: Int
        public var label: String
        public var description: String?
        public var id: Int { n }

        public init(n: Int, label: String, description: String? = nil) {
            self.n = n
            self.label = label
            self.description = description
        }
    }
    public struct Question: Decodable, Equatable, Sendable {
        public var header: String?
        public var question: String
        public var multiSelect: Bool?
        public var options: [Option]
        /// The option that takes free text, when there is one.
        public var other: Int?
    }
    /// The tool call a permission prompt asks about: its name, and what of its input a person reads to decide.
    public struct Tool: Decodable, Equatable, Sendable {
        public var name: String
        /// What the call does, whatever its harness calls it. Nil from a node that doesn't say yet.
        public var kind: ToolKind?
        /// A shell command, whole, as the harness would run it.
        public var command: String?
        /// The harness's own line about what the call is for.
        public var description: String?
        /// The file a call reads or changes.
        public var file: String?
        /// The page a call opens.
        public var url: String?
        /// The MCP server's tool, when it is one.
        public var mcp: MCPTool?
        /// The start of an input too long to send whole.
        public var preview: String?

        private enum Keys: String, CodingKey { case name, input, kind, command, file, url, description, mcp }
        private enum Input: String, CodingKey { case command, description, filePath = "file_path", path, preview }

        public init(
            name: String, kind: ToolKind? = nil, command: String? = nil, description: String? = nil, file: String? = nil,
            url: String? = nil, mcp: MCPTool? = nil
        ) {
            self.name = name
            self.kind = kind
            self.command = command
            self.description = description
            self.file = file
            self.url = url
            self.mcp = mcp
        }

        public init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: Keys.self)
            name = try c.decodeIfPresent(String.self, forKey: .name) ?? ""
            let said = { (key: Keys) in (try? c.decodeIfPresent(String.self, forKey: key)) ?? nil }
            kind = (try? c.decodeIfPresent(ToolKind.self, forKey: .kind)) ?? nil
            mcp = (try? c.decodeIfPresent(MCPTool.self, forKey: .mcp)) ?? nil
            command = said(.command)
            description = said(.description)
            file = said(.file)
            url = said(.url)
            // What the node didn't say itself (a node before kinds), read from the harness's input.
            guard let input = try? c.nestedContainer(keyedBy: Input.self, forKey: .input) else { return }
            let text = { (key: Input) in (try? input.decodeIfPresent(String.self, forKey: key)) ?? nil }
            command = command ?? text(.command)
            description = description ?? text(.description)
            file = file ?? text(.filePath) ?? text(.path)
            preview = text(.preview)
        }

        /// What the call is, in a few words: "Bash command", "Shell command", "Change notes.md", "Read notes.md",
        /// "Open example.com", "fleetlayer: me", else the tool's name. By the node's kind when it gives one, else by
        /// the harness's name for the tool.
        public var title: String {
            let named = file.flatMap { $0.isEmpty ? nil : $0.split(separator: "/").last.map(String.init) ?? $0 }
            if name == "Bash" || (name.isEmpty && kind == nil && command != nil) { return "Bash command" }
            switch kind {
            case .shell: return "Shell command"
            case .edit: return named.map { "Change \($0)" } ?? "File change"
            case .read: return named.map { "Read \($0)" } ?? "Read a file"
            case .web:
                guard let url, !url.isEmpty else { return "Web search" }
                return "Open \(URL(string: url)?.host() ?? url)"
            case .search: return "Search"
            case .agent: return "Start a subagent"
            case .other, nil: break
            }
            if let mcp { return mcp.label }
            if runsShell(name) { return "Shell command" }
            if let named { return "\(name == "apply_patch" ? "Change" : name) \(named)" }
            if name == "apply_patch" { return "File change" }
            return name.isEmpty ? "Tool call" : name
        }

        /// What it would run, change or open, to read before answering.
        public var detail: String? { [command, file, url, preview].lazy.compactMap { $0 }.first { !$0.isEmpty } }
    }

    public var id: String
    public var kind: Kind
    public var at: String?
    /// `hook` (the harness said so) or `screen` (read off the terminal: less sure).
    public var source: String?
    public var questions: [Question]
    public var tool: Tool?
    public var plan: String?
    public var options: [Option]

    private enum Keys: String, CodingKey { case id, kind, at, source, questions, tool, plan, options }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Keys.self)
        id = try c.decode(String.self, forKey: .id)
        kind = try c.decodeIfPresent(Kind.self, forKey: .kind) ?? .other
        at = try c.decodeIfPresent(String.self, forKey: .at)
        source = try c.decodeIfPresent(String.self, forKey: .source)
        questions = try c.decodeIfPresent([Question].self, forKey: .questions) ?? []
        tool = try c.decodeIfPresent(Tool.self, forKey: .tool)
        plan = try c.decodeIfPresent(String.self, forKey: .plan)
        options = try c.decodeIfPresent([Option].self, forKey: .options) ?? []
    }
}

/// One question's answer: an option's number, several for a multiple choice, or free text.
public struct PromptAnswer: Encodable, Equatable, Sendable {
    public var pick: Int?
    public var picks: [Int]?
    public var text: String?

    public init(pick: Int? = nil, picks: [Int]? = nil, text: String? = nil) {
        self.pick = pick
        self.picks = picks
        self.text = text
    }
}

/// One machine's node in `GET /v1/fleet`.
public struct Node: Codable, Equatable, Sendable, Identifiable {
    public var name: String
    public var machine: String?
    public var user: String?
    public var version: String?
    public var online: Bool?
    /// Listed only because a session on it is shared with this person, who may not see the node itself: its name is
    /// all the fleet says of it. Its sessions show as shared with them, and it's no machine of theirs.
    public var shared: Bool?
    /// Its sessions' rolling restart (Restart sessions), while it runs and a while after.
    public var restarting: NodeRestart?

    public var id: String { name }

    public init(
        name: String, machine: String? = nil, user: String? = nil, version: String? = nil, online: Bool? = nil,
        shared: Bool? = nil, restarting: NodeRestart? = nil
    ) {
        self.name = name
        self.machine = machine
        self.user = user
        self.version = version
        self.online = online
        self.shared = shared
        self.restarting = restarting
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        name = try c.decode(String.self, forKey: .name)
        machine = try c.decodeIfPresent(String.self, forKey: .machine)
        user = try c.decodeIfPresent(String.self, forKey: .user)
        version = try c.decodeIfPresent(String.self, forKey: .version)
        online = try c.decodeIfPresent(Bool.self, forKey: .online)
        shared = try c.decodeIfPresent(Bool.self, forKey: .shared)
        // A rolling restart of the wrong shape is none, never a fleet that doesn't read.
        restarting = try? c.decodeIfPresent(NodeRestart.self, forKey: .restarting)
    }
}

/// `GET /v1/fleet` for a device: what this person may read.
public struct Fleet: Decodable, Equatable, Sendable {
    public var nodes: [Node]
    public var sessions: [Session]
    /// Names what this fleet shows; passed back as `unless` to wait for the next change.
    public var etag: String?
    /// How the person likes it shown, the same on all their devices; nil until they've saved one.
    public var view: FleetView?
    public var viewRev: Int?

    public init(nodes: [Node] = [], sessions: [Session] = [], view: FleetView? = nil, viewRev: Int? = nil) {
        self.nodes = nodes
        self.sessions = sessions
        self.view = view
        self.viewRev = viewRev
    }
}

/// A small square beside a session's or a group's name: one or two characters, or an icon from the set every client
/// has, on a colour.
public struct SessionIcon: Codable, Equatable, Sendable {
    public var text: String?
    public var icon: String?
    public var colour: HexColour?

    public init(text: String? = nil, icon: String? = nil, colour: HexColour? = nil) {
        self.text = text
        self.icon = icon
        self.colour = colour
    }
}

/// One of the person's own groups of sessions.
public struct ViewGroup: Codable, Equatable, Sendable, Identifiable {
    public var id: String
    public var label: String
    public var icon: SessionIcon?
    /// Sessions by address (`<tab or ID>@<node>`), so a session keeps its group across restarts.
    public var sessions: [String]

    public init(id: String, label: String, icon: SessionIcon? = nil, sessions: [String] = []) {
        self.id = id
        self.label = label
        self.icon = icon
        self.sessions = sessions
    }
}

/// How one person likes their fleet shown: an icon for a session, their own groups. Kept on the control plane.
public struct FleetView: Codable, Equatable, Sendable {
    public var icons: [String: SessionIcon]
    public var groups: [ViewGroup]

    public init(icons: [String: SessionIcon] = [:], groups: [ViewGroup] = []) {
        self.icons = icons
        self.groups = groups
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        icons = (try? c.decodeIfPresent([String: SessionIcon].self, forKey: .icons)) ?? [:]
        groups = (try? c.decodeIfPresent([ViewGroup].self, forKey: .groups)) ?? []
    }

    /// Puts a session in a group (nil: in none). It's in one group at most.
    public mutating func move(_ session: String, to group: String?) {
        for i in groups.indices { groups[i].sessions.removeAll { $0 == session } }
        if let group, let i = groups.firstIndex(where: { $0.id == group }) { groups[i].sessions.append(session) }
    }

    /// The group a session is in.
    public func group(of session: String) -> ViewGroup? { groups.first { $0.sessions.contains(session) } }
}

/// A timeline item's ID: `<byte offset of its record>.<its place in the record>`. Items sort by it.
public struct ItemID: Hashable, Comparable, Sendable, Codable, CustomStringConvertible {
    public var offset: UInt64
    public var index: Int

    public init(offset: UInt64, index: Int) {
        self.offset = offset
        self.index = index
    }

    public init?(_ text: String) {
        let parts = text.split(separator: ".", omittingEmptySubsequences: false)
        guard parts.count == 2, let offset = UInt64(parts[0]), let index = Int(parts[1]), index >= 0 else { return nil }
        self.init(offset: offset, index: index)
    }

    public var description: String { "\(offset).\(index)" }

    public static func < (a: ItemID, b: ItemID) -> Bool {
        (a.offset, a.index) < (b.offset, b.index)
    }

    public init(from decoder: Decoder) throws {
        let text = try decoder.singleValueContainer().decode(String.self)
        guard let id = ItemID(text) else {
            throw DecodingError.dataCorrupted(.init(codingPath: decoder.codingPath, debugDescription: "not an item ID: \(text)"))
        }
        self = id
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.singleValueContainer()
        try c.encode(description)
    }
}

/// One item of a session's timeline (`GET /v1/sessions/timeline`).
/// What a tool call does, as the node says it for every harness.
public enum ToolKind: String, Codable, Sendable {
    case shell, edit, read, search, web, agent, other

    public init(from decoder: Decoder) throws {
        self = ToolKind(rawValue: try decoder.singleValueContainer().decode(String.self)) ?? .other
    }
}

/// A tool an MCP server offers.
public struct MCPTool: Codable, Equatable, Sendable {
    public var server: String
    public var tool: String

    public init(server: String, tool: String) {
        self.server = server
        self.tool = tool
    }

    public var label: String { "\(server): \(tool)" }
}

public struct TimelineItem: Codable, Equatable, Sendable, Identifiable {
    public enum Kind: String, Codable, Sendable {
        case user, peer, assistant, thought, tool, result, notice, other

        public init(from decoder: Decoder) throws {
            self = Kind(rawValue: try decoder.singleValueContainer().decode(String.self)) ?? .other
        }
    }

    public struct Tool: Codable, Equatable, Sendable {
        public var id: String?
        public var name: String?
        public var summary: String?
        /// What the call does, whatever its harness calls it. Nil from a node that doesn't say yet.
        public var kind: ToolKind?
        public var command: String?
        public var file: String?
        public var url: String?
        public var mcp: MCPTool?

        public init(
            id: String? = nil, name: String? = nil, summary: String? = nil, kind: ToolKind? = nil,
            command: String? = nil, file: String? = nil, url: String? = nil, mcp: MCPTool? = nil
        ) {
            self.id = id
            self.name = name
            self.summary = summary
            self.kind = kind
            self.command = command
            self.file = file
            self.url = url
            self.mcp = mcp
        }

        /// The tool's name as a row shows it: "fleetlayer: me" for an MCP server's tool.
        public var label: String? { mcp?.label ?? name }
        /// Whether it runs a shell command: by kind, or by the harness's name on a node that gives no kind.
        public var isShell: Bool { kind.map { $0 == .shell } ?? runsShell(name) }
    }

    /// Who said a `user` item, when the control plane named them (a say on a node that isn't the person's own).
    public struct Speaker: Codable, Equatable, Sendable {
        public var person: String?
        public var name: String?
        public var via: String?
        /// The line the control plane typed in front of their words: `From <name> (<where>):`.
        public var line: String?

        public init(person: String? = nil, name: String? = nil, via: String? = nil, line: String? = nil) {
            self.person = person
            self.name = name
            self.via = via
            self.line = line
        }
    }

    public var id: ItemID
    public var kind: Kind
    public var at: String?
    public var text: String?
    public var speaker: Speaker?
    /// The text's whole length in bytes, when it was cut.
    public var cut: UInt64?
    public var from: String?
    public var tool: Tool?
    public var error: Bool?
    public var images: Int?

    public var date: Date? { parseTime(at) }

    public init(
        id: ItemID, kind: Kind, at: String? = nil, text: String? = nil, cut: UInt64? = nil, from: String? = nil,
        tool: Tool? = nil, error: Bool? = nil, images: Int? = nil, speaker: Speaker? = nil
    ) {
        self.id = id
        self.kind = kind
        self.at = at
        self.text = text
        self.cut = cut
        self.from = from
        self.tool = tool
        self.error = error
        self.images = images
        self.speaker = speaker
    }

    /// A person's words as a bubble shows them: without the line naming a speaker the control plane vouches for
    /// (their name goes over the bubble instead), and without what `spoken` leaves out. A "From …:" with no
    /// `speaker` was typed by someone, so it stays.
    public var said: String {
        var text = text ?? ""
        if let line = speaker?.line, !line.isEmpty, text.hasPrefix(line) {
            text = String(text.dropFirst(line.count))
            if text.hasPrefix(" ") { text.removeFirst() }
        }
        return spoken(text)
    }
}

/// One answer of `GET /v1/sessions/timeline`.
public struct TimelinePage: Decodable, Equatable, Sendable {
    public var sessionId: String
    public var epoch: String?
    public var size: UInt64
    public var offset: UInt64
    public var next: UInt64
    public var items: [TimelineItem]

    public init(sessionId: String, epoch: String?, size: UInt64, offset: UInt64, next: UInt64, items: [TimelineItem]) {
        self.sessionId = sessionId
        self.epoch = epoch
        self.size = size
        self.offset = offset
        self.next = next
        self.items = items
    }
}
