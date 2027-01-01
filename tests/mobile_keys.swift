import Foundation

@main
struct KeyTests {
    static func main() throws {
        try checkControls()
        // Compare with the Android deck rather than keeping a third copy of its layout.
        let source = try String(contentsOfFile: "android/TerminalDeck.java", encoding: .utf8)
        func labels(_ start: String) -> [String] {
            let declaration = source.components(separatedBy: start)[1].components(separatedBy: "};")[0]
            return String(declaration).components(separatedBy: "\"").enumerated().compactMap { $0.offset % 2 == 1 ? $0.element : nil }
        }
        precondition(labels("DEFAULTS = ") == DeckKeys.defaults)
        precondition(labels("ROWS = ") == DeckKeys.choices)
        precondition(DeckKeys.shortcuts("bogus") == DeckKeys.defaults)
        let custom = Array(DeckKeys.defaults.reversed())
        precondition(DeckKeys.shortcuts(custom.joined(separator: " ")) == custom)
        func key(_ name: String, app: Bool = false, ctrl: Bool = false, alt: Bool = false) -> String {
            DeckKeys.sequence(name, app: app, ctrl: ctrl, alt: alt)
        }
        for name in DeckKeys.choices {
            precondition(key(name).isEmpty == ["Ctrl", "Alt", "Paste"].contains(name))
        }
        precondition(key("⇧Tab") == "\u{1b}[Z" && key("Tab") == "\t")
        precondition(key("^C") == "\u{03}" && key("^") == "^")
        precondition(key("↑", app: true) == "\u{1b}OA" && key("→", ctrl: true) == "\u{1b}[1;5C")
        precondition(key("Home", app: true) == "\u{1b}OH" && key("End") == "\u{1b}[F")
        precondition(key("F1") == "\u{1b}OP" && key("F12", alt: true) == "\u{1b}[24;3~")
        precondition(key("PgDn") == "\u{1b}[6~" && key("Del") == "\u{1b}[3~")
        precondition(Keys.paste("a\u{1b}b\nc") == "ab\rc")
    }
}

private func checkControls() throws {
    let android = try String(contentsOfFile: "android/MainActivity.java", encoding: .utf8)
    let iphone = try String(contentsOfFile: "ios/Yon.swift", encoding: .utf8)
    for label in ["Session ended", "Connect again", "Back to profiles", "Show terminal output",
                  "Trust and connect", "Do not connect"] {
        let host = try String(contentsOfFile: "android/HostCheck.java", encoding: .utf8)
        precondition((android.contains(label) || host.contains(label)) && iphone.contains(label), label)
    }
    let data = try Data(contentsOf: URL(fileURLWithPath: "assets/quick.json"))
    let icons = try JSONDecoder().decode([String: [[Double]]].self, from: data)
    let menu = try String(contentsOfFile: "android/RadialMenu.java", encoding: .utf8)
    let swift = try String(contentsOfFile: "ios/Quick.swift", encoding: .utf8)
    for (name, lines) in icons {
        precondition(menu.contains("\"\(name)\"") && swift.contains("\"\(name)\""), name)
        precondition(!lines.isEmpty && lines.allSatisfy { $0.count >= 4 && $0.count % 2 == 0 })
    }
}
