import AppKit
import ApproverKeys
import FleetlayerCore
import Foundation

// Fleetlayer Approve: shows one request an agent is waiting on and takes the person's answer, approving with Touch ID.
//
//   fleetlayer-approve keys                                    make this Mac's two keys if missing; print their public halves
//   fleetlayer-approve configure --server <https://…> --key <apk_…>   store where to call and as which key
//   fleetlayer-approve --approval <id>                         show that request
//
// It's given only a request's ID. What it shows and signs is what the control plane answers for that ID.
// Exit codes: 0 decided here, 1 closed without an answer, 2 bad arguments, 3 answered elsewhere, 4 not configured,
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
case "keys":
    do {
        let keys = try ApproverKeys().make()
        let out = ["signKey": keys.sign.base64EncodedString(), "readKey": keys.read.base64EncodedString()]
        print(String(decoding: try JSONSerialization.data(withJSONObject: out, options: [.sortedKeys, .withoutEscapingSlashes]), as: UTF8.self))
        exit(0)
    } catch {
        stop("couldn't make this Mac's keys: \(error)", 1)
    }
case "configure":
    guard let server = value(after: "--server", in: arguments), let key = value(after: "--key", in: arguments) else {
        stop("configure needs --server <https address> and --key <key id>", 2)
    }
    let config = Config(server: server, key: key)
    guard config.base != nil else { stop("--server must be an https address (http only for this machine)", 2) }
    guard Approval.isID(key) else { stop("--key isn't a key's ID", 2) }
    do { try config.save() } catch { stop("couldn't store that: \(error)", 1) }
    exit(0)
case "--approval":
    guard arguments.count == 2, Approval.isID(arguments[1]) else { stop("--approval takes one request's ID and nothing else", 5) }
    guard let config = Config.load(), let base = config.base else { stop("not configured: run `fleetlayer approver enroll`", 4) }
    let approver = Approver(Client(URLSessionTransport(base: base)), keyID: config.key)
    Prompt.run(ApprovalModel(id: arguments[1], approver: approver, host: base.host ?? ""))
case nil:
    // Opened by hand: say whether this Mac is set up.
    Prompt.run(nil)
default:
    stop("usage: fleetlayer-approve keys | configure --server <address> --key <id> | --approval <id>", 2)
}
