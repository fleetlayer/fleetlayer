import FleetlayerCore
import SwiftUI

/// A session's or a group's icon: a rounded square of its colour holding an icon from the set, or one or two
/// characters.
struct IconSquare: View {
    let icon: SessionIcon
    var size: CGFloat = 26

    var body: some View {
        let fill = icon.colour.map { Color($0) }
        let ink = fill == nil ? AnyShapeStyle(.primary) : AnyShapeStyle(onColour)
        RoundedRectangle(cornerRadius: size * 0.26)
            .fill(fill.map { AnyShapeStyle($0) } ?? AnyShapeStyle(.fill.secondary))
            .frame(width: size, height: size)
            .overlay {
                if let name = icon.icon, let known = IconSet.icon(name), let font = IconSet.font {
                    Text(known.glyph).font(.custom(font, fixedSize: size * 0.62)).foregroundStyle(ink)
                } else {
                    // A name this version doesn't carry shows its first letter.
                    Text(icon.text ?? icon.icon.map { String($0.prefix(1)).uppercased() } ?? "")
                        .font(.system(size: size * 0.56, weight: .semibold, design: .rounded))
                        .minimumScaleFactor(0.5)
                        .lineLimit(1)
                        .foregroundStyle(ink)
                        .padding(size * 0.08)
                }
            }
            .accessibilityHidden(true)
    }

    /// Dark on a light square, light on a dark one.
    private var onColour: Color {
        guard let c = icon.colour?.rgb else { return .primary }
        return 0.299 * c.red + 0.587 * c.green + 0.114 * c.blue > 0.6 ? .black.opacity(0.85) : .white
    }
}

/// Choosing an icon: one from the set or a letter or emoji, and the colour behind it.
struct IconEditor: View {
    @Environment(\.dismiss) private var dismiss
    @Environment(AppModel.self) private var model
    let title: String
    let icon: IconChoice?
    /// Whether the saved pictures are offered (they stay on this phone; a group's icon is kept with the fleet).
    var pictures = true
    /// The names of the other things this icon could go on too (sessions), when there are any.
    var others: [String] = []
    let save: (IconChoice?) -> Void
    /// Gives the icon to every other one whose name holds this.
    var saveOthers: (String, IconChoice) -> Void = { _, _ in }
    @State private var text = ""
    @State private var name: String?
    @State private var image: String?
    @State private var colour: HexColour?
    @State private var search = ""
    @State private var spreading = false
    @State private var contains = ""

    private var chosen: IconChoice? {
        if let image { return IconChoice(image: image) }
        if let name { return IconChoice(icon: SessionIcon(icon: name, colour: colour)) }
        let typed = text.trimmingCharacters(in: .whitespaces)
        return typed.isEmpty ? nil : IconChoice(icon: SessionIcon(text: typed, colour: colour))
    }

