import SwiftUI
import UIKit
import SafariServices
import CoreText

// MARK: - Model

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
    let cursor, app_cursor: Bool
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
    let screen: Screen?
}

enum Bridge {
    @MainActor @discardableResult
    static func call(_ op: String, _ values: [String: Any] = [:]) throws -> Reply {
        if op == "key" || op == "connect" || op == "import" {
            var dir = URL(fileURLWithPath: NSHomeDirectory()).appendingPathComponent("Library/Application Support/yon", isDirectory: true)
            try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true,
                attributes: [.posixPermissions: 0o700, .protectionKey: FileProtectionType.complete])
            var attributes = URLResourceValues()
            attributes.isExcludedFromBackup = true
            try dir.setResourceValues(attributes)
        }
        var request = values
        request["op"] = op
        let data = try JSONSerialization.data(withJSONObject: request)
        let result: UnsafePointer<CChar>? = yon_call(String(decoding: data, as: UTF8.self))
        guard let result = result else { throw Failure("The connection library did not answer") }
        // Copied here, because the next call frees it.
        let text = String(cString: result)
        guard let reply = try? JSONDecoder().decode(Reply.self, from: Data(text.utf8)) else {
            throw Failure("The connection library sent an unreadable answer")
        }
        if let error = reply.error { throw Failure(error) }
        return reply
    }
}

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

struct GridSize: Equatable {
    let cols, rows: Int
}

// MARK: - State

@MainActor
final class Store: ObservableObject {
    @Published private(set) var profiles: [Profile] = []
    @Published private(set) var identities = UserDefaults.standard.dictionary(forKey: "identities") as? [String:String] ?? [:]
    @Published private(set) var last: Profile?
    @Published private(set) var key = ""
    @Published private(set) var keyError: String?
    private let defaults = UserDefaults.standard

    init() {
        if let data = defaults.data(forKey: "profiles") {
            if let saved = try? JSONDecoder().decode([Profile].self, from: data) {
                profiles = saved
            } else {
                defaults.set(data, forKey: "profiles.unreadable")
            }
        }
        last = defaults.data(forKey: "last").flatMap { try? JSONDecoder().decode(Profile.self, from: $0) }
    }

    func loadKey() {
        guard key.isEmpty else { return }
        do {
            guard let value = try Bridge.call("key").key, !value.isEmpty else { throw Failure("No device key") }
            key = value
            keyError = nil
        } catch {
            keyError = error.localizedDescription
        }
    }

    func importKey(_ data: Data) throws {
        let id = UUID().uuidString
        guard let text = String(data: data, encoding: .utf8),
              let fingerprint = try Bridge.call("import", ["id": id, "text": text]).key else {
            throw Failure("Expected an OpenSSH private key")
        }
        identities[id] = fingerprint
        defaults.set(identities, forKey: "identities")
    }

    func removeKey(_ id: String) throws {
        try Bridge.call("remove", ["id": id])
        identities[id] = nil
        defaults.set(identities, forKey: "identities")
        for index in profiles.indices where profiles[index].identity == id { profiles[index].identity = "" }
        write(profiles, "profiles")
        if var p = last, p.identity == id { p.identity = ""; remember(p) }
    }

    func hasKey(_ id: String) -> Bool {
        guard UUID(uuidString: id) != nil, identities[id] != nil else { return false }
        let path = NSHomeDirectory() + "/Library/Application Support/yon/identity-" + id
        return FileManager.default.fileExists(atPath: path)
    }

    func available(_ profile: Profile) -> Bool {
        profile.keyID == "device_key" || hasKey(profile.keyID)
    }

    func append(_ items: [Profile]) {
        profiles.append(contentsOf: items)
        write(profiles, "profiles")
    }

    func save(_ profile: Profile) throws {
        if profile.name.isEmpty { throw Failure("Name this profile to save it") }
        if let index = profiles.firstIndex(where: { $0.id == profile.id }) {
            profiles[index] = profile
        } else {
            if profiles.count >= Profile.limit { throw Failure("Up to \(Profile.limit) profiles") }
            profiles.append(profile)
        }
        write(profiles, "profiles")
    }

    func delete(_ profile: Profile) {
        profiles.removeAll { $0.id == profile.id }
        write(profiles, "profiles")
    }

    func remember(_ profile: Profile) {
        var copy = profile
        copy.selectedTunnel = nil
        last = copy
        write(copy, "last")
    }

    private func write<T: Encodable>(_ value: T, _ name: String) {
        if let data = try? JSONEncoder().encode(value) { defaults.set(data, forKey: name) }
    }
}

@MainActor
final class Session: ObservableObject {
    @Published private(set) var target: Profile?
    @Published private(set) var status = ""
    @Published private(set) var ready = false
    @Published private(set) var ended = false
    @Published private(set) var question: String?
    @Published var notice: String?
    @Published var hidden = false
    @Published private(set) var prompt: UInt64?
    @Published var ctrl = false
    @Published var alt = false
    @Published var visible = false
    /// Waits for the user to agree to close the live session.
    @Published var pending: Profile?

    private(set) var screen: Screen?
    weak var grid: GridView?
    /// Set by the grid's layout. The next tick sends it, so a keyboard animation costs few resizes.
    var size: GridSize?
    private var sent: GridSize?
    // The password keyboard can resize the grid and invalidate its own prompt.
    var passwordOpen = false
    private var loop: Task<Void, Never>?

    var live: Bool { ready && !ended && question == nil }
    var running: Bool { target != nil && !ended }

    func request(_ profile: Profile) {
        if running { pending = profile } else { start(profile) }
    }

    func start(_ profile: Profile) {
        if running { finish() }
        target = profile
        prompt = nil
        status = "Connecting"
        ready = false
        ended = false
        question = nil
        notice = nil
        ctrl = false
        alt = false
        pending = nil
        sent = nil
        screen = nil
        grid?.show(nil)
        visible = true
        loop = Task { [weak self] in
            while !Task.isCancelled {
                guard let self = self else { return }
                self.tick()
                try? await Task.sleep(nanoseconds: 33_000_000)
            }
        }
    }

    /// Connecting waits for the first layout, so the server starts with the right size.
    private func tick() {
        guard let target = target, !ended, let size = size else { return }
        do {
            if sent == nil {
                sent = size
                var request: [String:Any] = ["host": target.host, "user": target.user, "port": target.port,
                    "identity": target.keyID, "cols": size.cols, "rows": size.rows]
                if let t = target.selectedTunnel {
                    request["tunnel"] = ["phone": t.phone, "host": t.host, "server": t.server] as [String:Any]
                }
                try Bridge.call("connect", request)
            } else if ready, !passwordOpen, sent != size {
                sent = size
                try Bridge.call("resize", ["cols": size.cols, "rows": size.rows])
            }
            let reply = try Bridge.call("poll")
            if let value = reply.status, value != status { status = value }
            if let value = reply.ready, value != ready { ready = value }
            if let value = reply.hidden, hidden != value { hidden = value }
            if reply.prompt != prompt { prompt = reply.prompt }
            if reply.question != question { question = reply.question }
            if let value = reply.screen {
                screen = value
                grid?.show(value)
            }
            if reply.ended == true { finish() }
        } catch {
            status = error.localizedDescription
            finish()
        }
    }

