import FleetlayerCore
import SwiftUI

/// Everything a request has, as the control plane sent it: the plain line, who asks, the target, how long an
/// approval holds, and the detail: the asker's own, marked as its own, or one the control plane wrote, shown as
/// Fleetlayer's. Drawn only from a fetched `ApprovalAnswer`.
public struct ApprovalContent: View {
    let answer: ApprovalAnswer

    public init(_ answer: ApprovalAnswer) {
        self.answer = answer
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            lineText(answer.parts, answer.line).font(.headline).fixedSize(horizontal: false, vertical: true)
                .accessibilityIdentifier("approval.line")
            VStack(alignment: .leading, spacing: 6) {
                // Who asks, unless the sentence already starts with them in the same words (nearly always).
                if !answer.askedByOpensLine { fact("Asked by", answer.askedBy ?? answer.request.from) }
                HStack(alignment: .firstTextBaseline, spacing: 10) {
                    Text("Asked").foregroundStyle(.secondary).frame(width: 70, alignment: .leading)
                    AskedAt(answer.request.createdAt).fixedSize(horizontal: false, vertical: true)
                }
                .font(.callout)
                .accessibilityIdentifier("approval.asked")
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
            } else if answer.request.detailIsFleetlayers, let detail = answer.request.detail, !detail.isEmpty {
                fleetlayers(FleetlayerDetail(detail))
            } else if let detail = answer.request.detail, !detail.isEmpty {
                VStack(alignment: .leading, spacing: 6) {
                    // The asker wrote this part: it's shown, never trusted, beside the bar that marks an agent's words.
                    if let reveal = RevealDetail(detail) {
                        if let why = reveal.why, !why.isEmpty { Text(why).fixedSize(horizontal: false, vertical: true) }
                        if let command = reveal.command, !command.isEmpty { fact("Runs", command, mono: true) }
                        if let cwd = reveal.cwd, !cwd.isEmpty { fact("In", cwd, mono: true) }
                        fact(reveal.refs.count == 1 ? "Secret" : "Secrets", reveal.refs.joined(separator: "\n"), mono: true)
                    } else {
                        Text(detail).font(.callout).fixedSize(horizontal: false, vertical: true).textSelection(.enabled)
                    }
                }
                .agentWords()
                .padding(10)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(.fill.quaternary, in: RoundedRectangle(cornerRadius: 8))
                .accessibilityIdentifier("approval.detail")
            }
        }
    }

    /// A detail the control plane wrote from what it stored (a proposed change: the diff, then the whole new text):
    /// the agent's one line on its own, beside the bar that marks its words, then every line as written, in a box that
    /// scrolls.
    private func fleetlayers(_ detail: FleetlayerDetail) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            if let reason = detail.reason, !reason.isEmpty {
                Text(verbatim: reason).font(.callout).fixedSize(horizontal: false, vertical: true).textSelection(.enabled)
                    .agentWords()
                    .padding(10)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(.fill.quaternary, in: RoundedRectangle(cornerRadius: 8))
                    .accessibilityIdentifier("approval.reason")
            }
            VStack(alignment: .leading, spacing: 6) {
                Text("From Fleetlayer").font(.caption).foregroundStyle(.secondary).textCase(.uppercase)
                ScrollView {
                    LazyVStack(alignment: .leading, spacing: 0) {
                        ForEach(detail.lines) { line in
                            Text(verbatim: line.text.isEmpty ? " " : line.text)
                                .font(.caption.monospaced())
                                .foregroundStyle(line.mark == .added ? Color.green : line.mark == .removed ? Color.red : Color.primary)
                                .fixedSize(horizontal: false, vertical: true)
                                .frame(maxWidth: .infinity, alignment: .leading)
                                .padding(.horizontal, 4)
                                .background(
                                    line.mark == .added ? Color.green.opacity(0.12) : line.mark == .removed ? Color.red.opacity(0.12) : Color.clear)
                        }
                    }
                    .textSelection(.enabled)
                    .padding(6)
                }
                .frame(maxHeight: 340)
                .background(.fill.quaternary, in: RoundedRectangle(cornerRadius: 8))
            }
            .accessibilityIdentifier("approval.detail")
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

extension View {
    /// Words an agent wrote, beside the orange bar that marks them as the agent's, never Fleetlayer's. No heading says
    /// whose they are (Nathan, 8 Dec 2026: "it's obvious"), as on Android (sc-11403).
    func agentWords() -> some View {
        frame(maxWidth: .infinity, alignment: .leading)
            .padding(.leading, 12)
            .overlay(alignment: .leading) { RoundedRectangle(cornerRadius: 2).fill(Color.orange).frame(width: 3) }
    }
}
