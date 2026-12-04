import AppKit
import ApproverKeys
import FleetlayerCore
import Foundation

// Fleetlayer Approve: shows one request an agent is waiting on and takes the person's answer, approving with Touch ID.
//
//   fleetlayer-approve                    set this Mac up, or show how it's set up
//   fleetlayer-approve --approval <id>    show that request
//   fleetlayer-approve --snapshots <dir>  development builds: pictures of the windows from made-up requests
//
// It's given only a request's ID. What it shows and signs is what the control plane answers for that ID.
// Exit codes: 0 decided here, 1 closed without an answer, 2 bad arguments, 3 answered elsewhere, 4 not set up,
// 5 no such request (or it can't be read).

func stop(_ message: String, _ code: Int32) -> Never {
    FileHandle.standardError.write(Data("fleetlayer-approve: \(message)\n".utf8))
    exit(code)
}

func value(after name: String, in arguments: [String]) -> String? {
    guard let at = arguments.firstIndex(of: name), at + 1 < arguments.count else { return nil }
    return arguments[at + 1]
}

let arguments = Array(CommandLine.arguments.dropFirst())

switch arguments.first {
case "--approval":
    guard arguments.count == 2, Approval.isID(arguments[1]) else { stop("--approval takes one request's ID and nothing else", 5) }
    guard let paired = Paired.load(), paired.active, let key = paired.key, let base = paired.base else {
        stop("not set up: open Fleetlayer Approve", 4)
    }
    let approver = Approver(Client(URLSessionTransport(base: base, token: paired.token)), keyID: key, fleet: paired.fleet)
    Prompt.run(ApprovalModel(id: arguments[1], approver: approver, host: base.host ?? ""))
case nil:
    // Opened by hand: set this Mac up, or show how it's set up.
    Prompt.run(nil)
#if DEBUG
    case "--try":
        // Development builds only: sets up against the address given, with no click, for trying the flow by script.
        guard arguments.count == 2 else { stop("--try takes an address", 2) }
        SetupModel.trying = arguments[1]
        Prompt.run(nil)
    case "--snapshots":
        // Development builds only: pictures of the windows, from made-up requests, into the folder given.
        guard arguments.count == 2 else { stop("--snapshots takes a folder", 2) }
        Snapshots.run(to: URL(fileURLWithPath: arguments[1]))
#endif
default:
    stop("usage: fleetlayer-approve [--approval <id>]", 2)
}