    private func finish() {
        loop?.cancel()
        loop = nil
        ended = true
        passwordOpen = false
        prompt = nil
        ready = false
        question = nil
        _ = try? Bridge.call("close")
    }

    func close() {
        if running { finish() }
        target = nil
        screen = nil
        visible = false
    }

    func unlock(_ value: String) {
        guard hidden, question != nil else { return }
        question = nil
        do { try Bridge.call("unlock", ["passphrase": value]) }
        catch { status = error.localizedDescription; finish() }
    }

    func trust(_ accept: Bool) {
        guard question != nil else { return }
        question = nil
        do {
            try Bridge.call("trust", ["accept": accept])
        } catch {
            status = error.localizedDescription
            finish()
        }
    }

    func send(_ text: String) {
        guard live, !text.isEmpty else { return }
        do {
            try Bridge.call("input", ["text": text])
            if notice != nil { notice = nil }
        } catch {
            notice = "Input was not delivered: " + error.localizedDescription
        }
    }

    /// Text from the keyboard or key bar. It uses up Ctrl and Alt.
    func type(_ text: String) {
        send(Keys.text(text, ctrl: ctrl, alt: alt))
        release()
    }

    func press(_ arrow: Arrow) {
        move(arrow, ctrl: ctrl, alt: alt)
        release()
    }

    func move(_ arrow: Arrow, ctrl: Bool = false, alt: Bool = false) {
        send(Keys.arrow(arrow, app: screen?.app_cursor ?? false, ctrl: ctrl, alt: alt))
    }

    private func release() {
        if ctrl { ctrl = false }
        if alt { alt = false }
    }
}

// MARK: - Terminal grid

extension UIColor {
    convenience init(rgb: Int) {
        self.init(red: CGFloat((rgb >> 16) & 255) / 255, green: CGFloat((rgb >> 8) & 255) / 255,
                  blue: CGFloat(rgb & 255) / 255, alpha: 1)
    }
}

