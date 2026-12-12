import ImageIO
import Shared
import SwiftUI

/// The share sheet's screen in SwiftUI (sc-12579). What it says and does comes from the shared Kotlin (ShareInPage.kt,
/// through ShareSheet.kt), the same as Android's Compose screen; only the drawing is native, so the share extension
/// stays far from its 120 MB limit.
@MainActor
final class ShareSheetModel: ObservableObject {
    let sheet: ShareSheet
    @Published private(set) var view: ShareView?
    /// The message box's and the filter's words, kept here so typing never waits on a round trip.
    @Published var text = ""
    @Published var filter = ""
    /// The pictures shared, small.
    @Published private(set) var thumbs: [UIImage] = []

    init(_ sheet: ShareSheet) {
        self.sheet = sheet
        sheet.watch { [weak self] view in self?.show(view) }
    }

    private func show(_ now: ShareView) {
        view = now
        if now.text != text { text = now.text }
        if now.filter != filter { filter = now.filter }
        while thumbs.count < Int(now.pictures) {
            guard let data = sheet.picture(index: Int32(thumbs.count)), let thumb = Self.thumb(data as Data) else { break }
            thumbs.append(thumb)
        }
    }

    /// A picture drawn at most 400 pixels across, as the Compose screen draws it: a full screenshot decoded whole would
    /// take 12 MB of the extension's memory.
    private static func thumb(_ data: Data) -> UIImage? {
        guard let source = CGImageSourceCreateWithData(data as CFData, nil) else { return nil }
        let options: [CFString: Any] = [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceThumbnailMaxPixelSize: 400,
        ]
        return CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary).map { UIImage(cgImage: $0) }
    }
}

struct ShareSheetView: View {
    @ObservedObject var model: ShareSheetModel
    @FocusState private var typing: Bool

    var body: some View {
        NavigationStack {
            if let view = model.view {
                screen(view)
                    .navigationTitle(view.title)
                    .navigationBarTitleDisplayMode(.inline)
                    .toolbar {
                        ToolbarItem(placement: .cancellationAction) {
                            Button(view.leading) { model.sheet.tapLeading() }.disabled(!view.leadingEnabled)
                        }
                        ToolbarItem(placement: .confirmationAction) {
                            Button(view.trailing) {
                                typing = false
                                model.sheet.tapTrailing()
                            }
                            .fontWeight(.semibold)
                            .disabled(!view.trailingEnabled)
                        }
                    }
            } else {
                Colours.background.ignoresSafeArea()
            }
        }
        .tint(Colours.accent)
    }

