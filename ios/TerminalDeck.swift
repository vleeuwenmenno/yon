import SwiftUI

@MainActor
struct TerminalDeck: View {
    @ObservedObject var session: Session
    let paste: () -> Void
    let sudo: () -> Void
    @AppStorage("deck.shortcuts") private var stored = ""
    @AppStorage("deck.snippets") private var saved = ""
    @State private var expanded = false
    @State private var panel = "Keypad"
    @State private var customize = false
    @State private var editing = false
    @State private var original = ""
    @State private var draft = ""
    @State private var query = ""
    @State private var lines: [String] = []
    @State private var pending = ""
    @State private var confirming = false
    @FocusState private var searching: Bool
    @Environment(\.verticalSizeClass) private var vertical

    private var shortcuts: [String] { DeckKeys.shortcuts(stored) }
    private var snippets: [String] { saved.components(separatedBy: "\n").filter { !$0.isEmpty } }

    var body: some View {
        VStack(spacing: 5) {
            HStack(spacing: 2) {
                if expanded {
                    Picker("Tools", selection: $panel) {
                        ForEach(["Keypad", "Snippets", "History", "Themes"], id: \.self) { Text($0) }
                    }.pickerStyle(.segmented)
                    TerminalKey("Show keyboard", icon: "keyboard", action: keyboard).frame(width: 44)
                } else {
                    ForEach(0..<9, id: \.self) { i in key(shortcuts[i], compact: true) }
                    TerminalKey("Open tools", icon: "square.grid.2x2") {
                        _ = session.grid?.resignFirstResponder()
                        panel = "Keypad"
                        expanded = true
                    }.frame(width: 42)
                }
            }
            if expanded {
                ScrollView {
                    VStack(spacing: 8) {
                        switch panel {
                        case "Snippets": snippetList
                        case "History": history
                        case "Themes": TerminalAppearance()
                        default: keypad
                        }
                    }.padding(4)
                }
                .id(panel)
                .frame(height: vertical == .compact ? (searching ? 54 : 142) : (searching ? 152 : 278))
            }
        }
        .padding(6).background(Theme.card)
        .onReceive(NotificationCenter.default.publisher(for: UIResponder.keyboardWillShowNotification)) { _ in
            if session.grid?.isFirstResponder == true { expanded = false }
        }
        .onChange(of: panel) { tab in
            searching = false
            query = ""
            lines = tab == "History" ? (session.screen.map { session.history.text(with: $0) } ?? "").components(separatedBy: "\n").reversed().compactMap {
                let line = $0.trimmingCharacters(in: .whitespaces)
                return line.isEmpty ? nil : line
            } : []
        }
        .onChange(of: session.live) { live in
            if !live {
                expanded = false
                confirming = false
                editing = false
                customize = false
                lines = []
                session.release()
            }
        }
        .sheet(isPresented: $customize) { shortcutEditor }
        .alert("Insert terminal text?", isPresented: $confirming) {
            Button("Insert") { insert(pending) }
            Button("Cancel", role: .cancel) {}
        } message: { Text(pending) }
        .alert("Snippet", isPresented: $editing) {
            TextField("Single line", text: $draft).autocorrectionDisabled().textInputAutocapitalization(.never)
            Button("Save") {
                var next = snippets.filter { $0 != original && $0 != draft }
                next.insert(draft, at: 0)
                saved = next.joined(separator: "\n")
            }.disabled(!valid(draft))
            Button("Cancel", role: .cancel) {}
        } message: { Text("Stored on this phone in plain text. Never save passwords. Up to 2,048 characters.") }
    }

    private func keyboard() {
        expanded = false
        searching = false
        _ = session.grid?.becomeFirstResponder()
    }