final class GridView: UIView, UIKeyInput {
    weak var session: Session?
    private var screen: Screen?
    var palette = Palette.wave
    var heavy = false
    private var fontSize: CGFloat = 0
    private var regular = UIFont.monospacedSystemFont(ofSize: 13, weight: .regular)
    private var bold = UIFont.monospacedSystemFont(ofSize: 13, weight: .bold)
    private var cell = CGSize(width: 8, height: 16)
    private let inset: CGFloat = 6
    private let pad = CursorPad()
    var quick: ((CGPoint) -> Void)?
    private lazy var doubleTap: UITapGestureRecognizer = {
        let recognizer = UITapGestureRecognizer(target: self, action: #selector(doubleTapped(_:)))
        recognizer.numberOfTapsRequired = 2
        return recognizer
    }()
    var shortcuts = true { didSet { doubleTap.isEnabled = shortcuts } }

    var autocorrectionType: UITextAutocorrectionType = .no
    var autocapitalizationType: UITextAutocapitalizationType = .none
    var spellCheckingType: UITextSpellCheckingType = .no
    var smartQuotesType: UITextSmartQuotesType = .no
    var smartDashesType: UITextSmartDashesType = .no
    var smartInsertDeleteType: UITextSmartInsertDeleteType = .no
    var keyboardAppearance: UIKeyboardAppearance = .dark
    var keyboardType: UIKeyboardType = .default

    override init(frame: CGRect) {
        super.init(frame: frame)
        isOpaque = true
        clipsToBounds = true
        backgroundColor = UIColor(rgb: Theme.backgroundRGB)
        contentMode = .redraw
        isAccessibilityElement = true
        accessibilityLabel = "Terminal"
        addSubview(pad)
        pad.send = { [weak self] arrow in self?.session?.move(arrow) }
        let single = UITapGestureRecognizer(target: self, action: #selector(tapped))
        single.require(toFail: doubleTap)
        addGestureRecognizer(doubleTap)
        addGestureRecognizer(single)
        let hold = UILongPressGestureRecognizer(target: self, action: #selector(held(_:)))
        hold.minimumPressDuration = 0.35
        addGestureRecognizer(hold)
    }

    required init?(coder: NSCoder) { nil }

    override var accessibilityValue: String? {
        get { screen?.text }
        set {}
    }

    func show(_ screen: Screen?) {
        self.screen = screen
        setNeedsDisplay()
    }

    func setFontSize(_ size: CGFloat) {
        guard size != fontSize else { return }
        fontSize = size
        regular = Theme.mono(size, bold: false)
        bold = Theme.mono(size, bold: true)
        let advance = CTLineGetTypographicBounds(line("0", regular, 0), nil, nil, nil)
        cell = CGSize(width: max(1, CGFloat(advance)), height: max(1, ceil(regular.lineHeight)))
        setNeedsLayout()
        setNeedsDisplay()
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        let cols = Int((bounds.width - 2 * inset) / cell.width), rows = Int((bounds.height - 2 * inset) / cell.height)
        guard fontSize > 0, cols >= 2, rows >= 1 else { return }
        session?.size = GridSize(cols: min(cols, 1000), rows: min(rows, 1000))
    }

    // MARK: Drawing

    private func line(_ text: String, _ font: UIFont, _ rgb: Int) -> CTLine {
        let color = NSAttributedString.Key(kCTForegroundColorAttributeName as String)
        return CTLineCreateWithAttributedString(NSAttributedString(
            string: text, attributes: [.font: font, color: UIColor(rgb: rgb).cgColor, .ligature: 0]))
    }

    /// Edges land on whole pixels, so neighbouring backgrounds leave no seam.
    private func box(_ x: Int, _ y: Int, _ width: Int) -> CGRect {
        let scale = max(1, contentScaleFactor)
        let left = ((inset + CGFloat(x) * cell.width) * scale).rounded() / scale
        let right = ((inset + CGFloat(x + width) * cell.width) * scale).rounded() / scale
        return CGRect(x: left, y: inset + CGFloat(y) * cell.height, width: right - left, height: cell.height)
    }

    override func draw(_ rect: CGRect) {
        guard let context = UIGraphicsGetCurrentContext() else { return }
        context.setFillColor(UIColor(rgb: palette.colors[0]).cgColor)
        context.fill(bounds)
        guard let screen = screen else { return }
        for run in screen.runs where run.bg != Theme.backgroundRGB {
            context.setFillColor(UIColor(rgb: palette.rgb(run.bg)).cgColor)
            context.fill(box(run.x, run.y, run.width))
        }
        for run in screen.runs {
            let font = run.bold || heavy ? bold : regular
            for piece in run.pieces where piece.text.contains(where: { $0 != " " }) {
                let line = self.line(piece.text, font, palette.rgb(run.fg))
                let wanted = CGFloat(piece.width) * cell.width
                let natural = CGFloat(CTLineGetTypographicBounds(line, nil, nil, nil))
                let squeeze = natural > wanted + 0.5 ? wanted / natural : 1
                context.textMatrix = CGAffineTransform(scaleX: squeeze, y: -1)
                context.textPosition = CGPoint(x: inset + CGFloat(piece.x) * cell.width,
                                               y: inset + CGFloat(run.y) * cell.height + regular.ascender)
                CTLineDraw(line, context)
            }
        }
        if screen.cursor {
            let cursor = box(screen.cx, screen.cy, 1), accent = UIColor(rgb: Theme.accentRGB)
            if isFirstResponder {
                context.setFillColor(accent.withAlphaComponent(0.6).cgColor)
                context.fill(cursor)
            } else {
                context.setStrokeColor(accent.cgColor)
                context.stroke(cursor.insetBy(dx: 0.5, dy: 0.5), width: 1)
            }
        }
    }

    // MARK: Keyboard

    var live = false {
        didSet {
            guard live != oldValue else { return }
            if live {
                raiseKeyboard()
            } else {
                pad.stop()
                _ = resignFirstResponder()
            }
        }
    }

    override var canBecomeFirstResponder: Bool { live }

    override func becomeFirstResponder() -> Bool {
        defer { setNeedsDisplay() }
        return super.becomeFirstResponder()
    }

    override func resignFirstResponder() -> Bool {
        defer { setNeedsDisplay() }
        return super.resignFirstResponder()
    }

    override func didMoveToWindow() {
        super.didMoveToWindow()
        if window == nil { pad.stop() } else { raiseKeyboard() }
    }

    private func raiseKeyboard() {
        DispatchQueue.main.async { [weak self] in
            guard let self = self, self.live, self.window != nil else { return }
            _ = self.becomeFirstResponder()
        }
    }

    func toggleKeyboard() {
        _ = isFirstResponder ? resignFirstResponder() : becomeFirstResponder()
    }

    var hasText: Bool { true }
    func insertText(_ text: String) { session?.type(text) }
    func deleteBackward() { session?.type("\u{7f}") }

    private static let arrows: [String: Arrow] = [
        UIKeyCommand.inputUpArrow: .up, UIKeyCommand.inputDownArrow: .down,
        UIKeyCommand.inputLeftArrow: .left, UIKeyCommand.inputRightArrow: .right,
    ]

    private lazy var commands: [UIKeyCommand] = {
        var all: [(String, UIKeyModifierFlags)] = [(UIKeyCommand.inputEscape, []), ("\t", .shift)]
        for input in GridView.arrows.keys {
            for flags: UIKeyModifierFlags in [[], .control, .alternate] { all.append((input, flags)) }
        }
        all += "abcdefghijklmnopqrstuvwxyz[]\\/ ".map { (String($0), UIKeyModifierFlags.control) }
        return all.map { input, flags in
            let command = UIKeyCommand(input: input, modifierFlags: flags, action: #selector(hardwareKey(_:)))
            command.wantsPriorityOverSystemBehavior = true
            return command
        }
    }()

    override var keyCommands: [UIKeyCommand]? { live ? commands : nil }

    @objc private func hardwareKey(_ command: UIKeyCommand) {
        guard let input = command.input else { return }
        let ctrl = command.modifierFlags.contains(.control), alt = command.modifierFlags.contains(.alternate)
        if let arrow = GridView.arrows[input] {
            session?.move(arrow, ctrl: ctrl, alt: alt)
        } else if input == UIKeyCommand.inputEscape {
            session?.send("\u{1b}")
        } else if input == "\t" {
            session?.send("\u{1b}[Z")
        } else {
            session?.send(Keys.text(input, ctrl: ctrl))
        }
    }

    // MARK: Touch

    @objc private func doubleTapped(_ tap: UITapGestureRecognizer) {
        if live { quick?(tap.location(in: self)) }
    }

    @objc private func tapped() {
        if live, !isFirstResponder { _ = becomeFirstResponder() }
    }

    @objc private func held(_ gesture: UILongPressGestureRecognizer) {
        let point = gesture.location(in: self)
        switch gesture.state {
        case .began where live:
            // Shown away from the finger. The joystick itself is anchored where the hold began.
            let low = point.y < bounds.height / 2
            pad.center = CGPoint(x: bounds.midX, y: low ? max(50, bounds.height - 50) : 50)
            pad.start(at: point)
        case .changed:
            pad.drag(to: point)
        default:
            pad.stop()
        }
    }
}

/// A relative joystick: dragging away from the hold repeats an arrow key, faster with distance.
final class CursorPad: UIView {
    var send: ((Arrow) -> Void)?
    private var anchor = CGPoint.zero
    private var direction: Arrow?
    private var delay = 0.185
    private var loop: Task<Void, Never>?
    private var icons: [Arrow: UIImageView] = [:]

    init() {
        super.init(frame: CGRect(x: 0, y: 0, width: 76, height: 76))
        isHidden = true
        isUserInteractionEnabled = false
        backgroundColor = UIColor(rgb: Theme.raisedRGB).withAlphaComponent(0.95)
        layer.cornerRadius = 16
        layer.borderWidth = 1
        layer.borderColor = UIColor(rgb: Theme.mutedRGB).withAlphaComponent(0.5).cgColor
        let places: [(Arrow, String, CGFloat, CGFloat)] = [
            (.up, "chevron.up", 38, 16), (.down, "chevron.down", 38, 60),
            (.left, "chevron.left", 16, 38), (.right, "chevron.right", 60, 38),
        ]
        for (arrow, name, x, y) in places {
            let icon = UIImageView(image: UIImage(systemName: name))
            icon.contentMode = .scaleAspectFit
            icon.frame = CGRect(x: x - 9, y: y - 9, width: 18, height: 18)
            addSubview(icon)
            icons[arrow] = icon
        }
    }

    required init?(coder: NSCoder) { nil }

    func start(at point: CGPoint) {
        anchor = point
        isHidden = false
        turn(nil)
        UIImpactFeedbackGenerator(style: .medium).impactOccurred()
    }

    func stop() {
        isHidden = true
        turn(nil)
    }

    func drag(to point: CGPoint) {
        guard !isHidden else { return }
        let dx = point.x - anchor.x, dy = point.y - anchor.y
        let distance = max(abs(dx), abs(dy))
        var next: Arrow?
        if distance >= (direction == nil ? 10 : 6) {
            var sideways = abs(dx) > abs(dy)
            // Near a diagonal, keep the axis already in use.
            if let direction = direction, abs(abs(dx) - abs(dy)) < 4 {
                sideways = direction == .left || direction == .right
            }
            next = sideways ? (dx > 0 ? .right : .left) : (dy > 0 ? .down : .up)
        }
        delay = max(0.042, 0.185 - Double(distance) * 0.0016)
        if next != direction { turn(next) }
    }

    private func turn(_ next: Arrow?) {
        direction = next
        loop?.cancel()
        loop = nil
        for (arrow, icon) in icons {
            icon.tintColor = UIColor(rgb: arrow == next ? Theme.accentRGB : Theme.mutedRGB)
        }
        guard let next = next else { return }
        send?(next)
        let first = max(0.145, delay + 0.08)
        loop = Task { @MainActor [weak self] in
            try? await Task.sleep(nanoseconds: UInt64(first * 1e9))
            while !Task.isCancelled {
                guard let self = self, self.window != nil else { return }
                self.send?(next)
                try? await Task.sleep(nanoseconds: UInt64(self.delay * 1e9))
            }
        }
    }
}

struct TerminalGrid: UIViewRepresentable {
    @AppStorage("quick.enabled") private var shortcuts = true
    let quick: (CGPoint) -> Void
    @ObservedObject var session: Session
    let fontSize: Double
    @AppStorage("palette") private var palette = Palette.wave
    @AppStorage("bold") private var heavy = false

    func makeUIView(context: Context) -> GridView {
        let view = GridView()
        view.session = session
        session.grid = view
        view.show(session.screen)
        return view
    }

    func updateUIView(_ view: GridView, context: Context) {
        if view.palette != palette || view.heavy != heavy {
            view.palette = palette
            view.heavy = heavy
            view.setNeedsDisplay()
        }
        view.setFontSize(CGFloat(fontSize))
        view.live = session.live
        view.quick = quick
        if view.shortcuts != shortcuts { view.shortcuts = shortcuts }
    }
}

// MARK: - Look

enum Theme {
    static let backgroundRGB = 0x121119, raisedRGB = 0x2b2838, mutedRGB = 0xaea9c0, accentRGB = 0xbfa5ff
    static let background = color(backgroundRGB), card = color(0x1d1b27), raised = color(raisedRGB)
    static let line = color(0x353144), light = color(0xf4f2fc), muted = color(mutedRGB)
    static let accent = color(accentRGB), tint = color(0x322b49), live = color(0x7fd9a8)
    static let warn = color(0xf2c27b), danger = color(0xff8f95)
    private static func color(_ rgb: Int) -> Color { Color(uiColor: UIColor(rgb: rgb)) }

    static func mono(_ size: CGFloat, bold: Bool) -> UIFont {
        UIFont(name: bold ? "Menlo-Bold" : "Menlo-Regular", size: size)
            ?? .monospacedSystemFont(ofSize: size, weight: bold ? .bold : .regular)
    }
}

struct WideButton: ButtonStyle {
    var primary = false
    @Environment(\.isEnabled) private var enabled

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(.body.weight(.semibold))
            .frame(maxWidth: .infinity, minHeight: 52)
            .foregroundColor(primary ? Theme.background : Theme.accent)
            .background(primary ? Theme.accent : Theme.tint)
            .clipShape(RoundedRectangle(cornerRadius: 16))
            .opacity(!enabled ? 0.4 : configuration.isPressed ? 0.7 : 1)
    }
}

extension View {
    func card() -> some View {
        padding(16)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(Theme.card)
            .clipShape(RoundedRectangle(cornerRadius: 20))
            .overlay(RoundedRectangle(cornerRadius: 20).stroke(Theme.line))
    }

    func page(_ title: String) -> some View {
        background(Theme.background.ignoresSafeArea())
            .navigationTitle(title)
            .toolbarBackground(Theme.background, for: .navigationBar)
    }
}

/// A key in the bar below a terminal.
struct TerminalKey: View {
    private let name: String, label: String
    private let icon: String?
    private let on: Bool
    private let action: () -> Void

    init(_ name: String, icon: String? = nil, label: String? = nil, on: Bool = false, action: @escaping () -> Void) {
        self.name = name
        self.label = label ?? name
        self.icon = icon
        self.on = on
        self.action = action
    }

    var body: some View {
        Button(action: action) {
            Group {
                if let icon = icon { Image(systemName: icon) } else { Text(name) }
            }
            .font(.system(size: 14, weight: .medium))
            .lineLimit(1)
            .minimumScaleFactor(0.7)
            .frame(maxWidth: .infinity, minHeight: 42)
            .foregroundColor(on ? Theme.background : Theme.light)
            .background(on ? Theme.accent : Theme.raised)
            .clipShape(RoundedRectangle(cornerRadius: 10))
        }
        .buttonStyle(.plain)
        .accessibilityLabel(label)
        .accessibilityAddTraits(on ? .isSelected : [])
    }
}

enum Front { case home, local, remote }

/// What the top bar can do. RootView decides how.
@MainActor
struct Desk {
    let session: Session
    let console: Console
    let show: @MainActor (Front) -> Void
    /// Opens a page. Going back from it returns to the terminal that was in front.
    let visit: @MainActor (Route) -> Void
    /// Closes the remote session, after a question while it runs.
    let disconnect: @MainActor () -> Void
}

/// Home, the open terminals, options for the one in front and the settings. Home keeps a terminal running.
@MainActor
struct TopBar<Options: View>: View {
    private let desk: Desk
    private let front: Front
    private let options: Options
    @ObservedObject private var session: Session
    @ObservedObject private var console: Console

    init(_ desk: Desk, front: Front, @ViewBuilder options: () -> Options) {
        self.desk = desk
        self.front = front
        self.options = options()
        _session = ObservedObject(wrappedValue: desk.session)
        _console = ObservedObject(wrappedValue: desk.console)
    }

    var body: some View {
        HStack(spacing: 2) {
            if console.open || session.target != nil {
                Button { desk.show(.home) } label: {
                    Image(systemName: "house")
                        .frame(width: 44, height: 38)
                        .background(front == .home ? Theme.tint : Color.clear)
                        .clipShape(RoundedRectangle(cornerRadius: 12))
                        .frame(height: 48)
                        .contentShape(Rectangle())
                }
                .foregroundColor(front == .home ? Theme.accent : Theme.light)
                .accessibilityLabel(front == .home ? "Profiles" : "Minimize session to profiles")
                .accessibilityAddTraits(front == .home ? .isSelected : [])
                chips
            } else {
                Image(systemName: "terminal").font(.title2).padding(.leading, 12).accessibilityHidden(true)
                Text("yon").font(.title3.weight(.semibold)).padding(.leading, 8).accessibilityAddTraits(.isHeader)
                Spacer(minLength: 0)
            }
            options.foregroundColor(Theme.light)
            Button { desk.visit(.settings) } label: { BarIcon("gearshape") }
                .foregroundColor(Theme.light)
                .accessibilityLabel("Settings")
        }
        .foregroundColor(Theme.accent)
        .buttonStyle(.plain)
        .padding(.horizontal, 6)
        .frame(height: 52)
        .background(Theme.card.ignoresSafeArea(edges: .top))
    }

    private var chips: some View {
        ScrollViewReader { reader in
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 2) {
                    if console.open {
                        chip("Local", .local, state: console.busy ? "running a command" : "open", Theme.live) { console.close() }
                    }
                    if let target = session.target {
                        chip((session.ended ? "Ended · " : "") + target.title, .remote, state: session.status,
                             session.ended ? Theme.muted : session.live ? Theme.live : Theme.warn) { desk.disconnect() }
                    }
                }
            }
            .onAppear { reader.scrollTo(front) }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func chip(_ title: String, _ id: Front, state: String, _ dot: Color,
                      close: @escaping @MainActor () -> Void) -> some View {
        let on = front == id
        return HStack(spacing: 0) {
            Button { desk.show(id) } label: {
                HStack(spacing: 8) {
                    Circle().fill(dot).frame(width: 7, height: 7)
                    Text(title.count > 20 ? String(title.prefix(19)) + "…" : title).font(.subheadline.weight(.medium)).lineLimit(1)
                }
                .padding(.leading, 12)
                .frame(height: 48)
                .contentShape(Rectangle())
            }
            .accessibilityLabel(title + " session")
            .accessibilityValue(state)
            .accessibilityAddTraits(on ? .isSelected : [])
            Button { close() } label: {
                Image(systemName: "xmark").font(.caption.weight(.semibold)).frame(width: 40, height: 48).contentShape(Rectangle())
            }
            .accessibilityLabel("Close " + title)
        }
        .foregroundColor(on ? Theme.light : Theme.muted)
        .background {
            if on {
                RoundedRectangle(cornerRadius: 12).fill(Theme.raised)
                    .overlay(RoundedRectangle(cornerRadius: 12).stroke(Theme.line))
                    .padding(.vertical, 5)
            }
        }
        .id(id)
    }
}

struct BarIcon: View {
    private let name: String
    init(_ name: String) { self.name = name }
    var body: some View {
        Image(systemName: name).font(.body).frame(width: 44, height: 48).contentShape(Rectangle())
    }
}

/// Menu entries every terminal has.
struct TextSizeButtons: View {
    @AppStorage("fontSize") private var fontSize = 13.0

    var body: some View {
        Button { fontSize = min(24, fontSize + 1) } label: { Label("Larger text", systemImage: "plus.magnifyingglass") }
        Button { fontSize = max(8, fontSize - 1) } label: { Label("Smaller text", systemImage: "minus.magnifyingglass") }
    }
}

// MARK: - Pages

@main
@MainActor
struct YonApp: App {
    @StateObject private var store = Store()
    @StateObject private var session = Session()
    @StateObject private var console = Console()

    var body: some Scene {
        WindowGroup {
            RootView(store: store, session: session, console: console)
                .preferredColorScheme(.dark)
                .tint(Theme.accent)
        }
    }
}

enum Route: Hashable {
    case new, edit(Profile), settings
}

@MainActor
struct RootView: View {
    @ObservedObject var store: Store
    @ObservedObject var session: Session
    @ObservedObject var console: Console
    @State private var path: [Route] = []
    /// The terminal to return to after the open page.
    @State private var origin: Front?
    @State private var closing = false

    private var replacing: Binding<Bool> {
        Binding(get: { session.pending != nil }, set: { if !$0 { session.pending = nil } })
    }

    private var desk: Desk {
        Desk(session: session, console: console, show: show, visit: visit) {
            if session.running { closing = true } else { session.close() }
        }
    }

    var body: some View {
        stage
            .animation(.easeOut(duration: 0.22), value: session.visible)
            .animation(.easeOut(duration: 0.22), value: console.visible)
            .onAppear {
                store.loadKey()
                console.store = store
                console.connect = connect
            }
            .onChange(of: session.visible) { shown in if shown { console.visible = false } }
            .onChange(of: path) { pages in if pages.isEmpty, let front = origin { show(front) } }
            .alert("Close the current session?", isPresented: replacing, presenting: session.pending) { profile in
                Button("Close and connect", role: .destructive) { session.start(profile) }
                Button("Cancel", role: .cancel) {}
            } message: { profile in
                Text("Connecting to \(profile.title) ends the session with \(session.target?.title ?? "the server").")
            }
            .alert("Disconnect?", isPresented: $closing) {
                Button("Disconnect", role: .destructive) { session.close() }
                Button("Cancel", role: .cancel) {}
            } message: {
                Text("This ends the session with \(session.target?.title ?? "the server").")
            }
    }

    private var stage: some View {
        ZStack {
            NavigationStack(path: $path) {
                HomeView(store: store, path: $path, session: session, desk: desk, connect: connect)
                    .navigationDestination(for: Route.self) { route in
                        switch route {
                        case .new: EditorView(store: store, original: nil, connect: connect)
                        case .edit(let profile): EditorView(store: store, original: profile, connect: connect)
                        case .settings: SettingsView(store: store, session: session)
                        }
                    }
            }
            .accessibilityHidden(session.visible || console.visible)
            if console.visible {
                LocalConsole(console: console, bar: TopBar(desk, front: .local) { consoleMenu })
                    .transition(.move(edge: .trailing))
                    .zIndex(1)
            }
            if session.visible {
                TerminalView(session: session, desk: desk)
                    .transition(.move(edge: .trailing))
                    .zIndex(2)
            }
        }
    }

    private var consoleMenu: some View {
        Menu {
            Button { visit(.new) } label: { Label("New connection", systemImage: "plus") }
            Button { if let text = UIPasteboard.general.string { console.insert(text) } } label: {
                Label("Paste", systemImage: "doc.on.clipboard")
            }
            .disabled(console.busy)
            Button { UIPasteboard.general.string = console.transcript } label: {
                Label("Copy all output", systemImage: "doc.on.doc")
            }
            Button { console.clear() } label: { Label("Clear", systemImage: "eraser") }
            TextSizeButtons()
        } label: { BarIcon("ellipsis.circle") }
        .accessibilityLabel("Console options")
    }

    private func dropKeyboard() {
        UIApplication.shared.sendAction(#selector(UIResponder.resignFirstResponder), to: nil, from: nil, for: nil)
    }

    private func show(_ front: Front) {
        if front == .local && console.visible || front == .remote && session.visible { return }
        origin = nil
        dropKeyboard()
        if front == .local { console.show() } else { console.visible = false }
        session.visible = front == .remote && session.target != nil
    }

    private func visit(_ route: Route) {
        let front: Front? = session.visible ? .remote : console.visible ? .local : nil
        show(.home)
        origin = front
        path = [route]
    }

    private func connect(_ profile: Profile) {
        guard store.available(profile) else { visit(.edit(profile)); return }
        dropKeyboard()
        origin = nil
        path = []
        store.remember(profile)
        session.request(profile)
    }
}

@MainActor
struct HomeView: View {
    @ObservedObject var store: Store
    @Binding var path: [Route]
    @ObservedObject var session: Session
    let desk: Desk
    let connect: @MainActor (Profile) -> Void
    @State private var deleting: Profile?
    @State private var archive = false
    @State private var problem: String?

    /// A quick connection that no profile covers.
    private var recent: Profile? {
        guard let last = store.last, !store.profiles.contains(where: { $0.sameServer(as: last) }) else { return nil }
        return last
    }

    private var confirming: Binding<Bool> {
        Binding(get: { deleting != nil }, set: { if !$0 { deleting = nil } })
    }

    var body: some View {
        VStack(spacing: 0) {
            TopBar(desk, front: .home) {
                Button { path.append(.new) } label: { BarIcon("plus") }.accessibilityLabel("New connection")
            }
            list
        }
        .background(Theme.background.ignoresSafeArea())
        // The title names this page in the back button of the others.
        .navigationTitle("Profiles")
        .toolbar(.hidden, for: .navigationBar)
        .alert("Profiles", isPresented: Binding(get: { problem != nil }, set: { if !$0 { problem = nil } })) {
            Button("OK") {}
        } message: { Text(problem ?? "") }
        .alert("Delete this profile?", isPresented: confirming, presenting: deleting) { profile in
            Button("Delete", role: .destructive) { store.delete(profile) }
            Button("Cancel", role: .cancel) {}
        } message: { profile in
            Text(profile.title)
        }
    }

    private var list: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 12) {
                local
                if store.profiles.isEmpty && recent == nil {
                    welcome
                } else {
                    Text("Profiles").font(.title2.bold()).foregroundColor(Theme.light).padding(.top, 8)
                        .accessibilityAddTraits(.isHeader)
                    Text(store.profiles.isEmpty ? "Save a connection to keep it here" : "Tap to connect · Hold for options")
                        .font(.subheadline)
                        .foregroundColor(Theme.muted)
                    ForEach(store.profiles.filter { $0.archived != true }) { profile in row(profile, saved: true) }
                    if store.profiles.contains(where: { $0.archived == true }) {
                        DisclosureGroup("Archive", isExpanded: $archive) {
                            ForEach(store.profiles.filter { $0.archived == true }) { profile in row(profile, saved: true) }
                        }.padding(.vertical, 8)
                    }
                    Button { path.append(.new) } label: { Label("New connection", systemImage: "plus") }
                        .buttonStyle(WideButton(primary: store.profiles.isEmpty))
                    if let recent = recent {
                        Text("Last connection").font(.headline).foregroundColor(Theme.light).padding(.top, 12)
                        row(recent, saved: false)
                    }
                }
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 16)
        }
    }

    private var local: some View {
        Button { desk.show(.local) } label: {
            HStack(spacing: 14) {
                Image(systemName: "terminal").font(.title3).foregroundColor(Theme.accent).frame(width: 44)
                VStack(alignment: .leading, spacing: 3) {
                    Text("Local console").font(.headline).foregroundColor(Theme.light)
                    Text("On this phone · ping, dig, speedtest, yon").font(.subheadline).foregroundColor(Theme.muted)
                }
                Spacer(minLength: 0)
                Image(systemName: "chevron.right").foregroundColor(Theme.accent)
            }
            .contentShape(Rectangle())
            .card()
        }.buttonStyle(.plain)
    }

    private func open(_ profile: Profile) -> Bool { session.running && session.target?.id == profile.id }

    /// A session that matches the profile as it is now comes back to the front.
    private func tap(_ profile: Profile) {
        if session.running, session.target == profile { desk.show(.remote) } else { connect(profile) }
    }

    private var welcome: some View {
        VStack(alignment: .leading, spacing: 16) {
            Text("Connect to your first server").font(.title2.bold()).foregroundColor(Theme.light)
            Text("Add this iPhone's public key to ~/.ssh/authorized_keys on the server. Then connect.")
                .foregroundColor(Theme.muted)
            KeyPanel(store: store)
            Button("New connection") { path.append(.new) }.buttonStyle(WideButton(primary: true))
            Button("Import profiles") { path.append(.settings) }.buttonStyle(WideButton())
        }
        .card()
    }

    private func row(_ profile: Profile, saved: Bool) -> some View {
        VStack(spacing: 10) {
            HStack(spacing: 4) {
                Button { tap(profile) } label: {
                    HStack(spacing: 14) {
                        Text(profile.title.prefix(1).uppercased())
                            .font(.headline)
                            .foregroundColor(Theme.accent)
                            .frame(width: 44, height: 44)
                            .background(Theme.tint)
                            .clipShape(RoundedRectangle(cornerRadius: 13))
                        VStack(alignment: .leading, spacing: 3) {
                            Text(profile.title).font(.headline).foregroundColor(Theme.light)
                            Text(profile.address).font(.subheadline).foregroundColor(Theme.muted)
                            if !store.available(profile) { Text("Choose a key first").font(.caption).foregroundColor(Theme.warn) }
                            if open(profile) {
                                Text(session.question == nil ? "● Open session" : "● Waiting for your answer")
                                    .font(.caption).foregroundColor(session.live ? Theme.live : Theme.warn)
                            }
                        }
                        .lineLimit(1)
                        Spacer(minLength: 0)
                    }
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityLabel("Connect to \(profile.title), \(profile.address)" + (open(profile) ? ", open" : ""))
                Button { path.append(.edit(profile)) } label: {
                    Image(systemName: saved ? "pencil" : "square.and.arrow.down")
                        .foregroundColor(Theme.muted)
                        .frame(width: 44, height: 44)
                }
                .buttonStyle(.plain)
                .accessibilityLabel(saved ? "Edit \(profile.title)" : "Change or save \(profile.title)")
            }
            if saved && profile.archived != true {
                Divider()
                TunnelList(items: Binding(get: {
                    store.profiles.first(where: { $0.id == profile.id })?.tunnels ?? []
                }, set: { items in
                    guard var copy = store.profiles.first(where: { $0.id == profile.id }) else { return }
                    copy.tunnels = items
                    do { try store.save(copy) } catch { problem = error.localizedDescription }
                }), autosave: true) { item in
                    var copy = profile
                    copy.selectedTunnel = item
                    tap(copy)
                }
            }
        }
        .card()
        .contextMenu {
            Button { connect(profile) } label: { Label("Connect", systemImage: "terminal") }
            Button { path.append(.edit(profile)) } label: {
                Label(saved ? "Edit" : "Change or save", systemImage: "pencil")
            }
            if saved {
                Button(profile.archived == true ? "Restore" : "Archive") {
                    var copy = profile
                    copy.archived = profile.archived != true
                    do { try store.save(copy) } catch { problem = error.localizedDescription }
                }
                Button("Duplicate") {
                    var copy = profile
                    copy.id = UUID()
                    copy.archived = false
                    var number = 1
                    repeat {
                        let suffix = number == 1 ? " (copy)" : " (copy \(number))"
                        var name = profile.name
                        while name.utf16.count + suffix.utf16.count > 80 { name.removeLast() }
                        copy.name = name + suffix
                        number += 1
                    } while store.profiles.contains(where: { $0.name == copy.name })
                    do { try store.save(copy) } catch { problem = error.localizedDescription }
                }
                Button(role: .destructive) { deleting = profile } label: { Label("Delete", systemImage: "trash") }
            }
        }
    }
}

@MainActor
struct KeyPanel: View {
    @ObservedObject var store: Store
    @State private var copied = false

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            if let error = store.keyError {
                Text(error).foregroundColor(Theme.danger)
                Button("Try again") { store.loadKey() }.buttonStyle(WideButton())
            } else {
                Text(store.key)
                    .font(.system(.footnote, design: .monospaced))
                    .foregroundColor(Theme.light)
                    .textSelection(.enabled)
                    .padding(12)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(Theme.background)
                    .clipShape(RoundedRectangle(cornerRadius: 12))
                    .accessibilityLabel("Device public key")
                Button {
                    UIPasteboard.general.string = store.key
                    copied = true
                    Task {
                        try? await Task.sleep(nanoseconds: 1_800_000_000)
                        copied = false
                    }
                } label: {
                    Label(copied ? "Copied" : "Copy public key", systemImage: copied ? "checkmark" : "doc.on.doc")
                }
                .buttonStyle(WideButton())
                .disabled(store.key.isEmpty)
            }
        }
    }
}