    private func screen(_ view: ShareView) -> some View {
        VStack(alignment: .leading, spacing: 0) {
            if let notice = view.notice {
                Text(notice)
                    .font(.footnote)
                    .foregroundStyle(view.noticeError ? Colours.red : Colours.secondary)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.horizontal, 20)
                    .padding(.vertical, 8)
            }
            if view.writing { message(view) }
            list(view)
        }
        .background(Colours.background)
    }

    /// Above the list, never scrolled under the bar: as many lines as are typed, up to six, then it scrolls.
    private func message(_ view: ShareView) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            TextField("Add a message", text: $model.text, axis: .vertical)
                .lineLimit(1...6)
                .focused($typing)
                .padding(.horizontal, 14)
                .padding(.vertical, 10)
                .background(Colours.card, in: RoundedRectangle(cornerRadius: 18))
                .overlay(RoundedRectangle(cornerRadius: 18).stroke(Colours.separator))
                .onChange(of: model.text) { _, now in model.sheet.type(text: now) }
            if let problem = view.problem {
                Text(problem).font(.caption).foregroundStyle(Colours.red).padding(.horizontal, 4)
            }
            if let length = view.length {
                HStack(spacing: 10) {
                    Text(length)
                        .font(.caption)
                        .monospacedDigit()
                        .foregroundStyle(view.lengthOver ? Colours.red : Colours.secondary)
                        .frame(maxWidth: .infinity, alignment: .leading)
                    if view.offersFile {
                        Button("Send as a file") { model.sheet.sendAsFile() }
                            .font(.footnote.weight(.semibold))
                            .buttonStyle(.bordered)
                            .controlSize(.small)
                    }
                }
                .padding(.horizontal, 4)
            }
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 8)
    }

    private func list(_ view: ShareView) -> some View {
        List {
            if let words = view.sentWords {
                Section { Text(words) }
            }
            if !model.thumbs.isEmpty || !view.files.isEmpty {
                Section {
                    Items(thumbs: model.thumbs, files: view.files)
                        .listRowInsets(EdgeInsets(top: 4, leading: 0, bottom: 4, trailing: 0))
                        .listRowBackground(Color.clear)
                }
            }
            if view.signedOut {
                Section {} footer: { Text("Sign in to your fleet in Fleetlayer first.") }
            } else {
                if !view.fleets.isEmpty {
                    Section {
                        Picker("Fleet", selection: Binding(get: { Int(view.fleet) }, set: { model.sheet.showFleet(index: Int32($0)) })) {
                            ForEach(Array(view.fleets.enumerated()), id: \.offset) { index, host in Text(host).tag(index) }
                        }
                        .pickerStyle(.segmented)
                        .labelsHidden()
                    }
                }
                Section {
                    HStack(spacing: 8) {
                        Image(systemName: "magnifyingglass").foregroundStyle(Colours.secondary)
                        TextField("Filter", text: $model.filter)
                            .autocorrectionDisabled()
                            .textInputAutocapitalization(.never)
                            .onChange(of: model.filter) { _, now in model.sheet.filter(words: now) }
                    }
                }
                Section {
                    ForEach(view.rows, id: \.address) { row in
                        Button { model.sheet.choose(address: row.address) } label: { SessionRow(row: row) }
                            .foregroundStyle(Colours.label)
                            .listRowInsets(EdgeInsets(top: 8, leading: 16, bottom: 8, trailing: 16))
                    }
                }
            }
        }
        .listStyle(.insetGrouped)
        // Android's rhythm (ShareInScreen.kt): 16 points between sections and 8 above the first, not the system's 35.
        .listSectionSpacing(16)
        .contentMargins(.top, 8, for: .scrollContent)
        .environment(\.defaultMinListRowHeight, 52)
        .scrollContentBackground(.hidden)
        .scrollDismissesKeyboard(.immediately)
        // A tap on any blank spot puts the keyboard away, as everywhere in the app.
        .simultaneousGesture(TapGesture().onEnded { typing = false })
    }
}

/// The pictures being shared, small, then the files, by name and size: each in a row that scrolls sideways.
private struct Items: View {
    let thumbs: [UIImage]
    let files: [ShareFile]

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            if !thumbs.isEmpty {
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 8) {
                        ForEach(Array(thumbs.enumerated()), id: \.offset) { _, thumb in
                            // The square sets the size and the picture fills it, so nothing it crops shows past the corners.
                            Colours.fillTertiary
                                .frame(width: 96, height: 96)
                                .overlay { Image(uiImage: thumb).resizable().scaledToFill() }
                                .clipShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
                                .accessibilityElement()
                                .accessibilityLabel("Picture")
                        }
                    }
                }
            }
            if !files.isEmpty {
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 8) {
                        ForEach(Array(files.enumerated()), id: \.offset) { _, file in FileChip(file: file) }
                    }
                }
            }
        }
    }
}

private struct FileChip: View {
    let file: ShareFile

    var body: some View {
        HStack(spacing: 8) {
            Image(systemName: "doc").font(.system(size: 17)).foregroundStyle(Colours.secondary)
            VStack(alignment: .leading, spacing: 1) {
                Text(file.name).font(.footnote).foregroundStyle(Colours.label).lineLimit(1).truncationMode(.middle)
                if let size = file.size { Text(size).font(.caption).foregroundStyle(Colours.secondary).lineLimit(1) }
            }
        }
        .frame(maxWidth: 240, minHeight: 44, alignment: .leading)
        .padding(.leading, 10)
        .padding(.trailing, 12)
        .padding(.vertical, 6)
        .background(Colours.fillTertiary, in: RoundedRectangle(cornerRadius: 10))
    }
}

/// A session as the Sessions tab shows it: its mark at the name, the name in bold when it's waiting to be read or
/// needs the person, its machine under it, and a tick on the one chosen.
private struct SessionRow: View {
    let row: ShareRow

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 12) {
            Mark(row: row).alignmentGuide(.firstTextBaseline) { $0.height - 2 }
            VStack(alignment: .leading, spacing: 2) {
                Text(row.name).fontWeight(row.bold ? .semibold : .regular).lineLimit(1)
                Text(row.node).font(.caption).foregroundStyle(Colours.tertiary).lineLimit(1)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            if row.chosen {
                Image(systemName: "checkmark").fontWeight(.semibold).foregroundStyle(Colours.accent)
            }
        }
        .padding(.vertical, 2)
        .contentShape(Rectangle())
        .accessibilityAddTraits(row.chosen ? .isSelected : [])
    }
}

