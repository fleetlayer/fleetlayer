import FleetlayerCore
import SwiftUI

/// A session's or a group's icon: a rounded square of its colour holding one or two characters.
struct IconSquare: View {
    let icon: SessionIcon
    var size: CGFloat = 26

    var body: some View {
        let fill = icon.colour.map { Color($0) }
        RoundedRectangle(cornerRadius: size * 0.26)
            .fill(fill.map { AnyShapeStyle($0) } ?? AnyShapeStyle(.fill.secondary))
            .frame(width: size, height: size)
            .overlay {
                Text(icon.text ?? "")
                    .font(.system(size: size * 0.56, weight: .semibold, design: .rounded))
                    .minimumScaleFactor(0.5)
                    .lineLimit(1)
                    .foregroundStyle(fill == nil ? AnyShapeStyle(.primary) : AnyShapeStyle(onColour))
                    .padding(size * 0.08)
            }
            .accessibilityHidden(true)
    }

    /// Dark text on a light square, light text on a dark one.
    private var onColour: Color {
        guard let c = icon.colour?.rgb else { return .primary }
        return 0.299 * c.red + 0.587 * c.green + 0.114 * c.blue > 0.6 ? .black.opacity(0.85) : .white
    }
}

/// Choosing an icon: what's in the square and the colour behind it.
struct IconEditor: View {
    @Environment(\.dismiss) private var dismiss
    let title: String
    let icon: SessionIcon?
    let save: (SessionIcon?) -> Void
    @State private var text = ""
    @State private var colour: HexColour?
    @FocusState private var typing: Bool

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    HStack(spacing: 16) {
                        IconSquare(icon: SessionIcon(text: text, colour: colour), size: 52)
                        TextField("A letter, a symbol or an emoji", text: $text)
                            .focused($typing)
                            .autocorrectionDisabled()
                            .textInputAutocapitalization(.never)
                            // One or two characters, as a person counts them.
                            .onChange(of: text) { if text.count > 2 { text = String(text.prefix(2)) } }
                    }
                    .padding(.vertical, 4)
                }
                Section {
                    LazyVGrid(columns: Array(repeating: GridItem(.flexible(), spacing: 14), count: 6), spacing: 14) {
                        swatch(nil)
                        ForEach(MarkColours.palette.dropLast(), id: \.self) { swatch($0) }
                    }
                    .padding(.vertical, 8)
                    ColorPicker(
                        "Custom",
                        selection: Binding(get: { colour.map { Color($0) } ?? .gray }, set: { colour = HexColour($0) }),
                        supportsOpacity: false)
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
            .navigationTitle(title)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Save") {
                        save(SessionIcon(text: text.trimmingCharacters(in: .whitespaces), colour: colour))
                        dismiss()
                    }
                    .disabled(text.trimmingCharacters(in: .whitespaces).isEmpty)
                }
            }
        }
        .onAppear {
            text = icon?.text ?? ""
            colour = icon?.colour
            typing = icon == nil
        }
        .presentationDetents([.medium, .large])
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
            IconEditor(title: group.label, icon: group.icon) { icon in
                model.changeView { view in
                    if let i = view.groups.firstIndex(where: { $0.id == id }) { view.groups[i].icon = icon }
                }
            }
        }
    }
}