@MainActor
struct EditorView: View {
    @ObservedObject var store: Store
    let original: Profile?
    let connect: @MainActor (Profile) -> Void
    @Environment(\.dismiss) private var dismiss
    @State private var name: String
    @State private var host: String
    @State private var user: String
    @State private var port: String
    @State private var identity: String
    @State private var tunnels: [SavedTunnel]
    @State private var problem: String?

    init(store: Store, original: Profile?, connect: @escaping @MainActor (Profile) -> Void) {
        self.store = store
        self.original = original
        self.connect = connect
        _name = State(initialValue: original?.name ?? "")
        _host = State(initialValue: original?.host ?? "")
        _user = State(initialValue: original?.user ?? "")
        _identity = State(initialValue: original.map { store.available($0) ? $0.keyID : "" } ?? "device_key")
        _tunnels = State(initialValue: original?.tunnels ?? [])
        _port = State(initialValue: String(original?.port ?? 444))
    }

    private var saved: Bool { store.profiles.contains { $0.id == original?.id } }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                field("Host", "Hostname or IP address", $host).keyboardType(.URL)
                field("Username", "Your account on the server", $user)
                field("Port", "444", $port).keyboardType(.numberPad)
                field("Profile name", saved ? "Name" : "Only needed to save", $name)
                Picker("Sign in with", selection: $identity) {
                    if identity.isEmpty { Text("Choose a key").tag("") }
                    Text("Device key").tag("device_key")
                    ForEach(store.identities.keys.filter { store.hasKey($0) }.sorted(), id: \.self) { id in
                        Text(store.identities[id] ?? "").tag(id)
                    }
                }.pickerStyle(.menu).card()
                TunnelList(items: $tunnels) { submit(save: false, tunnel: $0) }
                if let problem = problem {
                    Label(problem, systemImage: "exclamationmark.circle").foregroundColor(Theme.danger)
                }
                Button(saved ? "Save" : "Connect") { submit(save: saved) }.buttonStyle(WideButton(primary: true))
                Button(saved ? "Connect" : "Save profile") { submit(save: !saved) }.buttonStyle(WideButton())
            }
            .padding(16)
        }
        .scrollDismissesKeyboard(.interactively)
        .page(saved ? "Edit profile" : "New connection")
        .navigationBarTitleDisplayMode(.inline)
    }

    private func field(_ label: String, _ hint: String, _ value: Binding<String>) -> some View {
        VStack(alignment: .leading, spacing: 7) {
            Text(label).font(.subheadline.weight(.medium)).foregroundColor(Theme.muted).accessibilityHidden(true)
            TextField(label, text: value, prompt: Text(hint).foregroundColor(Theme.muted.opacity(0.7)))
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
                .foregroundColor(Theme.light)
                .padding(.horizontal, 14)
                .frame(minHeight: 50)
                .background(Theme.card)
                .clipShape(RoundedRectangle(cornerRadius: 14))
                .overlay(RoundedRectangle(cornerRadius: 14).stroke(Theme.line))
        }
    }

    private func submit(save: Bool, tunnel: SavedTunnel? = nil) {
        do {
            var profile = try Profile(id: original?.id ?? UUID(), name: name, host: host, user: user, port: port)
            profile.identity = identity
            profile.tunnels = tunnels
            profile.archived = original?.archived
            profile.selectedTunnel = tunnel
            guard store.available(profile) else { throw Failure("Choose a key first") }
            if save {
                try store.save(profile)
                dismiss()
            } else {
                connect(profile)
            }
        } catch {
            problem = error.localizedDescription
        }
    }
}