/// A session's status mark: a rounded square in its state's colour, with the glyph the app draws (a hand, a tick or
/// pause bars) on the same 24-point grid. Working breathes, as in the app.
private struct Mark: View {
    let row: ShareRow
    @Environment(\.colorScheme) private var scheme
    @State private var faded = false
    private let size: CGFloat = 16

    var body: some View {
        let rgb = scheme == .dark ? row.dark : row.light
        let colour = Color(red: rgb.red, green: rgb.green, blue: rgb.blue)
        // Dark on a light square, light on a dark one, so a chosen colour still reads.
        let light = 0.2126 * rgb.red + 0.7152 * rgb.green + 0.0722 * rgb.blue > 0.45
        RoundedRectangle(cornerRadius: size / 4)
            .fill(colour)
            .frame(width: size, height: size)
            .overlay {
                if let glyph = row.glyph {
                    Glyph(name: glyph)
                        .stroke(
                            light ? Color(red: 0.098, green: 0.125, blue: 0.161).opacity(0.75) : Color.white.opacity(0.9),
                            style: StrokeStyle(lineWidth: Glyph.stroke(glyph) * size * 11 / 16 / 24, lineCap: .round, lineJoin: .round)
                        )
                        .frame(width: size * 11 / 16, height: size * 11 / 16)
                }
            }
            .opacity(row.breathes && faded ? 0.72 : 1)
            .onAppear {
                guard row.breathes else { return }
                withAnimation(.easeInOut(duration: 1.1).repeatForever(autoreverses: true)) { faded = true }
            }
    }
}

/// The mark's glyphs, as Marks.kt draws them from the homepage's icons.
private struct Glyph: Shape {
    let name: String

    static func stroke(_ name: String) -> CGFloat {
        switch name {
        case "hand": 2.2
        case "tick": 3
        default: 2.6
        }
    }

    func path(in rect: CGRect) -> Path {
        let scale = rect.width / 24
        func p(_ x: CGFloat, _ y: CGFloat) -> CGPoint { CGPoint(x: rect.minX + x * scale, y: rect.minY + y * scale) }
        var path = Path()
        func line(_ points: [(CGFloat, CGFloat)]) {
            path.move(to: p(points[0].0, points[0].1))
            for point in points.dropFirst() { path.addLine(to: p(point.0, point.1)) }
        }
        switch name {
        case "hand":
            line([(12, 4), (12, 12)])
            line([(8.5, 6.5), (8.5, 13)])
            line([(15.5, 6.5), (15.5, 12.5)])
            // Down the left side, round the bottom of the palm, and up the right.
            var palm: [(CGFloat, CGFloat)] = [(5.5, 10), (5.5, 14.5)]
            for step in 1...16 {
                let angle = CGFloat.pi * (1 - CGFloat(step) / 16)
                palm.append((12 + 6.5 * cos(angle), 14.5 + 6.5 * sin(angle)))
            }
            palm.append((18.5, 9.5))
            line(palm)
        case "tick":
            line([(5, 12.5), (9.5, 17), (19, 7.5)])
        default:
            line([(9, 6), (9, 18)])
            line([(15, 6), (15, 18)])
        }
        return path
    }
}

/// The app's colours (Design.kt), light and dark.
private enum Colours {
    static let background = both(0xF8FAFD, 0x0A0D13)
    static let card = both(0xFFFFFF, 0x13171E)
    static let label = both(0x192029, 0xEBEFF4)
    static let secondary = both(0x636972, 0x999FA7)
    static let tertiary = both(0x9A9FA6, 0x646971)
    static let separator = both(0xDEE2E7, 0x252931)
    static let fillTertiary = both(0xF0F3F6, 0x1B2029)
    static let accent = both(0x006CE2, 0x4998FE)
    static let red = both(0xD73431, 0xF05653)

    private static func both(_ light: UInt32, _ dark: UInt32) -> Color {
        Color(uiColor: UIColor { $0.userInterfaceStyle == .dark ? colour(dark) : colour(light) })
    }

    private static func colour(_ hex: UInt32) -> UIColor {
        UIColor(red: CGFloat((hex >> 16) & 0xFF) / 255, green: CGFloat((hex >> 8) & 0xFF) / 255, blue: CGFloat(hex & 0xFF) / 255, alpha: 1)
    }
}
