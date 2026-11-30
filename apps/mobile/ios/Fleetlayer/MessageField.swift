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

    /// The space around the words, inside the rounded box: the text view's own, so a tap anywhere in the box lands
    /// in it.
    static let inset = UIEdgeInsets(top: 8, left: 14, bottom: 8, right: 14)
    /// How far the view reaches under the rounded box: a thumb aiming at the box often lands just under it, and a
    /// tap in that strip starts typing too. Nothing is drawn there.
    static let under: CGFloat = 8

    func makeCoordinator() -> Coordinator { Coordinator(self) }

    func makeUIView(context: Context) -> MessageBox {
        let box = MessageBox()
        let view = box.text
        view.delegate = context.coordinator
        view.font = .preferredFont(forTextStyle: .body)
        view.adjustsFontForContentSizeCategory = true
        view.backgroundColor = .clear
        view.textContainerInset = MessageField.inset
        view.textContainer.lineFragmentPadding = 0
        view.isScrollEnabled = false
        // Nothing of the words shows outside the box, however many lines there are.
        view.clipsToBounds = true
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
        context.coordinator.box = box
        return box
    }

    func updateUIView(_ box: MessageBox, context: Context) {
        let view = box.text
        context.coordinator.parent = self
        if view.text != text {
            // Whatever the keyboard was still composing goes too: it must not come back into an emptied box.
            if text.isEmpty, view.markedTextRange != nil { view.unmarkText() }
            view.text = text
            if text.isEmpty { view.inputDelegate?.textDidChange(view) }
        }
        context.coordinator.hint?.isHidden = !view.text.isEmpty
    }

    func sizeThatFits(_ proposal: ProposedViewSize, uiView box: MessageBox, context: Context) -> CGSize? {
        let view = box.text
        let line = view.font?.lineHeight ?? 20
        let around = MessageField.inset.top + MessageField.inset.bottom
        // Always an answer, never the text view's own idea of its size: that is one long line, and a row given it
        // lets the words run out of the box. As wide as it's offered; asked how wide it could be, very.
        let offered = proposal.width ?? box.bounds.width
        guard offered > 0 else { return CGSize(width: 0, height: line + around + MessageField.under) }
        let width = offered.isFinite ? offered : 4000
        let wanted = view.sizeThatFits(CGSize(width: width, height: .greatestFiniteMagnitude)).height
        let most = line * CGFloat(lines) + around
        let scrolls = wanted > most + 1
        if view.isScrollEnabled != scrolls { view.isScrollEnabled = scrolls }
        return CGSize(width: width, height: min(max(wanted, line + around), most) + MessageField.under)
    }

    final class Coordinator: NSObject, UITextViewDelegate {
        var parent: MessageField
        weak var hint: UILabel?
        weak var box: MessageBox?

        init(_ parent: MessageField) { self.parent = parent }

        func textViewDidChange(_ view: UITextView) {
            hint?.isHidden = !view.text.isEmpty
            if parent.text != view.text { parent.text = view.text }
            // Its height follows the words (a new line, a line gone): asked for again now.
            box?.invalidateIntrinsicContentSize()
            // The cursor's line is in view once the box has its new height.
            DispatchQueue.main.async { [weak view] in
                guard let view, let range = view.selectedTextRange else { return }
                view.scrollRectToVisible(view.caretRect(for: range.end), animated: false)
            }
        }
    }
}

/// The text view, and under it a strip that takes taps for it.
final class MessageBox: UIView {
    let text = UITextView()

    override init(frame: CGRect) {
        super.init(frame: frame)
        addSubview(text)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError() }

    override func layoutSubviews() {
        super.layoutSubviews()
        let frame = CGRect(x: 0, y: 0, width: bounds.width, height: max(0, bounds.height - MessageField.under))
        if text.frame != frame { text.frame = frame }
    }

    override func touchesEnded(_ touches: Set<UITouch>, with event: UIEvent?) {
        super.touchesEnded(touches, with: event)
        // Only the strip's taps reach here: the text view takes its own.
        text.becomeFirstResponder()
    }
}
