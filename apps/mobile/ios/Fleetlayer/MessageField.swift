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

    func makeCoordinator() -> Coordinator { Coordinator(self) }

    func makeUIView(context: Context) -> UITextView {
        let view = UITextView()
        view.delegate = context.coordinator
        view.font = .preferredFont(forTextStyle: .body)
        view.adjustsFontForContentSizeCategory = true
        view.backgroundColor = .clear
        view.textContainerInset = .zero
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
            hint.leadingAnchor.constraint(equalTo: view.leadingAnchor), hint.topAnchor.constraint(equalTo: view.topAnchor),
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
        let width = proposal.width ?? view.bounds.width
        guard width > 0, width.isFinite else { return nil }
        let line = view.font?.lineHeight ?? 20
        let wanted = view.sizeThatFits(CGSize(width: width, height: .greatestFiniteMagnitude)).height
        let most = line * CGFloat(lines)
        let scrolls = wanted > most + 1
        if view.isScrollEnabled != scrolls { view.isScrollEnabled = scrolls }
        return CGSize(width: width, height: min(max(wanted, line), most))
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
