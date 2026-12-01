import FleetlayerCore
import SwiftUI

/// Everything a request has, as the control plane sent it: the plain line, who asks, the target, how long an
/// approval holds, and the asker's own detail, marked as its own. Drawn only from a fetched `ApprovalAnswer`.
public struct ApprovalContent: View {
    let answer: ApprovalAnswer

    public init(_ answer: ApprovalAnswer) {
        self.answer = answer
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text(answer.line).font(.headline).fixedSize(horizontal: false, vertical: true)
                .accessibilityIdentifier("approval.line")
            VStack(alignment: .leading, spacing: 6) {
                fact("Asked by", answer.request.from)
                fact("Target", answer.request.to, mono: true)
                fact("Holds", answer.request.holds)
            }
            if answer.request.enrols != nil, let device = EnrolDetail(answer.request.detail) {
                // The control plane wrote this detail itself: the device asking to approve as the person.
                VStack(alignment: .leading, spacing: 6) {
                    fact("Device", device.name)
                    fact("From", device.node)
                    fact("Approves", device.signFingerprint, mono: true)
                    fact("Reads", device.readFingerprint, mono: true)
                    Text("Approve only if you're setting that device up now and it shows these two fingerprints.")
                        .font(.footnote).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
                        .padding(.top, 4)
                }
                .padding(10)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(.fill.quaternary, in: RoundedRectangle(cornerRadius: 8))
                .accessibilityIdentifier("approval.device")
            } else if let detail = answer.request.detail, !detail.isEmpty {
                VStack(alignment: .leading, spacing: 6) {
                    // The asker wrote this part: it's shown, never trusted.
                    Text("In its own words").font(.caption).foregroundStyle(.secondary).textCase(.uppercase)
                    if let reveal = RevealDetail(detail) {
                        if let why = reveal.why, !why.isEmpty { Text(why).fixedSize(horizontal: false, vertical: true) }
                        if let command = reveal.command, !command.isEmpty { fact("Runs", command, mono: true) }
                        if let cwd = reveal.cwd, !cwd.isEmpty { fact("In", cwd, mono: true) }
                        fact(reveal.refs.count == 1 ? "Secret" : "Secrets", reveal.refs.joined(separator: "\n"), mono: true)
                    } else {
                        Text(detail).font(.callout).fixedSize(horizontal: false, vertical: true).textSelection(.enabled)
                    }
                }
                .padding(10)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(.fill.quaternary, in: RoundedRectangle(cornerRadius: 8))
                .accessibilityIdentifier("approval.detail")
            }
        }
    }

    private func fact(_ name: String, _ value: String, mono: Bool = false) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 10) {
            Text(name).foregroundStyle(.secondary).frame(width: 70, alignment: .leading)
            Text(value).font(mono ? .callout.monospaced() : .callout).fixedSize(horizontal: false, vertical: true)
                .textSelection(.enabled)
        }
        .font(.callout)
    }
}