@MainActor
private struct TunnelBrowser: UIViewControllerRepresentable {
    let url: URL

    func makeUIViewController(context: Context) -> SFSafariViewController {
        SFSafariViewController(url: url)
    }

    func updateUIViewController(_ controller: SFSafariViewController, context: Context) {}
}

@MainActor
struct TerminalView: View {
    @State private var browsing = false
    @State private var wheel: CGPoint?
    @State private var password: PasswordPrompt?
    @State private var enableSudo = false
    @AppStorage("quick.sudo") private var assist = false
    @ObservedObject var session: Session
    let desk: Desk
    @AppStorage("fontSize") private var fontSize = 13.0
    @State private var passphrase = ""
    @State private var paste: String?

    private var pasting: Binding<Bool> {
        Binding(get: { paste != nil }, set: { if !$0 { paste = nil } })
    }

    var body: some View {
        VStack(spacing: 0) {
            TopBar(desk, front: .remote) { menu }
            // Reconnecting and messages from the server. Other states have the cover below.
            if session.live, session.status != "Connected" {
                Text(session.status).font(.caption).foregroundColor(Theme.warn).lineLimit(2)
                    .padding(.horizontal, 16).padding(.vertical, 6)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(Theme.card)
            }
            if session.live, let tunnel = session.target?.selectedTunnel,
               let url = URL(string: "http://127.0.0.1:\(tunnel.phone)") {
                Button("Open \(tunnel.title) on port \(tunnel.phone)") { browsing = true }
                    .padding(8)
                    .sheet(isPresented: $browsing) { TunnelBrowser(url: url) }
                    .onDisappear { browsing = false }
            }
            if let notice = session.notice {
                Text(notice)
                    .font(.footnote)
                    .foregroundColor(Theme.danger)
                    .padding(.horizontal, 16)
                    .padding(.vertical, 8)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(Theme.raised)
            }
            TerminalGrid(quick: { wheel = $0 }, session: session, fontSize: fontSize)
                .overlay {
                    if !session.live { cover }
                    else if let wheel { QuickCircle(point: wheel, choose: perform) }
                }
                .onChange(of: session.live) { if !$0 { wheel = nil; password = nil; paste = nil } }
                .sheet(item: $password, onDismiss: { session.passwordOpen = false }) { prompt in
                    PasswordSheet(prompt: prompt, session: session).presentationDetents([.medium, .large])
                }
            keys
        }
        .background(Theme.background.ignoresSafeArea())
        .alert("Turn on sudo fill?", isPresented: $enableSudo) {
            Button("Turn on") { assist = true; showPassword() }
            Button("Cancel", role: .cancel) {}
        } message: { Text("You approve each use. yon cannot verify which program is asking.") }
        .alert("Paste several lines?", isPresented: pasting, presenting: paste) { text in
            Button("Paste") { session.send(text) }
            Button("Cancel", role: .cancel) {}
        } message: { _ in
            Text("Each line may run as a command right away.")
        }
    }

