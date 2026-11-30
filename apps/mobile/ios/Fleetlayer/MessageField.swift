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
            // Once the box has its new height, the words sit where they should in it.
            DispatchQueue.main.async { [weak box] in box?.settle() }
        }

        func textViewDidChangeSelection(_ view: UITextView) {
            DispatchQueue.main.async { [weak box] in box?.settle() }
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
        settle()
    }

    /// Put the words where they belong in the box. A text view scrolls itself to its cursor before the box has grown
    /// for the new line (a return, a correction taken), and is then left scrolled part of a line down: the words sit
    /// low, the cursor's line is cut, and the space under the last line is gone.
    func settle() {
        guard text.bounds.height > 0, !text.isTracking, !text.isDecelerating else { return }
        text.layoutIfNeeded()
        let most = max(0, text.contentSize.height - text.bounds.height)
        var y = min(max(0, text.contentOffset.y), most)
        if most < 1 {
            // Everything fits: nothing is scrolled.
            y = 0
        } else if let range = text.selectedTextRange {
            // The cursor's line is whole, with the box's own space above or under it.
            let caret = text.caretRect(for: range.end)
            if caret.minY.isFinite, caret.maxY.isFinite {
                let (top, bottom) = (caret.minY - MessageField.inset.top, caret.maxY + MessageField.inset.bottom)
                if bottom > y + text.bounds.height { y = bottom - text.bounds.height }
                if top < y { y = top }
                y = min(max(0, y), most)
            }
        }
        if abs(text.contentOffset.y - y) > 0.5 { text.setContentOffset(CGPoint(x: 0, y: y), animated: false) }
    }

    override func touchesEnded(_ touches: Set<UITouch>, with event: UIEvent?) {
        super.touchesEnded(touches, with: event)
        // Only the strip's taps reach here: the text view takes its own.
        text.becomeFirstResponder()
    }
}
