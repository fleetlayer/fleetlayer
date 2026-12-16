// Generated from crates/fleetlayer-protocol/copy.toml, Fleetlayer's copy deck. Don't edit: change the deck, then run scripts/on-dev copy.

// swiftlint:disable all
public enum Copy {
    public enum Approval {
        public static let approve = "Approve"
        public static func approved(line: String, id: String) -> String { "Approved: \(line). (\(id))" }
        public static func call(what: String) -> String { "wants to call \(what)" }
        public static let capOff = "wants to turn off the overflow account's daily cap"
        public static func connect(host: String) -> String { "wants to connect to \(host)" }
        public static func denied(line: String, id: String) -> String { "Denied: \(line). (\(id))" }
        public static let deny = "Deny"
        public static let everyone = "everyone"
        public static let keepSpending = "wants to spend more extra usage, past your daily cap"
        public static let may = "may"
        public static func message(whom: String) -> String { "wants to message \(whom)" }
        public static func messageBetween(from: String, to: String) -> String { "Messages from \(from) to \(to)" }
        public static func openWindow(name: String) -> String { "wants to open the \(name) window" }
        public static func other(verb: String, what: String) -> String { "wants to \(verb) \(what)" }
        public static func proposeInstructions(whom: String) -> String { "proposes new fleet instructions for \(whom)" }
        public static func raiseCap(amount: String) -> String { "wants to raise the overflow account's daily cap to \(amount)" }
        public static func read(what: String) -> String { "wants to read \(what)" }
        public static let reveal = "wants a secret from 1Password"
        public static let revoke = "Revoke"
        public static func revoked(line: String, id: String) -> String { "Revoked: \(line). (\(id))" }
        public static func run(what: String) -> String { "wants to run \(what)" }
        public static func send(what: String, machine: String) -> String { "wants to send \(what) to \(machine)" }
        public static func sendSet(set: String, machine: String) -> String { "wants to send its \(set) set to \(machine)" }
        public static func sentence(who: String, ask: String) -> String { "\(who) \(ask)" }
        public static let someoneElseDecides = "Someone else decides"
        public static func startNamed(name: String, machine: String) -> String { "wants to start a session \(name) on \(machine)" }
        public static func startOn(machine: String) -> String { "wants to start a session on \(machine)" }
        public static func typeInto(what: String) -> String { "wants to type into \(what)" }
        public static func useTool(what: String) -> String { "wants to use \(what)" }
        public static func write(what: String) -> String { "wants to write to \(what)" }
        public static func writtenBy(who: String) -> String { "written by \(who)" }
        public enum Subject {
            public static func command(name: String, machine: String) -> String { "the \(name) command on \(machine)" }
            public static func machine(machine: String) -> String { "the machine \(machine)" }
            public static let overflow = "the overflow account"
            public static func plugin(name: String, machine: String) -> String { "the \(name) plugin on \(machine)" }
            public static func tool(machine: String, name: String) -> String { "\(machine)'s \(name)" }
            public static func toolCall(what: String, tool: String, machine: String) -> String { "\(what), a tool of the \(tool) plugin on \(machine)" }
        }
    }
    public enum Common {
        public static let copied = "Copied"
        public static let copy = "Copy"
    }
    public enum Empty {
        public enum Machines {
            public static let body = "Run this on a computer to add it."
            public static let noSessionsYet = "No sessions yet"
            public static let title = "Your computers show up here"
        }
        public enum Overview {
            public static let body = "Run this on the computer your agents work on. It shows up here within a minute."
            public static func firstSession(machine: String) -> String { "Your computer \(machine) is connected. Start a session here, or in your terminal as you always do." }
            public static let learn = "How adding a computer works"
            public static let title = "Add your first computer"
        }
        public enum Sessions {
            public static let addComputer = "Add a computer"
            public static let body = "Start one here, or in your terminal as you always do."
            public static let filtered = "No sessions here"
            public static let noComputer = "Add a computer first, then start a session on it."
            public static let start = "Start a session"
            public static let terminalOnly = "Start one in your terminal as you always do. It shows up here."
            public static let title = "Your sessions show up here"
        }
        public enum Todo {
            public static let partial = "Nothing waiting from your other machines"
            public static let title = "All caught up"
        }
    }
    public enum NewSession {
        public enum Setup {
            public static func command(tab: String) -> String { "fleetlayer attach \(tab)" }
            public static func firstRun(harness: String, machine: String, command: String) -> String { "\(harness) needs its first-time setup on \(machine). To finish it, run \(command) there." }
            public static func login(harness: String, machine: String, command: String) -> String { "\(harness) needs you to sign in on \(machine). To sign in, run \(command) there." }
            public static func trust(harness: String, folder: String, machine: String, command: String) -> String { "\(harness) is asking whether to trust \(folder) on \(machine). To answer, run \(command) there." }
        }
    }
    public enum Prompt {
        public static let hasPlan = "Has a plan to approve"
        public static let hasQuestion = "Has a question"
        public static func wantsToRun(tool: String) -> String { "Wants to run \(tool)" }
    }
    public enum Refusal {
        public static let askAdmins = "If you need it, ask one of your fleet's admins."
        public static func event(who: String, verb: String, what: String) -> String { "Refused: \(who) can't \(verb) \(what)" }
        public static func youCant(verb: String, what: String) -> String { "You can't \(verb) \(what)." }
        public enum Verb {
            public static let admin = "manage"
            public static let answer = "answer the prompts of"
            public static let attach = "chat in"
            public static let call = "use"
            public static let close = "close"
            public static let command = "send commands to"
            public static let connect = "connect to"
            public static let email = "email"
            public static let interrupt = "interrupt"
            public static let message = "message"
            public static let publish = "post to"
            public static let putSecret = "put secrets on"
            public static let read = "see"
            public static let run = "run"
            public static let share = "share"
            public static let signIn = "use"
            public static let spend = "spend extra usage on"
            public static let start = "start a session on"
            public static let subscribe = "follow"
            public static let useTool = "use"
            public static let write = "change"
        }
    }
    public enum Session {
        public static func everyOnMachine(machine: String) -> String { "every session on \(machine)" }
        public static func onMachine(name: String, machine: String) -> String { "\(name) on \(machine)" }
        public enum Moved {
            public static func by(who: String) -> String { "Moved to another account by \(who)" }
            public static let byRotation = "Moved to another account by the account rotation"
        }
        public enum Saving {
            public static func tierWaits(tier: String) -> String { "Tier \(tier) sessions wait until it recovers." }
            public static func until(time: String) -> String { "Saving usage until \(time)" }
        }
    }
    public enum Status {
        public static let finished = "Finished"
        public static let idle = "Idle"
        public static let justFinished = "Just finished"
        public static let needsYou = "Needs you"
        public static let other = "Other"
        public static let outOfUsage = "Out of usage"
        public static let savingUsage = "Saving usage"
        public static let unread = "Unread"
        public static let working = "Working"
    }
    public enum Usage {
        public enum Choose {
            public static func from(account: String) -> String { "Extra usage on \(account)" }
            public static func left(left: String, limit: String) -> String { "\(left) is left of the \(limit) monthly limit." }
            public static func rate(amount: String) -> String { "Spending about \(amount) an hour now." }
            public static func showAll(count: String) -> String { "Show all \(count)" }
            public static let showFewer = "Show fewer"
            public static func spent(harness: String, account: String) -> String { "Every \(harness) account is spent. The sessions you tick keep working now, paid with \(account)'s extra usage." }
            public static func spentUntil(harness: String, time: String, account: String) -> String { "Every \(harness) account is spent until \(time). The sessions you tick keep working now, paid with \(account)'s extra usage." }
            public static func switchSpent(harness: String, account: String) -> String { "Every \(harness) account is spent. The sessions you switch on keep working now, paid with \(account)'s extra usage." }
            public static func switchSpentUntil(harness: String, time: String, account: String) -> String { "Every \(harness) account is spent until \(time). The sessions you switch on keep working now, paid with \(account)'s extra usage." }
        }
    }
}
