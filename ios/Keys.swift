import Foundation

enum Arrow: String, CaseIterable {
    case up = "A", down = "B", right = "C", left = "D"
}

enum Keys {
    static func arrow(_ arrow: Arrow, app: Bool, ctrl: Bool = false, alt: Bool = false) -> String {
        let modifier = 1 + (alt ? 2 : 0) + (ctrl ? 4 : 0)
        if modifier > 1 { return "\u{1b}[1;\(modifier)\(arrow.rawValue)" }
        return (app ? "\u{1b}O" : "\u{1b}[") + arrow.rawValue
    }

    static func text(_ text: String, ctrl: Bool = false, alt: Bool = false) -> String {
        var result = text.replacingOccurrences(of: "\r\n", with: "\r").replacingOccurrences(of: "\n", with: "\r")
        if ctrl, result.unicodeScalars.count == 1, let value = result.unicodeScalars.first?.value {
            switch value {
            case 0x40...0x5f, 0x61...0x7a: result = String(UnicodeScalar(UInt8(value & 0x1f)))
            case 0x20: result = "\0"
            case 0x2f: result = "\u{1f}"
            case 0x3f: result = "\u{7f}"
            default: break
            }
        }
        return alt ? "\u{1b}" + result : result
    }

    /// Pasted text may not carry escape sequences or other control characters.
    static func paste(_ text: String) -> String {
        var scalars = String.UnicodeScalarView()
        for scalar in Keys.text(text).unicodeScalars
        where scalar == "\r" || scalar == "\t" || scalar.properties.generalCategory != .control {
            scalars.append(scalar)
        }
        return String(scalars)
    }
}

enum DeckKeys {
    static let defaults = ["⇧Tab", "?", "/", "Paste", "Esc", "Tab", "Ctrl", "Alt", "^C"]
    static let rows = [
        ["←", "↑", "↓", "→", "Esc", "Tab", "Ctrl", "Alt"],
        ["⇧Tab", "^C", "^D", "^Z", "/", "|", "~", "-"],
        ["Home", "PgUp", "PgDn", "End", "=", ":", ";", "!"],
        ["*", "$", "%", "^", "<", ">", "(", ")"],
        ["{", "}", "[", "]", "Paste", "Del", "Ins", "@"],
        ["F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8"],
        ["F9", "F10", "F11", "F12", "?", "_", "^L", "^R"]
    ]
    static let choices = rows.flatMap { $0 }

    static func shortcuts(_ stored: String) -> [String] {
        let keys = stored.components(separatedBy: " ")
        return keys.count == defaults.count && keys.allSatisfy(choices.contains) ? keys : defaults
    }

    static func sequence(_ key: String, app: Bool, ctrl: Bool, alt: Bool) -> String {
        let modifier = 1 + (alt ? 2 : 0) + (ctrl ? 4 : 0)
        let prefix = modifier == 1 ? "" : ";\(modifier)"
        let esc = "\u{1b}"
        if let arrow = ["←": Arrow.left, "↑": .up, "↓": .down, "→": .right][key] {
            return Keys.arrow(arrow, app: app, ctrl: ctrl, alt: alt)
        }
        if let suffix = ["Home":"H", "End":"F", "F1":"P", "F2":"Q", "F3":"R", "F4":"S"][key] {
            if modifier != 1 { return esc + "[1" + prefix + suffix }
            return esc + (app || key.hasPrefix("F") ? "O" : "[") + suffix
        }
        if let code = ["Ins":2, "Del":3, "PgUp":5, "PgDn":6, "F5":15, "F6":17,
                       "F7":18, "F8":19, "F9":20, "F10":21, "F11":23, "F12":24][key] {
            return esc + "[\(code)" + prefix + "~"
        }
        if key == "⇧Tab" { return esc + "[Z" }
        if key.hasPrefix("^"), key.count == 2 { return Keys.text(String(key.suffix(1)), ctrl: true) }
        guard choices.contains(key), !["Ctrl", "Alt", "Paste"].contains(key) else { return "" }
        return Keys.text(key == "Esc" ? esc : key == "Tab" ? "\t" : key, ctrl: ctrl, alt: alt)
    }
}
