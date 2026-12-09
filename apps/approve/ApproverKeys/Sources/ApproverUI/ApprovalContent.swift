import FleetlayerCore
import SwiftUI

/// Everything a request has, as the control plane sent it: the plain line, who asks, the target, how long an
/// approval holds, and the detail: the asker's own, marked as its own, or one the control plane wrote, shown as
/// Fleetlayer's. Drawn only from a fetched `ApprovalAnswer`.
public struct ApprovalContent: View {
    let answer: ApprovalAnswer
    @Environment(\.colorScheme) private var scheme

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

    /// A detail the control plane wrote from what it stored (a proposed change): read in its parts, the outside-data
    /// warning, who proposes what, the agent's one line beside the bar that marks its words, the diff, then the whole
    /// new text, each box scrolling. A detail that doesn't read as its parts shows every line as written, under "From
    /// Fleetlayer".
    private func fleetlayers(_ detail: FleetlayerDetail) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            if let outside = detail.parts?.outside {
                Label { Text(verbatim: outside).fixedSize(horizontal: false, vertical: true) } icon: {
                    Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(.orange)
                }
                .font(.callout)
                .padding(10)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(Color.orange.opacity(0.12), in: RoundedRectangle(cornerRadius: 8))
                .accessibilityIdentifier("approval.outside")
            }
            if let reason = detail.reason, !reason.isEmpty {
                Text(verbatim: reason).font(.callout).fixedSize(horizontal: false, vertical: true).textSelection(.enabled)
                    .agentWords()
                    .padding(10)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(.fill.quaternary, in: RoundedRectangle(cornerRadius: 8))
                    .accessibilityIdentifier("approval.reason")
            }
            // Everything under this heading is the control plane's own words, built from what it stored.
            VStack(alignment: .leading, spacing: 6) {
                Text("From Fleetlayer").font(.caption).foregroundStyle(.secondary).textCase(.uppercase)
                if let parts = detail.parts {
                    Text(withCode(parts.summary)).font(.callout).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
                        .textSelection(.enabled)
                    label("The change").padding(.top, 2)
                    codeBox(parts.change, height: 220, hunks: true).accessibilityIdentifier("approval.change")
                    HStack(alignment: .firstTextBaseline, spacing: 8) {
                        label("The new text in full")
                        Text(verbatim: parts.fullNote).font(.caption).foregroundStyle(.tertiary).lineLimit(1)
                    }
                    .padding(.top, 2)
                    codeBox(parts.full, height: 220).accessibilityIdentifier("approval.full")
                } else {
                    codeBox(detail.lines, height: 340)
                }
            }
            .accessibilityIdentifier("approval.detail")
        }
    }

    private func label(_ text: String) -> some View {
        Text(text).font(.caption.weight(.semibold)).foregroundStyle(.secondary)
    }

    /// Lines in the code face in a box that scrolls, a diff's added and removed lines tinted.
    /// The control plane's words with each `backticked` name in the monospaced face, without its backticks.
    private func withCode(_ text: String) -> AttributedString {
        FleetlayerDetail.runs(text).reduce(into: AttributedString()) { all, run in
            var piece = AttributedString(run.text)
            if run.code { piece.font = .callout.monospaced() }
            all += piece
        }
    }

    /// A diff's added and removed words: dark enough to read on their pale tint in light mode, as on the phone.
    private func ink(_ mark: FleetlayerDetail.Mark?) -> Color {
        let dark = scheme == .dark
        switch mark {
        case .added: return dark ? Color(red: 0.50, green: 0.84, blue: 0.60) : Color(red: 0.11, green: 0.42, blue: 0.22)
        case .removed: return dark ? Color(red: 1.0, green: 0.56, blue: 0.52) : Color(red: 0.65, green: 0.15, blue: 0.13)
        case nil: return .primary
        }
    }

    /// `hunks`: the lines are a diff, whose "@@ -2,3 +2,4 @@" headers say nothing to a reader. The first is left out
    /// and each later one becomes a thin rule between hunks; every other line of a diff starts with a space, + or -.
    private func codeBox(_ lines: [FleetlayerDetail.Line], height: CGFloat, hunks: Bool = false) -> some View {
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 0) {
                ForEach(Array(lines.enumerated()), id: \.element.id) { n, line in
                    if hunks && line.text.hasPrefix("@@") {
                        if n > 0 { Divider().padding(.vertical, 5) }
                    } else {
                        Text(verbatim: line.text.isEmpty ? " " : line.text)
                            .font(.caption.monospaced())
                            .foregroundStyle(ink(line.mark))
                            .fixedSize(horizontal: false, vertical: true)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .padding(.horizontal, 4)
                            .background(
                                line.mark == .added ? Color.green.opacity(0.12) : line.mark == .removed ? Color.red.opacity(0.12) : Color.clear)
                    }
                }
            }
            .textSelection(.enabled)
            .padding(6)
        }
        .frame(maxHeight: height)
        .background(.fill.quaternary, in: RoundedRectangle(cornerRadius: 8))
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
