import Foundation

struct Run: Decodable, Equatable {
    let x, y: Int
    let text: String
    let fg, bg: Int
    let bold: Bool
    let width: Int

    /// Pieces that can be drawn at a cell boundary. A glyph from a fallback font never shifts the next one.
    var pieces: [(text: String, x: Int, width: Int)] {
        if text.utf8.allSatisfy({ $0 < 128 }) { return [(text, x, width)] }
        let characters = Array(text)
        let uniform = characters.count == width ? 1 : characters.count * 2 == width ? 2 : 0
        var column = x
        return characters.map { character in
            let cells = uniform > 0 ? uniform : Run.isWide(character) ? 2 : 1
            defer { column += cells }
            return (String(character), column, cells)
        }
    }

    private static func isWide(_ character: Character) -> Bool {
        guard let first = character.unicodeScalars.first else { return false }
        if first.properties.isEmojiPresentation || character.unicodeScalars.contains(where: { $0.value == 0xfe0f }) {
            return true
        }
        switch first.value {
        case 0x1100...0x115f, 0x2e80...0x303e, 0x3041...0xa4cf, 0xac00...0xd7a3, 0xf900...0xfaff,
             0xfe30...0xfe6f, 0xff00...0xff60, 0xffe0...0xffe6, 0x20000...0x3fffd:
            return true
        default:
            return false
        }
    }
}

struct Screen: Decodable, Equatable {
    let cols, rows, cx, cy: Int
    let cursor, app_cursor, alternate: Bool
    let scrolled: UInt64
    let runs: [Run]

    var text: String {
        var lines: [Int: [Run]] = [:]
        for run in runs { lines[run.y, default: []].append(run) }
        let all = (0..<max(0, rows)).map { y -> String in
            var line = "", column = 0
            for run in (lines[y] ?? []).sorted(by: { $0.x < $1.x }) {
                line += String(repeating: " ", count: max(0, run.x - column)) + run.text
                column = run.x + run.width
            }
            while line.last == " " { line.removeLast() }
            return line
        }
        return all.joined(separator: "\n").trimmingCharacters(in: .newlines)
    }
}

struct Reply: Decodable {
    let error, key, status, question: String?
    let ready, ended, hidden: Bool?
    let prompt: UInt64?
    let concealed, fresh, encrypted: Bool?
    let screen: Screen?
    let history: [Past]?
    let choices: [String]?
    let dashboard: String?
}

struct Past: Decodable {
    let number: UInt64
    let runs: [Run]
    let cost: Int
}

struct Scrollback {
    private(set) var rows: [Past] = []
    private var cost = 0

    mutating func append(_ batch: [Past]) {
        for line in batch {
            rows.append(line)
            cost += line.cost
        }
        var drop = 0
        while rows.count - drop > 4000 || cost > 4 * 1024 * 1024 {
            cost -= rows[drop].cost
            drop += 1
        }
        rows.removeFirst(drop)
    }

    // History and screen updates travel independently. Never show a row twice.
    func visible(before screen: Screen) -> ArraySlice<Past> {
        if screen.alternate { return [] }
        let end = rows.lastIndex { $0.number < screen.scrolled }.map { $0 + 1 } ?? 0
        return rows[..<end]
    }

    func text(with screen: Screen) -> String {
        let past = visible(before: screen).map { $0.runs.map(\.text).joined() }
        return (past + [screen.text]).joined(separator: "\n")
    }
}