    private func matching(_ part: String) -> [String] {
        let wanted = part.trimmingCharacters(in: .whitespaces)
        guard !wanted.isEmpty else { return [] }
        return others.filter { $0.range(of: wanted, options: [.caseInsensitive, .diacriticInsensitive]) != nil }
    }

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    HStack(spacing: 16) {
                        IconView(choice: chosen ?? IconChoice(icon: SessionIcon(text: "", colour: colour)), size: 52)
                        TextField("Letter or emoji", text: $text)
                            .autocorrectionDisabled()
                            .textInputAutocapitalization(.never)
                            // One or two characters, as a person counts them. Typing one puts the set's icon down.
                            .onChange(of: text) {
                                if text.count > 2 { text = String(text.prefix(2)) }
                                if !text.isEmpty { (name, image) = (nil, nil) }
                            }
                    }
                    .padding(.vertical, 4)
                }
                if pictures {
                    Section {
                        if !model.settings.pictures.isEmpty {
                            ScrollView(.horizontal, showsIndicators: false) {
                                HStack(spacing: 8) {
                                    ForEach(model.settings.pictures, id: \.self) { picture in
                                        Button {
                                            image = picture
                                            (name, text) = (nil, "")
                                        } label: {
                                            IconView(choice: IconChoice(image: picture), size: 46)
                                                .padding(3)
                                                .overlay {
                                                    if image == picture {
                                                        RoundedRectangle(cornerRadius: 14).strokeBorder(Color.accentColor, lineWidth: 2.5)
                                                    }
                                                }
                                        }
                                        .buttonStyle(.plain)
                                        // Five and a half to a row: half a picture at the edge says there are more.
                                        .containerRelativeFrame(.horizontal, count: 11, span: 2, spacing: 8)
                                        .accessibilityLabel("Picture")
                                        .accessibilityAddTraits(image == picture ? .isSelected : [])
                                        .removesPicture(picture) { if image == picture { image = nil } }
                                    }
                                }
                                .padding(.vertical, 2)
                            }
                        }
                        AddPicture { added in
                            image = added
                            (name, text) = (nil, "")
                        }
                    }
                }
                Section {
                    HStack(spacing: 7) {
                        Image(systemName: "magnifyingglass").foregroundStyle(.secondary)
                        TextField("Search icons", text: $search)
                            .autocorrectionDisabled()
                            .textInputAutocapitalization(.never)
                        if !search.isEmpty {
                            Button {
                                search = ""
                            } label: {
                                Image(systemName: "xmark.circle.fill").foregroundStyle(.secondary)
                            }
                            .buttonStyle(.plain)
                            .accessibilityLabel("Clear text")
                        }
                    }
                    let found = IconSet.search(search)
                    if found.isEmpty {
                        Text("No icons").foregroundStyle(.secondary)
                    } else if let font = IconSet.font {
                        // Not a lazy grid: in a form's row, one of those keeps the height of the results before.
                        let rows = stride(from: 0, to: found.count, by: 7).map { Array(found[$0..<min($0 + 7, found.count)]) }
                        VStack(spacing: 6) {
                            ForEach(rows, id: \.first?.n) { row in
                                HStack(spacing: 6) {
                            ForEach(row) { one in
                                Button {
                                    name = one.n
                                    (text, image) = ("", nil)
                                } label: {
                                    Text(one.glyph).font(.custom(font, fixedSize: 24))
                                        .frame(maxWidth: .infinity).frame(height: 40)
                                        .background(
                                            name == one.n ? AnyShapeStyle(Color.accentColor.opacity(0.22)) : AnyShapeStyle(.clear),
                                            in: RoundedRectangle(cornerRadius: 9)
                                        )
                                        .contentShape(Rectangle())
                                }
                                .buttonStyle(.plain)
                                .accessibilityLabel(one.n.replacingOccurrences(of: "-", with: " "))
                                .accessibilityAddTraits(name == one.n ? .isSelected : [])
                            }
                                    // A short last row keeps the columns' width.
                                    ForEach(0..<(7 - row.count), id: \.self) { _ in Color.clear.frame(maxWidth: .infinity).frame(height: 40) }
                                }
                            }
                        }
                        .padding(.vertical, 4)
                    }
                }
                Section {
                    LazyVGrid(columns: Array(repeating: GridItem(.flexible(), spacing: 14), count: 6), spacing: 14) {
                        swatch(nil)
                        ForEach(MarkColours.iconPalette, id: \.self) { swatch($0) }
                    }
                    .padding(.vertical, 8)
                    ColorPicker(
                        "Custom",
                        selection: Binding(get: { colour.map { Color($0) } ?? .gray }, set: { colour = HexColour($0) }),
                        supportsOpacity: false)
                }
                if !others.isEmpty {
                    Section {
                        Toggle("Apply to others", isOn: $spreading.animation())
                        if spreading {
                            TextField("Name contains", text: $contains)
                                .autocorrectionDisabled()
                                .textInputAutocapitalization(.never)
                            let n = matching(contains).count
                            if !contains.trimmingCharacters(in: .whitespaces).isEmpty {
                                Text(n == 0 ? "No sessions" : "\(n) session\(n == 1 ? "" : "s")").foregroundStyle(.secondary)
                            }
                        }
                    }
                }
                if icon != nil {
                    Section {
                        Button("Remove icon", role: .destructive) {
                            save(nil)
                            dismiss()
                        }
                    }
                }
            }
            .scrollDismissesKeyboard(.immediately)
            .navigationTitle(title)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Save") {
                        guard let chosen else { return }
                        save(chosen)
                        if spreading, !matching(contains).isEmpty { saveOthers(contains.trimmingCharacters(in: .whitespaces), chosen) }
                        dismiss()
                    }
                    .disabled(chosen == nil)
                }
            }
        }
        .onAppear {
            text = icon?.icon?.text ?? ""
            name = icon?.icon?.icon
            colour = icon?.icon?.colour
            image = icon?.image
        }
        .presentationDetents([.large])
    }

    private func swatch(_ value: HexColour?) -> some View {
        Button {
            colour = value
        } label: {
            Circle().fill(value.map { AnyShapeStyle(Color($0)) } ?? AnyShapeStyle(.fill.secondary))
                .overlay { Circle().strokeBorder(.primary.opacity(0.15)) }
                .overlay { if colour == value { Circle().strokeBorder(.primary, lineWidth: 2.5).padding(-5) } }
                .aspectRatio(1, contentMode: .fit)
        }
        .buttonStyle(.plain)
        .accessibilityLabel(value?.description ?? "No colour")
        .accessibilityAddTraits(colour == value ? .isSelected : [])
    }
}

