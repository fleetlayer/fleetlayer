import FleetlayerCore
import SwiftUI
import UIKit

/// A conversation's list. It's a collection view, not a SwiftUI stack, because a chat has to do three things a lazy
/// stack can't promise: end exactly where its content ends (heights are measured, never guessed), stay at the bottom
/// while the reader is there, and keep the reader's place when older history arrives above or new messages below.
struct ChatList<Cell: View>: UIViewRepresentable {
    let entries: [ChatEntry]
    var animated = true
    /// Whether the reader has scrolled away from the newest message.
    var away: Binding<Bool>?
    /// Changes when the list should go back to the newest message.
    var jump = 0
    /// A row to bring to the middle of the screen and light up for a moment (a search's hit), and a count that
    /// changes each time it's asked for.
    var reveal: (id: String, count: Int)?
    /// How tall the bar above the keyboard is (the message box): a drag down the list starts taking the keyboard
    /// away when the finger reaches the bar's top, not the keyboard's.
    var bar: CGFloat = 0
    /// The reader is near the top: older history is wanted.
    let nearTop: () -> Void
    @ViewBuilder let cell: (ChatEntry) -> Cell

    func makeCoordinator() -> Coordinator { Coordinator(self) }

    func makeUIView(context: Context) -> ChatCollectionView {
        var list = UICollectionLayoutListConfiguration(appearance: .plain)
        list.showsSeparators = false
        list.backgroundColor = .clear
        let view = ChatCollectionView(frame: .zero, collectionViewLayout: UICollectionViewCompositionalLayout.list(using: list))
        view.backgroundColor = .clear
        view.keyboardDismissMode = .interactive
        // A little air between the last message and the message box.
        view.contentInset.bottom = 10
        view.alwaysBounceVertical = true
        view.allowsSelection = false
        view.delegate = context.coordinator
        context.coordinator.attach(view)
        // A tap anywhere in the conversation puts the keyboard away. Buttons and links under it still get the tap.
        let tap = UITapGestureRecognizer(target: context.coordinator, action: #selector(Coordinator.tapped))
        tap.cancelsTouchesInView = false
        tap.delegate = context.coordinator
        view.addGestureRecognizer(tap)
        return view
    }

    func updateUIView(_ view: ChatCollectionView, context: Context) {
        context.coordinator.parent = self
        Perf.time("list update") { context.coordinator.show(entries, in: view) }
        if view.keyboardLayoutGuide.keyboardDismissPadding != bar { view.keyboardLayoutGuide.keyboardDismissPadding = bar }
        context.coordinator.jump(to: jump, in: view)
        if let reveal { context.coordinator.reveal(reveal.id, count: reveal.count, in: view) }
        // What's held may not fill the screen (the newest stretch of a transcript can be one huge line, with no
        // message in it): older history is asked for without waiting for a scroll that nothing invites.
        DispatchQueue.main.async { [weak view, nearTop] in
            guard let view, view.window != nil else { return }
            if view.contentSize.height < view.bounds.height * 1.5 { nearTop() }
        }
    }

    final class Coordinator: NSObject, UICollectionViewDelegate, UIGestureRecognizerDelegate {
        var parent: ChatList
        private var source: UICollectionViewDiffableDataSource<Int, String>?
        private var held: [String: ChatEntry] = [:]
        private var order: [String] = []

        init(_ parent: ChatList) { self.parent = parent }

        func attach(_ view: ChatCollectionView) {
            let registration = UICollectionView.CellRegistration<UICollectionViewListCell, String> { [weak self] cell, _, id in
                guard let self, let entry = self.held[id] else { return }
                // Tool lines and the working line belong together, so they sit closer than messages do.
                let gap: CGFloat =
                    switch entry.kind {
                    case .working, .row(.fold), .row(.tool): 3
                    default: 7
                    }
                // The working line sits right under what it follows.
                let above: CGFloat = if case .working = entry.kind { 0 } else { gap }
                cell.contentConfiguration = Perf.time("cell") { UIHostingConfiguration { self.parent.cell(entry) } }
                    .margins(.horizontal, 16)
                    .margins(.top, above)
                    .margins(.bottom, gap)
                cell.backgroundConfiguration = .clear()
            }
            source = UICollectionViewDiffableDataSource<Int, String>(collectionView: view) { view, index, id in
                view.dequeueConfiguredReusableCell(using: registration, for: index, item: id)
            }
        }

        func show(_ entries: [ChatEntry], in view: ChatCollectionView) {
            guard let source else { return }
            // Two rows with one ID would stop the app (the data source refuses them): the first one is shown.
            var seen = Set<String>()
            let entries = entries.filter { seen.insert($0.id).inserted }
            let ids = entries.map(\.id)
            let changed = entries.filter { held[$0.id] != nil && held[$0.id] != $0 }.map(\.id)
            guard ids != order || !changed.isEmpty else { return }
            let first = order.isEmpty
            let grewAtEnd = !first && ids.count > order.count && Array(ids.prefix(order.count)) == order
            held = Dictionary(entries.map { ($0.id, $0) }, uniquingKeysWith: { a, _ in a })
            order = ids

            var snapshot = NSDiffableDataSourceSnapshot<Int, String>()
            snapshot.appendSections([0])
            snapshot.appendItems(ids)
            snapshot.reconfigureItems(changed)

            if view.pinned {
                // At the bottom: stay there. A new message slides in; anything else just appears.
                source.apply(snapshot, animatingDifferences: grewAtEnd && parent.animated && view.window != nil)
                view.setNeedsLayout()
                return
            }
            // Reading further up: whatever arrives, the row under the reader's eye stays where it is.
            let anchor = view.indexPathsForVisibleItems.min().flatMap { index -> (String, CGFloat)? in
                guard let id = source.itemIdentifier(for: index), let frame = view.layoutAttributesForItem(at: index)?.frame
                else { return nil }
                return (id, frame.minY - view.contentOffset.y)
            }
            source.apply(snapshot, animatingDifferences: false)
            view.layoutIfNeeded()
            if let (id, gap) = anchor, let index = source.indexPath(for: id),
                let frame = view.layoutAttributesForItem(at: index)?.frame
            {
                let y = frame.minY - gap
                if abs(view.contentOffset.y - y) > 0.5 { view.contentOffset.y = y }
            }
        }

        @objc func tapped(_ tap: UITapGestureRecognizer) {
            UIApplication.shared.sendAction(#selector(UIResponder.resignFirstResponder), to: nil, from: nil, for: nil)
        }

        /// Alongside the rows' own gestures, never instead of them or held back by them.
        func gestureRecognizer(_ one: UIGestureRecognizer, shouldRecognizeSimultaneouslyWith other: UIGestureRecognizer) -> Bool {
            true
        }

        /// A list made after the reader pressed the button elsewhere has nothing to go back to.
        private lazy var jumped = parent.jump
        private var saidAway = false

        /// Back to the newest message, and following it again.
        func jump(to token: Int, in view: ChatCollectionView) {
            guard token != jumped else { return }
            jumped = token
            UIImpactFeedbackGenerator(style: .light).impactOccurred()
            tell(away: false)
            // A flick still coasting is stopped where it is: otherwise it carries on after the glide.
            view.setContentOffset(view.contentOffset, animated: false)
            // The same short glide however far up the reader is: the list jumps to a screen above the end, then
            // eases the rest of the way. With Reduce Motion (or animations off) it's simply there.
            guard parent.animated, !UIAccessibility.isReduceMotionEnabled else {
                view.pinned = true
                view.contentOffset.y = view.bottom
                return
            }
            // Not following the end until the glide is over: a list that follows snaps there on its next layout.
            // One smooth run from where the reader is to the end, the same length however far that is. It's driven
            // frame by frame, not handed to UIKit as one animation: the rows on the way are drawn as they pass, and
            // the end (only known once its rows are measured) is aimed at afresh each frame.
            view.pinned = false
            glide?.invalidate()
            glideFrom = view.contentOffset.y
            glideBegan = CACurrentMediaTime()
            glideView = view
            let link = CADisplayLink(target: self, selector: #selector(glideStep))
            link.add(to: .main, forMode: .common)
            glide = link
        }

        private var revealed = 0

        /// The row in the middle of the screen, lit up for a moment, and the list no longer following the newest.
        func reveal(_ id: String, count: Int, in view: ChatCollectionView) {
            guard count != revealed, let source, let index = source.indexPath(for: id) else { return }
            revealed = count
            glide?.invalidate()
            glide = nil
            view.pinned = false
            view.layoutIfNeeded()
            view.scrollToItem(at: index, at: .centeredVertically, animated: false)
            view.layoutIfNeeded()
            tell(away: true)
            guard let cell = view.cellForItem(at: index) else { return }
            var lit = UIBackgroundConfiguration.clear()
            lit.backgroundColor = UIColor.tintColor.withAlphaComponent(0.16)
            lit.cornerRadius = 10
            cell.backgroundConfiguration = lit
            DispatchQueue.main.asyncAfter(deadline: .now() + 2) { [weak cell] in
                guard let cell else { return }
                UIView.transition(with: cell, duration: 0.6, options: .transitionCrossDissolve) {
                    cell.backgroundConfiguration = .clear()
                }
            }
        }

        private var glide: CADisplayLink?
        private var glideFrom: CGFloat = 0
        private var glideBegan: CFTimeInterval = 0
        private weak var glideView: ChatCollectionView?
        private let glideTime: CFTimeInterval = 0.3

        @objc private func glideStep(_ link: CADisplayLink) {
            guard let view = glideView, !view.isTracking, !view.isDragging else {
                // The reader took over.
                link.invalidate()
                glide = nil
                return
            }
            let t = min(1, (link.targetTimestamp - glideBegan) / glideTime)
            // Ease out (cubic): quick away, settling gently at the end.
            let eased = 1 - pow(1 - t, 3)
            let end = view.bottom
            view.contentOffset.y = glideFrom + (end - glideFrom) * eased
            if t >= 1 {
                link.invalidate()
                glide = nil
                view.pinned = true
                view.setNeedsLayout()
            }
        }

        private func tell(away: Bool) {
            guard away != saidAway, let binding = parent.away else { return }
            saidAway = away
            // Not in the middle of a view update.
            DispatchQueue.main.async { binding.wrappedValue = away }
        }

        func scrollViewDidScroll(_ scroll: UIScrollView) {
            guard let view = scroll as? ChatCollectionView else { return }
            // Only the reader's own finger decides whether the list follows new messages.
            if view.isTracking || view.isDragging || view.isDecelerating { view.pinned = view.atBottom }
            // More than a screenful or so above the newest: somewhere worth a way back from.
            tell(away: !view.pinned && view.contentOffset.y < view.bottom - 300)
            if view.contentOffset.y + view.adjustedContentInset.top < 900 { parent.nearTop() }
        }

        func scrollViewShouldScrollToTop(_ scroll: UIScrollView) -> Bool {
            (scroll as? ChatCollectionView)?.pinned = false
            return true
        }
    }
}

final class ChatCollectionView: UICollectionView {
    /// The reader is at the bottom, so the list keeps them there as it grows, the keyboard opens or a row changes
    /// height.
    var pinned = true

    var bottom: CGFloat {
        max(-adjustedContentInset.top, contentSize.height - bounds.height + adjustedContentInset.bottom)
    }

    var atBottom: Bool { contentOffset.y >= bottom - 24 }

    override func layoutSubviews() {
        Perf.time("list layout") { super.layoutSubviews() }
        // A conversation shorter than the screen sits at the bottom of it, above the message box.
        let fixed = adjustedContentInset.top - contentInset.top + adjustedContentInset.bottom
        let room = max(0, bounds.height - fixed - contentSize.height)
        if abs(contentInset.top - room) > 0.5 { contentInset.top = room }
        if pinned, !isTracking, !isDecelerating, abs(contentOffset.y - bottom) > 0.5 {
            contentOffset.y = bottom
        }
    }
}