    private var menu: some View {
        Menu {
            Button { desk.visit(.new) } label: { Label("New connection", systemImage: "plus") }
            if assist {
                Button { perform(.sudo) } label: { Label("Sudo password", systemImage: "key") }.disabled(!session.live)
            }
            Button { askPaste() } label: { Label("Paste", systemImage: "doc.on.clipboard") }
                .disabled(!session.live)
            Button { UIPasteboard.general.string = session.screen?.text } label: {
                Label("Copy screen", systemImage: "doc.on.doc")
            }
            TextSizeButtons()
            if !session.ended {
                Button(role: .destructive) { desk.disconnect() } label: { Label("Disconnect", systemImage: "xmark") }
            }
        } label: { BarIcon("ellipsis.circle") }
        .accessibilityLabel("Session options")
    }

    private func perform(_ action: QuickAction?) {
        wheel = nil
        guard session.live, let action else { return }
        session.notice = nil
        switch action {
        case .paste: askPaste()
        case .copy: UIPasteboard.general.string = session.screen?.text
        case .escape: session.send("\u{1b}")
        case .interrupt: session.send("\u{03}")
        case .end: session.send("\u{04}")
        case .tab: session.send("\t")
        case .keyboard: session.grid?.toggleKeyboard()
        case .sudo:
            if assist { showPassword() } else { enableSudo = true }
        }
    }

