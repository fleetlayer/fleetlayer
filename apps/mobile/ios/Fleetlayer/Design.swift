import FleetlayerCore
import SwiftUI

/// The app's layout rules, in one place. Every screen follows them:
///
/// - A tab's first screen names itself with `topTitle`: a large title at a fixed height from the top, the same on
///   every tab, with the list close under it. Sessions has its search box at that height in place of a title.
/// - A screen pushed on top of another has the system's small title in the navigation bar, never a large one.
/// - Lists are inset grouped and take `listMeasures`; a row with a name and a line under it takes `Measure`'s
///   spacing, fonts and insets, so rows are the same height on every tab at either interface size.
enum Measure {
    /// From the safe area to a tab's title or search box, and from there to the list.
    static let titleTop: CGFloat = 12
    static let titleBottom: CGFloat = 8
    /// The screen's side margin for anything outside a list: an inset list's rows start here too.
    static let side: CGFloat = 20

    static func rowHeight(_ compact: Bool) -> CGFloat { compact ? 36 : 44 }
    static func rowInsets(_ compact: Bool) -> EdgeInsets? {
        compact ? EdgeInsets(top: 7, leading: 16, bottom: 7, trailing: 16) : nil
    }
    /// Between a row's mark and its text, and between its two lines.
    static func rowGap(_ compact: Bool) -> CGFloat { compact ? 10 : 12 }
    static func lineGap(_ compact: Bool) -> CGFloat { compact ? 1 : 3 }
    static func rowPadding(_ compact: Bool) -> CGFloat { compact ? 0 : 2 }
    static func mark(_ compact: Bool) -> CGFloat { compact ? 9 : 10 }
    static func name(_ compact: Bool) -> Font { compact ? .callout : .body }
    static func detail(_ compact: Bool) -> Font { compact ? .footnote : .subheadline }
}

extension View {
    /// A tab's name at the top of its first screen, with the list close under: the system's large title sits a
    /// bar's height further down.
    func topTitle(_ title: String) -> some View {
        self
            .contentMargins(.top, 4, for: .scrollContent)
            .safeAreaInset(edge: .top, spacing: 0) {
                Text(title).font(.largeTitle.bold())
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.horizontal, Measure.side)
                    .padding(.top, Measure.titleTop)
                    .padding(.bottom, Measure.titleBottom)
                    .background(Color(.systemGroupedBackground))
                    .accessibilityAddTraits(.isHeader)
            }
            .navigationTitle(title)
            // The hidden bar must not be a large-title one: that kind makes a pulled-down list settle in two steps.
            .navigationBarTitleDisplayMode(.inline)
            .toolbar(.hidden, for: .navigationBar)
    }

    /// Row height and the space between sections, by interface size.
    func listMeasures(compact: Bool) -> some View {
        self
            .environment(\.defaultMinListRowHeight, Measure.rowHeight(compact))
            .listSectionSpacing(compact ? .compact : .default)
    }
}
