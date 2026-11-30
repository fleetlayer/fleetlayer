import SwiftUI
import UIKit

/// The message box. A text view of its own, not SwiftUI's field: that one can keep showing a message after it was
/// sent (its text is emptied while the keyboard still holds a correction, and the old text comes back). Here the
/// text view is emptied directly, and the keyboard's pending correction is dropped with it.
struct MessageField: UIViewRepresentable {
    @Binding var text: String
    var placeholder = "Message"
    /// The most lines it grows to before it scrolls.
    var lines = 6

    static let inset = UIEdgeInsets(top: 8, left: 14, bottom: 8, right: 14)
    /// How far the text view reaches under the rounded box it's drawn in: a thumb aiming at the box often lands just
    /// under it, and that strip is the text view's too.
    static let under: CGFloat = 8

    func makeCoordinator() -> Coordinator { Coordinator(self) }

    func makeUIView(context: Context) -> UITextView {
        let view = UITextView()
        view.delegate = context.coordinator
        view.font = .preferredFont(forTextStyle: .body)
        view.adjustsFontForContentSizeCategory = true
        view.backgroundColor = .clear
        // The space around the words is the text view's own, so a tap anywhere in the rounded box lands in it.
        view.textContainerInset = MessageField.inset
        view.textContainerInset.bottom += MessageField.under
        view.textContainer.lineFragmentPadding = 0
        view.isScrollEnabled = false
        view.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        let hint = UILabel()
        hint.text = placeholder
        hint.font = view.font
        hint.adjustsFontForContentSizeCategory = true
        hint.textColor = .placeholderText
        hint.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(hint)
        NSLayoutConstraint.activate([
            hint.leadingAnchor.constraint(equalTo: view.leadingAnchor, constant: MessageField.inset.left),
            hint.topAnchor.constraint(equalTo: view.topAnchor, constant: MessageField.inset.top),
        ])
        context.coordinator.hint = hint
        return view
    }

    func updateUIView(_ view: UITextView, context: Context) {
        context.coordinator.parent = self
        if view.text != text {
            // Whatever the keyboard was still composing goes too: it must not come back into an emptied box.
            if text.isEmpty, view.markedTextRange != nil { view.unmarkText() }
            view.text = text
            if text.isEmpty { view.inputDelegate?.textDidChange(view) }
        }
        context.coordinator.hint?.isHidden = !view.text.isEmpty
    }

    func sizeThatFits(_ proposal: ProposedViewSize, uiView view: UITextView, context: Context) -> CGSize? {
        // Always an answer, never the text view's own idea of its size: that is one long line, and a row given it
        // lets the words run out of the box. As wide as it's offered; asked how wide it could be, very.
        let offered = proposal.width ?? view.bounds.width
        guard offered > 0 else { return CGSize(width: 0, height: (view.font?.lineHeight ?? 20) + MessageField.inset.top + MessageField.inset.bottom + MessageField.under) }
        let width = offered.isFinite ? offered : 4000
        let line = view.font?.lineHeight ?? 20
        let wanted = view.sizeThatFits(CGSize(width: width, height: .greatestFiniteMagnitude)).height
        let around = MessageField.inset.top + MessageField.inset.bottom + MessageField.under
        let most = line * CGFloat(lines) + around
        let scrolls = wanted > most + 1
        if view.isScrollEnabled != scrolls { view.isScrollEnabled = scrolls }
        return CGSize(width: width, height: min(max(wanted, line + around), most))
    }

    final class Coordinator: NSObject, UITextViewDelegate {
        var parent: MessageField
        weak var hint: UILabel?

        init(_ parent: MessageField) { self.parent = parent }

        func textViewDidChange(_ view: UITextView) {
            hint?.isHidden = !view.text.isEmpty
            if parent.text != view.text { parent.text = view.text }
            view.invalidateIntrinsicContentSize()
        }
    }
}