    private func showPassword() {
        guard session.live, let frame = session.prompt, let target = session.target else {
            session.notice = "Wait for a hidden password prompt on a live connection."
            return
        }
        session.passwordOpen = true
        password = PasswordPrompt(id: frame, account: target.address)
    }

    private func askPaste() {
        guard let text = UIPasteboard.general.string.map(Keys.paste), !text.isEmpty else { return }
        if text.contains("\r") { paste = text } else { session.send(text) }
    }

    /// Hides the terminal while it takes no input: a host key question, progress, or the end.
    private var cover: some View {
        ZStack {
            Theme.background.opacity(session.question == nil ? 0.8 : 1)
            ScrollView {
                VStack(alignment: .leading, spacing: 16) {
                    if session.hidden && session.question != nil {
                        Text("Unlock private key").font(.headline)
                        SecureField("Passphrase", text: $passphrase).textFieldStyle(.roundedBorder)
                        Button("Unlock") { session.unlock(passphrase); passphrase = "" }.buttonStyle(WideButton(primary: true))
                        Button("Cancel") { passphrase = ""; session.close() }.buttonStyle(WideButton())
                    } else if let question = session.question {
                        Label("Check this server", systemImage: "lock.shield")
                            .font(.title3.bold()).foregroundColor(Theme.light)
                        Text(question)
                            .font(.system(.footnote, design: .monospaced))
                            .foregroundColor(Theme.light)
                            .textSelection(.enabled)
                            .fixedSize(horizontal: false, vertical: true)
                        Text("Continue only if the fingerprint matches the one shown on the server.")
                            .font(.subheadline).foregroundColor(Theme.warn)
                        Button("Trust and connect") { session.trust(true) }.buttonStyle(WideButton(primary: true))
                        Button("Do not connect") { session.trust(false) }.buttonStyle(WideButton())
                    } else if session.ended {
                        Text("Session ended").font(.title3.bold()).foregroundColor(Theme.light)
                        Text(session.status).foregroundColor(Theme.muted).textSelection(.enabled)
                        Button("Connect again") { if let target = session.target { session.start(target) } }
                            .buttonStyle(WideButton(primary: true))
                        Button("Back to profiles") { session.close() }.buttonStyle(WideButton())
                    } else {
                        HStack(spacing: 14) {
                            ProgressView().tint(Theme.accent)
                            Text(session.status).foregroundColor(Theme.light)
                        }
                        Button("Cancel") { session.close() }.buttonStyle(WideButton())
                    }
                }
                .card()
                .padding(16)
            }
        }
    }

    private var keys: some View {
        HStack(spacing: 5) {
            TerminalKey("Esc") { session.type("\u{1b}") }
            TerminalKey("Tab") { session.type("\t") }
            TerminalKey("Ctrl", on: session.ctrl) { session.ctrl.toggle() }
            TerminalKey("Alt", on: session.alt) { session.alt.toggle() }
            TerminalKey("Left", icon: "arrow.left") { session.press(.left) }
            TerminalKey("Up", icon: "arrow.up") { session.press(.up) }
            TerminalKey("Down", icon: "arrow.down") { session.press(.down) }
            TerminalKey("Right", icon: "arrow.right") { session.press(.right) }
            TerminalKey("Show or hide keyboard", icon: "keyboard") { session.grid?.toggleKeyboard() }
        }
        .padding(6)
        .background(Theme.card)
        .disabled(!session.live)
        .opacity(session.live ? 1 : 0.4)
    }
}