/// The person's own groups: their names, icons and order.
struct GroupsEditor: View {
    @Environment(AppModel.self) private var model
    @State private var naming: ViewGroup?
    @State private var name = ""
    @State private var adding = false
    @State private var iconFor: ViewGroup?

    var body: some View {
        List {
            ForEach(model.view.groups) { group in
                HStack(spacing: 12) {
                    Button {
                        iconFor = group
                    } label: {
                        if let icon = group.icon {
                            IconSquare(icon: icon, size: 28)
                        } else {
                            RoundedRectangle(cornerRadius: 7).strokeBorder(.secondary.opacity(0.5), style: StrokeStyle(lineWidth: 1, dash: [3, 3]))
                                .frame(width: 28, height: 28)
                        }
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel("Icon")
                    Button {
                        name = group.label
                        naming = group
                    } label: {
                        HStack {
                            Text(group.label).foregroundStyle(.primary)
                            Spacer()
                            Text("\(group.sessions.count)").foregroundStyle(.secondary).monospacedDigit()
                        }
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                }
            }
            .onDelete { offsets in model.changeView { $0.groups.remove(atOffsets: offsets) } }
            .onMove { from, to in model.changeView { $0.groups.move(fromOffsets: from, toOffset: to) } }
            Button {
                name = ""
                adding = true
            } label: {
                Label("New group", systemImage: "plus")
            }
        }
        .navigationTitle("Groups")
        .navigationBarTitleDisplayMode(.inline)
        .toolbar { if !model.view.groups.isEmpty { EditButton() } }
        .alert("New group", isPresented: $adding) {
            TextField("Name", text: $name)
            Button("Cancel", role: .cancel) {}
            Button("Add") {
                let label = String(name.trimmingCharacters(in: .whitespacesAndNewlines).prefix(60))
                guard !label.isEmpty else { return }
                let id = "g" + UUID().uuidString.prefix(8).lowercased()
                model.changeView { $0.groups.append(ViewGroup(id: id, label: label)) }
            }
        }
        .alert("Rename group", isPresented: Binding(get: { naming != nil }, set: { if !$0 { naming = nil } })) {
            TextField("Name", text: $name)
            Button("Cancel", role: .cancel) {}
            Button("Save") {
                let label = String(name.trimmingCharacters(in: .whitespacesAndNewlines).prefix(60))
                guard !label.isEmpty, let id = naming?.id else { return }
                model.changeView { view in
                    if let i = view.groups.firstIndex(where: { $0.id == id }) { view.groups[i].label = label }
                }
            }
        }
        .sheet(item: $iconFor) { group in
            let id = group.id
            IconEditor(title: group.label, icon: group.icon.map { IconChoice(icon: $0) }, pictures: false) { icon in
                model.changeView { view in
                    if let i = view.groups.firstIndex(where: { $0.id == id }) { view.groups[i].icon = icon?.icon }
                }
            }
        }
    }
}

/// Icons: whether they're shown, the rules that give them by name, and the saved pictures.
struct IconSettings: View {
    @Environment(AppModel.self) private var model
    @State private var editing: IconRule?

    var body: some View {
        @Bindable var model = model
        Form {
            Section {
                Toggle("Show icons", isOn: $model.settings.showIcons)
            }
            Section("Rules") {
                ForEach(model.settings.iconRules) { rule in
                    Button {
                        editing = rule
                    } label: {
                        HStack(spacing: 12) {
                            IconView(choice: rule.icon, size: 30)
                            Text("\(rule.match == .startsWith ? "Starts with" : "Contains") “\(rule.text)”").foregroundStyle(.primary)
                            Spacer()
                        }
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                }
                .onDelete { model.settings.iconRules.remove(atOffsets: $0) }
                .onMove { model.settings.iconRules.move(fromOffsets: $0, toOffset: $1) }
                Button {
                    editing = IconRule(id: UUID().uuidString.lowercased(), match: .startsWith, text: "", icon: IconChoice())
                } label: {
                    Label("New rule", systemImage: "plus")
                }
            }
            Section("Pictures") {
                if !model.settings.pictures.isEmpty {
                    LazyVGrid(columns: Array(repeating: GridItem(.flexible(), spacing: 12), count: 5), spacing: 12) {
                        ForEach(model.settings.pictures, id: \.self) { picture in
                            IconView(choice: IconChoice(image: picture), size: 52)
                                .removesPicture(picture)
                        }
                    }
                    .padding(.vertical, 4)
                }
                AddPicture()
            }
        }
        .navigationTitle("Icons")
        .navigationBarTitleDisplayMode(.inline)
        .toolbar { if model.settings.iconRules.count > 1 { EditButton() } }
        .sheet(item: $editing) { RuleEditor(rule: $0) }
    }
}

/// One rule: which names it matches and the icon they get.
private struct RuleEditor: View {
    @Environment(AppModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    @State var rule: IconRule
    @State private var choosing = false

    private var ready: Bool { !rule.text.isEmpty && (rule.icon.icon != nil || rule.icon.image != nil) }

    private func keep() {
        var rules = model.settings.iconRules
        if let at = rules.firstIndex(where: { $0.id == rule.id }) { rules[at] = rule } else { rules.append(rule) }
        model.settings.iconRules = rules
    }

    var body: some View {
        let matching = model.fleet.sessions.filter { rule.matches($0.name) }
        NavigationStack {
            Form {
                Section {
                    Picker("Name", selection: $rule.match) {
                        Text("Starts with").tag(IconRule.Match.startsWith)
                        Text("Contains").tag(IconRule.Match.contains)
                    }
                    .pickerStyle(.segmented)
                    TextField("Text", text: $rule.text)
                        .autocorrectionDisabled()
                        .textInputAutocapitalization(.never)
                    Button {
                        choosing = true
                    } label: {
                        HStack {
                            Text("Icon").foregroundStyle(.primary)
                            Spacer()
                            if rule.icon.icon != nil || rule.icon.image != nil { IconView(choice: rule.icon, size: 30) }
                            Image(systemName: "chevron.right").font(.footnote.weight(.semibold)).foregroundStyle(.tertiary)
                        }
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                } footer: {
                    if !rule.text.isEmpty { Text(matching.isEmpty ? "No sessions" : "\(matching.count) session\(matching.count == 1 ? "" : "s")") }
                }
                Section {
                    // A session with an icon of its own keeps it, until this puts the rule's in its place.
                    Button("Apply to existing sessions") {
                        keep()
                        model.followRules(matching.map(\.address))
                        dismiss()
                    }
                    .disabled(!ready || matching.isEmpty)
                }
            }
            .navigationTitle("Rule")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Save") {
                        keep()
                        dismiss()
                    }
                    .disabled(!ready)
                }
            }
            .sheet(isPresented: $choosing) {
                IconEditor(title: "Icon", icon: rule.icon.icon == nil && rule.icon.image == nil ? nil : rule.icon) { icon in
                    rule.icon = icon ?? IconChoice()
                }
            }
        }
    }
}

/// A long press on a saved picture offers to remove it. Not a context menu: inside a list's row, every context
/// menu opens as the row's first one, so the menu on the third picture removed the first.
private struct RemovesPicture: ViewModifier {
    @Environment(AppModel.self) private var model
    let picture: String
    let removed: () -> Void
    @State private var asking = false

    func body(content: Content) -> some View {
        content
            .simultaneousGesture(LongPressGesture(minimumDuration: 0.4).onEnded { _ in
                UIImpactFeedbackGenerator(style: .medium).impactOccurred()
                asking = true
            })
            .confirmationDialog("Remove this picture?", isPresented: $asking, titleVisibility: .visible) {
                Button("Remove", role: .destructive) {
                    removed()
                    model.removePicture(picture)
                }
            } message: {
                Text("Sessions and rules that use it lose their icon.")
            }
    }
}

extension View {
    fileprivate func removesPicture(_ picture: String, removed: @escaping () -> Void = {}) -> some View {
        modifier(RemovesPicture(picture: picture, removed: removed))
    }
}
