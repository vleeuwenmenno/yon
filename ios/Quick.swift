import SwiftUI

enum QuickAction: String, CaseIterable {
    case sudo = "Sudo", paste = "Paste", escape = "Esc", interrupt = "Ctrl-C"
    var title: String { self == .sudo ? "Secret" : rawValue }
    case tab = "Tab", keyboard = "Keyboard", copy = "Copy", end = "Ctrl-D"
}

// Both apps draw the same 24-unit paths at 20 points.
struct QuickIcon: View {
    let name: String
    private static let paths: [String: [[CGFloat]]] = {
        guard let url = Bundle.main.url(forResource: "quick", withExtension: "json"),
              let data = try? Data(contentsOf: url) else { return [:] }
        return (try? JSONDecoder().decode([String: [[CGFloat]]].self, from: data)) ?? [:]
    }()
    var body: some View {
        Path { path in
            for line in Self.paths[name] ?? [] {
                for i in stride(from: 0, to: line.count - 1, by: 2) {
                    let point = CGPoint(x: line[i] * 20 / 24, y: line[i + 1] * 20 / 24)
                    if i == 0 { path.move(to: point) } else { path.addLine(to: point) }
                }
            }
        }.stroke(style: StrokeStyle(lineWidth: 1.7, lineCap: .round, lineJoin: .round))
            .frame(width: 20, height: 20).accessibilityHidden(true)
    }
}

struct QuickSettings: View {
    @AppStorage("quick.enabled") private var enabled = true
    @AppStorage("quick.sudo") private var assist = false
    @AppStorage("quick.top") private var top = QuickAction.sudo
    @AppStorage("quick.right") private var right = QuickAction.paste
    @AppStorage("quick.bottom") private var bottom = QuickAction.interrupt
    @AppStorage("quick.left") private var left = QuickAction.escape

    private func choice(_ title: String, _ action: Binding<QuickAction>) -> some View {
        HStack {
            Text(title)
            Spacer()
            Picker(title, selection: action) {
                ForEach(QuickAction.allCases, id: \.self) { item in
                    Text(item.title).tag(item)
                }
            }.labelsHidden()
        }
    }
    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Double-tap quick circle").font(.headline)
            VStack(alignment: .leading, spacing: 12) {
                Toggle("Open on double tap", isOn: $enabled)
                DisclosureGroup("Customize shortcuts") {
                    choice("Top", $top)
                    choice("Right", $right)
                    choice("Bottom", $bottom)
                    choice("Left", $left)
                }
            }.card()
            Text("Secret").font(.headline)
            VStack(alignment: .leading, spacing: 12) {
                Toggle("Fill from password manager", isOn: $assist)
                Text("Type or autofill a secret in a remote session. If hidden input is unconfirmed, yon asks again before inserting. Press Return separately.")
                    .font(.footnote).foregroundColor(Theme.muted)
            }.card()
        }
    }
}

struct QuickCircle: View {
    let point: CGPoint
    var local = false
    let choose: (QuickAction?) -> Void
    @AppStorage("quick.top") private var top = QuickAction.sudo
    @AppStorage("quick.right") private var right = QuickAction.paste
    @AppStorage("quick.bottom") private var bottom = QuickAction.interrupt
    @AppStorage("quick.left") private var left = QuickAction.escape

    private func item(_ action: QuickAction) -> some View {
        Button { choose(action) } label: {
            VStack(spacing: 3) {
                QuickIcon(name: action.rawValue)
                Text(action.title).font(.system(size: 11, weight: .semibold)).minimumScaleFactor(0.7)
            }.frame(width: 60, height: 56).contentShape(Rectangle())
        }.foregroundColor(action == .interrupt ? Theme.danger : Theme.accent)
            .disabled(local && action == .sudo)
            .opacity(local && action == .sudo ? 0.4 : 1)
    }

    var body: some View {
        GeometryReader { geo in
            let radius = min(106, min(geo.size.width, geo.size.height) / 2)
            let x = min(max(radius, point.x), geo.size.width - radius)
            let y = min(max(radius, point.y), geo.size.height - radius)
            ZStack {
                Color.black.opacity(0.25).frame(width: geo.size.width, height: geo.size.height).onTapGesture { choose(nil) }
                Group {
                    if radius >= 82 {
                        ZStack {
                            Circle().fill(Theme.card)
                            Circle().stroke(Theme.line, lineWidth: 1)
                            item(top).offset(y: 32 - radius)
                            item(bottom).offset(y: radius - 32)
                            item(left).offset(x: 32 - radius)
                            item(right).offset(x: radius - 32)
                            Button { choose(nil) } label: {
                                QuickIcon(name: "Dismiss").frame(width: 44, height: 44).background(Theme.raised, in: Circle())
                            }.accessibilityLabel("Dismiss")
                        }.frame(width: radius * 2, height: radius * 2).position(x: x, y: y)
                    } else {
                        HStack(spacing: 0) { item(left); item(top); item(right); item(bottom) }
                            .background(Theme.card, in: Capsule())
                    }
                }.buttonStyle(.plain)
            }
        }
        .accessibilityAction(.escape) { choose(nil) }
    }
}

struct PasswordPrompt: Identifiable {
    let id: UInt64
    let account: String
    let concealed: Bool
}

struct PasswordSheet: View {
    let prompt: PasswordPrompt
    @ObservedObject var session: Session
    @Environment(\.dismiss) private var dismiss
    @State private var password = ""
    @State private var confirmVisible = false
    private func insert(anyway: Bool) {
        guard session.visible, session.live, session.fresh, session.prompt == prompt.id else { dismiss(); return }
        do {
            try session.call("secret", ["text": password, "frame": prompt.id, "anyway": anyway])
            session.ctrl = false
            session.alt = false
        } catch { session.notice = error.localizedDescription }
        password = ""
        dismiss()
    }
    @FocusState private var focused: Bool
    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                HStack {
                    Label("Secret", systemImage: "key.fill").font(.headline)
                    Spacer()
                    Button("Cancel") { dismiss() }
                }
                Text(prompt.account).font(.callout.monospaced())
                Text(prompt.concealed ? "The server reports hidden input. Any program can imitate a prompt. Press Return separately." : "Hidden input is unconfirmed. Your secret may appear on screen, in history or in logs.")
                    .font(.footnote).foregroundColor(Theme.warn)
                SecureField("Password", text: $password)
                    .textContentType(.password).focused($focused).textFieldStyle(.roundedBorder)
                    .privacySensitive()
                Button(session.fresh ? "Insert" : "Checking connection…") {
                    if prompt.concealed { insert(anyway: false) } else { confirmVisible = true }
                }.buttonStyle(WideButton(primary: true)).disabled(password.isEmpty || !session.fresh || session.prompt != prompt.id)
                .alert("Insert into possibly visible input?", isPresented: $confirmVisible) {
                    Button("Cancel", role: .cancel) {}
                    Button("Insert anyway", role: .destructive) { insert(anyway: true) }
                } message: {
                    Text("The secret may appear on screen, in history or in logs on " + prompt.account + ". Return stays manual.")
                }
            }.padding(24)
        }
        .onAppear { focused = true }
        .onDisappear { password = "" }
        .onChange(of: session.prompt) { if $0 != prompt.id { dismiss() } }
        .task {
            try? await Task.sleep(nanoseconds: 120_000_000_000)
            if !Task.isCancelled { dismiss() }
        }
    }
}