    private func key(_ name: String, compact: Bool = false) -> some View {
        let active = (name == "Ctrl" && session.ctrl) || (name == "Alt" && session.alt)
        return Button {
            switch name {
            case "Ctrl": session.ctrl.toggle()
            case "Alt": session.alt.toggle()
            case "Paste": session.release(); paste()
            default:
                session.send(DeckKeys.sequence(name, app: session.screen?.app_cursor == true,
                                               ctrl: session.ctrl, alt: session.alt))
                session.release()
            }
        } label: {
            Group {
                if name == "Paste" { Image(systemName: "doc.on.clipboard") }
                else { Text(name).lineLimit(1).minimumScaleFactor(0.65) }
            }
            .font(.system(size: 14, weight: .medium))
            .frame(maxWidth: .infinity, minHeight: 44)
            .foregroundColor(active ? Theme.background : Theme.light)
            .background(active ? Theme.accent : compact ? Theme.card : Theme.raised, in: RoundedRectangle(cornerRadius: 9))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .modifier(RepeatKey(enabled: ["←", "↑", "↓", "→", "PgUp", "PgDn", "Del"].contains(name)))
        .accessibilityLabel(name == "⇧Tab" ? "Shift Tab" : name)
        .accessibilityAddTraits(active ? .isSelected : [])
    }

    private var keypad: some View {
        VStack(spacing: 6) {
            HStack {
                Button(action: { customize = true }) { Label("Customize", systemImage: "slider.horizontal.3") }
                Spacer()
                Button(action: sudo) { Label("Secret", systemImage: "key") }
            }.buttonStyle(.bordered)
            ForEach(DeckKeys.rows, id: \.self) { row in
                HStack(spacing: 4) {
                    ForEach(row, id: \.self) { name in key(name) }
                }
            }
        }
    }

    private var shortcutEditor: some View {
        NavigationStack {
            List {
                ForEach(0..<9, id: \.self) { index in
                    Picker("Shortcut \(index + 1)", selection: Binding(get: { shortcuts[index] }, set: { value in
                        var updated = shortcuts
                        updated[index] = value
                        stored = updated.joined(separator: " ")
                    })) {
                        ForEach(DeckKeys.choices, id: \.self) { Text($0) }
                    }
                }
                Button("Restore defaults") { stored = "" }
            }.navigationTitle("Shortcuts").toolbar { Button("Done") { customize = false } }
        }
    }

    private func valid(_ text: String) -> Bool {
        !text.isEmpty && text.count <= 2048 && text.rangeOfCharacter(from: .controlCharacters.union(.newlines)) == nil
    }

    private func insert(_ text: String) {
        guard session.live, valid(text) else { return }
        session.release()
        session.send(text)
        keyboard()
    }

    private func edit(_ text: String) {
        original = text
        draft = text
        editing = true
    }

    private var snippetList: some View {
        VStack(alignment: .leading, spacing: 12) {
            Button { edit("") } label: { Label("New snippet", systemImage: "plus") }
                .disabled(snippets.count >= 50)
            Text("Tap to insert. Hold to edit or delete. Never save passwords.").font(.caption).foregroundColor(Theme.muted)
            ForEach(snippets, id: \.self) { line in
                Button { insert(line) } label: { row(line) }
                    .contextMenu {
                        Button("Edit") { edit(line) }
                        Button("Delete", role: .destructive) { saved = snippets.filter { $0 != line }.joined(separator: "\n") }
                    }
            }
        }.frame(maxWidth: .infinity, alignment: .leading)
    }

    private func row(_ line: String) -> some View {
        Text(line).font(.custom("HackNFM-Regular", size: 16, relativeTo: .callout)).lineLimit(1)
            .frame(maxWidth: .infinity, alignment: .leading).padding(10)
            .background(Theme.raised, in: RoundedRectangle(cornerRadius: 10))
    }

    private var history: some View {
        VStack(spacing: 8) {
            HStack {
                Button("Previous") { session.press(.up) }
                Button("Next") { session.press(.down) }
                Button("Ctrl-R") { session.release(); session.send("\u{12}"); keyboard() }
            }.buttonStyle(.bordered)
            TextField("Search terminal output", text: $query).focused($searching).textFieldStyle(.roundedBorder)
                .textInputAutocapitalization(.never).autocorrectionDisabled().onSubmit { searching = false }
            ForEach(Array(lines.filter { query.isEmpty || $0.localizedCaseInsensitiveContains(query) }.prefix(50).enumerated()), id: \.offset) { item in
                Button { pending = item.element; confirming = true } label: { row(item.element) }
                    .disabled(!valid(item.element))
            }
        }
    }
}

private struct RepeatKey: ViewModifier {
    let enabled: Bool
    @ViewBuilder func body(content: Content) -> some View {
        if #available(iOS 17, *), enabled { content.buttonRepeatBehavior(.enabled) }
        else { content }
    }
}
