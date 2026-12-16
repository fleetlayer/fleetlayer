// Generated from crates/fleetlayer-protocol/copy.toml, Fleetlayer's copy deck. Don't edit: change the deck, then run scripts/on-dev copy.

package ai.fleetlayer.mobile.core

object Copy {
    object Approval {
        const val approve: String = "Approve"
        fun approved(line: String, id: String): String = "Approved: ${line}. (${id})"
        fun call(what: String): String = "wants to call ${what}"
        const val capOff: String = "wants to turn off the overflow account's daily cap"
        fun connect(host: String): String = "wants to connect to ${host}"
        fun denied(line: String, id: String): String = "Denied: ${line}. (${id})"
        const val deny: String = "Deny"
        const val everyone: String = "everyone"
        const val keepSpending: String = "wants to spend more extra usage, past your daily cap"
        const val may: String = "may"
        fun message(whom: String): String = "wants to message ${whom}"
        fun messageBetween(from: String, to: String): String = "Messages from ${from} to ${to}"
        fun openWindow(name: String): String = "wants to open the ${name} window"
        fun other(verb: String, what: String): String = "wants to ${verb} ${what}"
        fun proposeInstructions(whom: String): String = "proposes new fleet instructions for ${whom}"
        fun raiseCap(amount: String): String = "wants to raise the overflow account's daily cap to ${amount}"
        fun read(what: String): String = "wants to read ${what}"
        const val reveal: String = "wants a secret from 1Password"
        const val revoke: String = "Revoke"
        fun revoked(line: String, id: String): String = "Revoked: ${line}. (${id})"
        fun run(what: String): String = "wants to run ${what}"
        fun send(what: String, machine: String): String = "wants to send ${what} to ${machine}"
        fun sendSet(set: String, machine: String): String = "wants to send its ${set} set to ${machine}"
        fun sentence(who: String, ask: String): String = "${who} ${ask}"
        const val someoneElseDecides: String = "Someone else decides"
        fun startNamed(name: String, machine: String): String = "wants to start a session ${name} on ${machine}"
        fun startOn(machine: String): String = "wants to start a session on ${machine}"
        fun typeInto(what: String): String = "wants to type into ${what}"
        fun useTool(what: String): String = "wants to use ${what}"
        fun write(what: String): String = "wants to write to ${what}"
        fun writtenBy(who: String): String = "written by ${who}"
        object Subject {
            fun command(name: String, machine: String): String = "the ${name} command on ${machine}"
            fun machine(machine: String): String = "the machine ${machine}"
            const val overflow: String = "the overflow account"
            fun plugin(name: String, machine: String): String = "the ${name} plugin on ${machine}"
            fun tool(machine: String, name: String): String = "${machine}'s ${name}"
            fun toolCall(what: String, tool: String, machine: String): String = "${what}, a tool of the ${tool} plugin on ${machine}"
        }
    }
    object Common {
        const val copied: String = "Copied"
        const val copy: String = "Copy"
    }
    object Empty {
        object Machines {
            const val body: String = "Run this on a computer to add it."
            const val noSessionsYet: String = "No sessions yet"
            const val title: String = "Your computers show up here"
        }
        object Overview {
            const val body: String = "Run this on the computer your agents work on. It shows up here within a minute."
            fun firstSession(machine: String): String = "Your computer ${machine} is connected. Start a session here, or in your terminal as you always do."
            const val learn: String = "How adding a computer works"
            const val title: String = "Add your first computer"
        }
        object Sessions {
            const val addComputer: String = "Add a computer"
            const val body: String = "Start one here, or in your terminal as you always do."
            const val filtered: String = "No sessions here"
            const val noComputer: String = "Add a computer first, then start a session on it."
            const val start: String = "Start a session"
            const val terminalOnly: String = "Start one in your terminal as you always do. It shows up here."
            const val title: String = "Your sessions show up here"
        }
        object Todo {
            const val partial: String = "Nothing waiting from your other machines"
            const val title: String = "All caught up"
        }
    }
    object NewSession {
        object Setup {
            fun command(tab: String): String = "fleetlayer attach ${tab}"
            fun firstRun(harness: String, machine: String, command: String): String = "${harness} needs its first-time setup on ${machine}. To finish it, run ${command} there."
            fun login(harness: String, machine: String, command: String): String = "${harness} needs you to sign in on ${machine}. To sign in, run ${command} there."
            fun trust(harness: String, folder: String, machine: String, command: String): String = "${harness} is asking whether to trust ${folder} on ${machine}. To answer, run ${command} there."
        }
    }
    object Prompt {
        const val hasPlan: String = "Has a plan to approve"
        const val hasQuestion: String = "Has a question"
        fun wantsToRun(tool: String): String = "Wants to run ${tool}"
    }
    object Refusal {
        const val askAdmins: String = "If you need it, ask one of your fleet's admins."
        fun event(who: String, verb: String, what: String): String = "Refused: ${who} can't ${verb} ${what}"
        fun youCant(verb: String, what: String): String = "You can't ${verb} ${what}."
        object Verb {
            const val admin: String = "manage"
            const val answer: String = "answer the prompts of"
            const val attach: String = "chat in"
            const val call: String = "use"
            const val close: String = "close"
            const val command: String = "send commands to"
            const val connect: String = "connect to"
            const val email: String = "email"
            const val interrupt: String = "interrupt"
            const val message: String = "message"
            const val publish: String = "post to"
            const val putSecret: String = "put secrets on"
            const val read: String = "see"
            const val run: String = "run"
            const val share: String = "share"
            const val signIn: String = "use"
            const val spend: String = "spend extra usage on"
            const val start: String = "start a session on"
            const val subscribe: String = "follow"
            const val useTool: String = "use"
            const val write: String = "change"
        }
    }
    object Session {
        fun everyOnMachine(machine: String): String = "every session on ${machine}"
        fun onMachine(name: String, machine: String): String = "${name} on ${machine}"
        object Moved {
            fun by(who: String): String = "Moved to another account by ${who}"
            const val byRotation: String = "Moved to another account by the account rotation"
        }
        object Saving {
            fun tierWaits(tier: String): String = "Tier ${tier} sessions wait until it recovers."
            fun until(time: String): String = "Saving usage until ${time}"
        }
    }
    object Status {
        const val finished: String = "Finished"
        const val idle: String = "Idle"
        const val justFinished: String = "Just finished"
        const val needsYou: String = "Needs you"
        const val other: String = "Other"
        const val outOfUsage: String = "Out of usage"
        const val savingUsage: String = "Saving usage"
        const val unread: String = "Unread"
        const val working: String = "Working"
    }
    object Usage {
        object Choose {
            fun from(account: String): String = "Extra usage on ${account}"
            fun left(left: String, limit: String): String = "${left} is left of the ${limit} monthly limit."
            fun rate(amount: String): String = "Spending about ${amount} an hour now."
            fun showAll(count: String): String = "Show all ${count}"
            const val showFewer: String = "Show fewer"
            fun spent(harness: String, account: String): String = "Every ${harness} account is spent. The sessions you tick keep working now, paid with ${account}'s extra usage."
            fun spentUntil(harness: String, time: String, account: String): String = "Every ${harness} account is spent until ${time}. The sessions you tick keep working now, paid with ${account}'s extra usage."
            fun switchSpent(harness: String, account: String): String = "Every ${harness} account is spent. The sessions you switch on keep working now, paid with ${account}'s extra usage."
            fun switchSpentUntil(harness: String, time: String, account: String): String = "Every ${harness} account is spent until ${time}. The sessions you switch on keep working now, paid with ${account}'s extra usage."
        }
    }
}
