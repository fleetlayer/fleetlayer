import FleetlayerCore
import SwiftUI

/// A control plane's sentence as text, styled the way every Fleetlayer app shows one (DESIGN.md): names in the text's
/// font, computers in the secondary colour, code in mono. Falls back to the plain line when there are no parts (an
/// older control plane).
public func lineText(_ parts: [LinePart]?, _ line: String) -> Text {
    guard let parts, !parts.isEmpty else { return Text(line) }
    return parts.reduce(Text(verbatim: "")) { text, part in
        let piece = Text(verbatim: part.text)
        switch part.kind {
        case .text, .name: return text + piece
        case .machine: return text + piece.foregroundColor(.secondary)
        case .code: return text + piece.monospaced()
        }
    }
}
