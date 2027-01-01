import SwiftUI

enum QuickAction: String, CaseIterable {
    case sudo = "Sudo", paste = "Paste", escape = "Esc", interrupt = "Ctrl-C"
    case tab = "Tab", keyboard = "Keyboard", copy = "Copy", end = "Ctrl-D"
    var symbol: String {
        switch self {
        case .sudo: return "key.fill"
        case .paste: return "doc.on.clipboard"
        case .escape: return "escape"
        case .interrupt: return "stop.circle"
        case .tab: return "arrow.right.to.line"
        case .keyboard: return "keyboard"
        case .copy: return "doc.on.doc"
        case .end: return "eject"
        }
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
                    Label(item.rawValue, systemImage: item.symbol).tag(item)
                }
            }.labelsHidden()
        }
    }
    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Toggle("Double-tap quick circle", isOn: $enabled)
            if enabled {
                DisclosureGroup("Customize shortcuts") {
                    choice("Top", $top)
                    choice("Right", $right)
                    choice("Bottom", $bottom)
                    choice("Left", $left)
                }
            }
            Divider()
            Toggle("Sudo password", isOn: $assist)
            Text("Insert a password at a hidden remote prompt. Only use this after running sudo yourself. yon never presses Return or saves the password.")
                .font(.footnote).foregroundColor(Theme.muted)
        }.card()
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
                Image(systemName: action.symbol).font(.system(size: 19, weight: .medium))
                Text(action.rawValue).font(.system(size: 11, weight: .semibold)).minimumScaleFactor(0.7)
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
                Color.black.opacity(0.25).onTapGesture { choose(nil) }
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
                                Image(systemName: "xmark").frame(width: 44, height: 44).background(Theme.raised, in: Circle())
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
}

struct PasswordSheet: View {
    let prompt: PasswordPrompt
    @ObservedObject var session: Session
    @Environment(\.dismiss) private var dismiss
    @State private var password = ""
    @FocusState private var focused: Bool
    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                HStack {
                    Label("Sudo password", systemImage: "key.fill").font(.headline)
                    Spacer()
                    Button("Cancel") { dismiss() }
                }
                Text(prompt.account).font(.callout.monospaced())
                Text("Any program can imitate sudo. Insert only if you started it. Press Return separately.")
                    .font(.footnote).foregroundColor(Theme.warn)
                SecureField("Password", text: $password)
                    .textContentType(.password).focused($focused).textFieldStyle(.roundedBorder)
                    .privacySensitive()
                Button("Insert") {
                    guard session.live, session.prompt == prompt.id else { dismiss(); return }
                    do {
                        try Bridge.call("secret", ["text": password, "frame": prompt.id])
                        session.ctrl = false
                        session.alt = false
                    } catch { session.notice = error.localizedDescription }
                    password = ""
                    dismiss()
                }.buttonStyle(WideButton(primary: true)).disabled(password.isEmpty || session.prompt != prompt.id)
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
