import SwiftUI
import Combine
import UIKit
import SafariServices
import CoreText

// MARK: - Model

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
        return try exchange(op, values)
    }

    /// For operations that do not use the session, on any thread. The library keeps one reply per thread.
    static func exchange(_ op: String, _ values: [String: Any]) throws -> Reply {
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

    @discardableResult
    func importKey(_ data: Data) throws -> String {
        let id = UUID().uuidString
        guard let text = String(data: data, encoding: .utf8),
              let fingerprint = try Bridge.call("import", ["id": id, "text": text]).key else {
            throw Failure("Expected an OpenSSH private key")
        }
        identities[id] = fingerprint
        defaults.set(identities, forKey: "identities")
        return id
    }

    func removeKey(_ id: String) throws {
        try SavedPassphrase.forget(id)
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
final class RemoteTabs: ObservableObject {
    @Published private(set) var all: [Session] = []
    @Published private(set) var current = Session()
    private var observers: [UUID: AnyCancellable] = [:]

    func open(_ profile: Profile) {
        let tab = Session()
        tab.owner = self
        observers[tab.id] = tab.objectWillChange.sink { [weak self] _ in self?.objectWillChange.send() }
        all.append(tab)
        select(tab)
        tab.start(profile)
    }

    func select(_ tab: Session) {
        guard all.contains(where: { $0 === tab }) else { return }
        current.visible = false
        current = tab
        tab.visible = true
    }

    func remove(_ tab: Session) {
        observers[tab.id] = nil
        all.removeAll { $0 === tab }
        if current === tab { current = all.last ?? Session() }
    }
}

@MainActor
final class Session: ObservableObject, Identifiable {
    @Published private(set) var target: Profile?
    @Published private(set) var status = ""
    @Published private(set) var ready = false
    @Published private(set) var ended = false
    @Published private(set) var question: String?
    /// Identifies the current passphrase question, so a late answer cannot reach another one.
    @Published private(set) var locked: UUID?
    var biometricAttempt: UUID?
    @Published var notice: String?
    @Published var hidden = false
    @Published private(set) var prompt: UInt64?
    @Published private(set) var fresh = false
    private(set) var concealed = false
    @Published var ctrl = false
    @Published var alt = false
    @Published var visible = false
    let id = UUID()
    weak var owner: RemoteTabs?

    @discardableResult
    func call(_ op: String, _ values: [String: Any] = [:]) throws -> Reply {
        var request = values
        request["tab"] = id.uuidString
        return try Bridge.call(op, request)
    }

    private(set) var screen: Screen?
    private(set) var history = Scrollback()
    weak var grid: GridView?
    /// Set by the grid's layout. The next tick sends it, so a keyboard animation costs few resizes.
    var size: GridSize?
    private var sent: GridSize?
    // The password keyboard can resize the grid and invalidate its own prompt.
    var passwordOpen = false
    private var loop: Task<Void, Never>?

    var live: Bool { ready && !ended && question == nil }
    var running: Bool { target != nil && !ended }

    func start(_ profile: Profile) {
        if running { finish() }
        target = profile
        prompt = nil
        status = "Connecting"
        ready = false
        ended = false
        question = nil
        locked = nil
        notice = nil
        ctrl = false
        alt = false
        sent = nil
        screen = nil
        history = Scrollback()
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
                try call("connect", request)
            } else if ready, !passwordOpen, sent != size {
                sent = size
                try call("resize", ["cols": size.cols, "rows": size.rows])
            }
            let reply = try call("poll")
            if let value = reply.status, value != status { status = value }
            if let value = reply.ready, value != ready { ready = value }
            if let value = reply.hidden, hidden != value { hidden = value }
            if let value = reply.fresh, value != fresh { fresh = value }
            concealed = reply.concealed == true
            if reply.prompt != prompt { prompt = reply.prompt }
            if reply.question != question {
                question = reply.question
                locked = question != nil && hidden ? UUID() : nil
            }
            if let lines = reply.history {
                history.append(lines)
                grid?.setNeedsDisplay()
            }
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
        locked = nil
        _ = try? call("close")
    }

    func close() {
        if running { finish() }
        target = nil
        screen = nil
        history = Scrollback()
        visible = false
        owner?.remove(self)
    }

    /// Checks the passphrase against the key file first, so only one that opens it is saved.
    func unlock(_ value: String, prompt: UUID, save: Bool) async throws {
        guard !value.isEmpty, locked == prompt, let key = target?.keyID else { throw CancellationError() }
        try await KeyProtection.verify(key, value)
        // The user may have cancelled or started another connection meanwhile.
        try Task.checkCancellation()
        guard locked == prompt else { throw CancellationError() }
        question = nil
        locked = nil
        do { try call("unlock", ["passphrase": value]) }
        catch { status = error.localizedDescription; finish(); return }
        guard save else { return }
        do { try await SavedPassphrase.save(key, value) }
        catch { if running, target?.keyID == key { notice = "Passphrase not saved: " + error.localizedDescription } }
    }

    func trust(_ accept: Bool) {
        guard question != nil else { return }
        question = nil
        do {
            try call("trust", ["accept": accept])
        } catch {
            status = error.localizedDescription
            finish()
        }
    }

    func send(_ text: String) {
        guard visible, live, !text.isEmpty else { return }
        grid?.follow()
        do {
            try call("input", ["text": text])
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

    func release() {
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
        pad.send = { [weak self] arrow in self?.session?.press(arrow) }
        let single = UITapGestureRecognizer(target: self, action: #selector(tapped))
        single.require(toFail: doubleTap)
        addGestureRecognizer(doubleTap)
        addGestureRecognizer(single)
        let hold = UILongPressGestureRecognizer(target: self, action: #selector(held(_:)))
        hold.minimumPressDuration = 0.5
        addGestureRecognizer(hold)
        let pan = UIPanGestureRecognizer(target: self, action: #selector(scrollHistory(_:)))
        pan.maximumNumberOfTouches = 1
        addGestureRecognizer(pan)
    }

    required init?(coder: NSCoder) { nil }

    override var accessibilityValue: String? {
        get { screen?.text }
        set {}
    }

    func show(_ screen: Screen?) {
        self.screen = screen
        if screen == nil || screen?.alternate == true { follow() }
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
        if let top = topLine, let session = session {
            let history = session.history.visible(before: screen)
            let start = history.firstIndex { $0.number >= top } ?? history.endIndex
            let count = history.endIndex - start
            for row in history[start...].prefix(screen.rows) {
                drawRuns(row.runs, context)
                context.translateBy(x: 0, y: cell.height)
            }
            if count >= screen.rows { return }
        }
        drawRuns(screen.runs, context)
        if screen.cursor && topLine == nil {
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

    private func drawRuns(_ runs: [Run], _ context: CGContext) {
        for run in runs where run.bg != Theme.backgroundRGB {
            context.setFillColor(UIColor(rgb: palette.rgb(run.bg)).cgColor)
            context.fill(box(run.x, run.y, run.width))
        }
        for run in runs {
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
    }

    // Keep the same line at the top when more output arrives or the keyboard moves.
    private var topLine: UInt64?
    func follow() {
        topLine = nil
        setNeedsDisplay()
    }

    @objc private func scrollHistory(_ pan: UIPanGestureRecognizer) {
        guard let session = session, let screen = screen, !screen.alternate else { return }
        let rows = session.history.visible(before: screen)
        let distance = pan.translation(in: self).y
        let delta = Int(distance / cell.height)
        guard delta != 0 else { return }
        let start = topLine.flatMap { top in rows.firstIndex { $0.number >= top } } ?? rows.endIndex
        let next = min(rows.endIndex, max(rows.startIndex, start - delta))
        topLine = next == rows.endIndex ? nil : rows[next].number
        pan.setTranslation(CGPoint(x: 0, y: distance - CGFloat(delta) * cell.height), in: self)
        setNeedsDisplay()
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
        if topLine != nil { follow(); return }
        if live { quick?(tap.location(in: self)) }
    }

    @objc private func tapped() {
        if topLine != nil { follow(); return }
        if live, !isFirstResponder { _ = becomeFirstResponder() }
    }

    @objc private func held(_ gesture: UILongPressGestureRecognizer) {
        let point = gesture.location(in: self)
        switch gesture.state {
        case .began where live && topLine == nil:
            // Shown away from the finger. The joystick itself is anchored where the hold began.
            let col = Int((point.x - inset) / cell.width), row = Int((point.y - inset) / cell.height)
            if let run = screen?.runs.first(where: { $0.y == row && col >= $0.x && col < $0.x + $0.width }),
               let piece = run.pieces.first(where: { col >= $0.x && col < $0.x + $0.width }) {
                let index = col - piece.x
                if piece.width == piece.text.count {
                    guard piece.text.dropFirst(index).first?.isWhitespace == true else { return }
                } else if !piece.text.allSatisfy({ $0.isWhitespace }) { return }
            }
            pad.frame.origin = CGPoint(x: max(0, bounds.width - 98), y: 14)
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
    private var pull: CGFloat = 0

    init() {
        super.init(frame: CGRect(x: 0, y: 0, width: 76, height: 76))
        isHidden = true
        isUserInteractionEnabled = false
        isOpaque = false
        backgroundColor = .clear
    }

    override func draw(_ rect: CGRect) {
        guard let c = UIGraphicsGetCurrentContext() else { return }
        let frame = UIBezierPath(roundedRect: bounds.insetBy(dx: 1, dy: 1), cornerRadius: 13)
        UIColor(rgb: 0x2b2d35).withAlphaComponent(240.0 / 255).setFill()
        frame.fill()
        UIColor(rgb: 0x686972).setStroke()
        frame.stroke()
        c.setLineCap(.round)
        c.setLineWidth(2.6)
        c.translateBy(x: 38, y: 38)
        for arrow in [Arrow.right, .down, .left, .up] {
            let active = direction == arrow
            UIColor(rgb: 0x989ba3).setStroke()
            c.strokeLineSegments(between: [CGPoint(x: 13, y: 0), CGPoint(x: 27, y: 0)])
            if active {
                UIColor(rgb: 0x72bcff).setStroke()
                c.strokeLineSegments(between: [CGPoint(x: 13, y: 0), CGPoint(x: 13 + 14 * pull, y: 0)])
                UIColor.white.setStroke()
            }
            c.strokeLineSegments(between: [CGPoint(x: 22, y: -5), CGPoint(x: 27, y: 0),
                                           CGPoint(x: 22, y: 5), CGPoint(x: 27, y: 0)])
            c.rotate(by: .pi / 2)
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
        let ms = max(42, 185 - Int(distance * 1.6))
        delay = Double(ms) / 1000
        pull = CGFloat(185 - ms) / 143
        setNeedsDisplay()
        if next != direction { turn(next) }
    }

    private func turn(_ next: Arrow?) {
        direction = next
        loop?.cancel()
        loop = nil
        setNeedsDisplay()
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
        UIFont(name: bold ? "HackNFM-Bold" : "HackNFM-Regular", size: size)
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
    let tabs: RemoteTabs
    var session: Session { tabs.current }
    let select: @MainActor (Session) -> Void
    let console: Console
    let show: @MainActor (Front) -> Void
    /// Opens a page. Going back from it returns to the terminal that was in front.
    let visit: @MainActor (Route) -> Void
    /// Closes the remote session, after a question while it runs.
    let disconnect: @MainActor (Session) -> Void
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
                    ForEach(desk.tabs.all) { tab in
                        if let target = tab.target {
                            chip((tab.ended ? "Ended · " : "") + target.title, .remote, state: tab.status,
                                 tab.ended ? Theme.muted : tab.live ? Theme.live : Theme.warn, tab: tab) { desk.disconnect(tab) }
                        }
                    }
                }
            }
            .onAppear { reader.scrollTo(front == .local ? "local" : session.id.uuidString) }
            .onChange(of: session.id) { id in reader.scrollTo(id.uuidString) }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func chip(_ title: String, _ id: Front, state: String, _ dot: Color, tab: Session? = nil,
                      close: @escaping @MainActor () -> Void) -> some View {
        let on = front == id && (tab == nil || tab === session)
        return HStack(spacing: 0) {
            Button { if let tab { desk.select(tab) } else { desk.show(id) } } label: {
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
        .id(tab?.id.uuidString ?? "local")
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
    static let started = ContinuousClock.now
    init() { _ = Self.started }
    @StateObject private var store = Store()
    @StateObject private var tabs = RemoteTabs()
    @StateObject private var console = Console()

    var body: some Scene {
        WindowGroup {
            RootView(store: store, tabs: tabs, console: console)
                .preferredColorScheme(.dark)
                .tint(Theme.accent)
        }
    }
}

enum Route: Hashable {
    case new, edit(Profile), settings, importProfiles, guide(GuideStep)
}

@MainActor
struct RootView: View {
    @ObservedObject var store: Store
    @ObservedObject var tabs: RemoteTabs
    private var session: Session { tabs.current }
    @ObservedObject var console: Console
    @State private var path: [Route] = FirstLaunch.pending ? [.guide(.welcome)] : []
    /// The terminal to return to after the open page.
    @State private var origin: Front?
    @State private var closing: Session?
    @State private var full = false

    private var desk: Desk {
        Desk(tabs: tabs, select: { tab in
            dropKeyboard()
            console.visible = false
            tabs.select(tab)
        }, console: console, show: show, visit: visit) { tab in
            if tab.running { closing = tab } else { tab.close() }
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
            .onChange(of: path) { pages in
                if !pages.contains(where: { if case .guide = $0 { return true } else { return false } }) { FirstLaunch.finish() }
                if pages.isEmpty, let front = origin { show(front) }
            }
            .alert("Eight remote tabs open", isPresented: $full) {
                Button("OK", role: .cancel) {}
            } message: { Text("Close a tab before connecting to another machine.") }
            .alert("Disconnect?", isPresented: Binding(get: { closing != nil }, set: { if !$0 { closing = nil } }), presenting: closing) { tab in
                Button("Disconnect", role: .destructive) { tab.close() }
                Button("Cancel", role: .cancel) {}
            } message: { tab in
                Text("This ends the session with \(tab.target?.title ?? "the server").")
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
                        case .settings, .importProfiles: SettingsView(store: store, tabs: tabs, openProfiles: route == .importProfiles)
                        case .guide(let step):
                            Onboarding(store: store, step: step, path: $path) { path = []; show(.local) }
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
                TerminalView(session: session, desk: desk).id(session.id)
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
        guard tabs.all.count < 8 else { full = true; return }
        store.remember(profile)
        console.visible = false
        tabs.open(profile)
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
                    Text("Local shell").font(.headline).foregroundColor(Theme.light)
                    Text("On this phone · ping, dig, speedtest, yon").font(.subheadline).foregroundColor(Theme.muted)
                }
                Spacer(minLength: 0)
                Image(systemName: "chevron.right").foregroundColor(Theme.accent)
            }
            .contentShape(Rectangle())
            .card()
        }.buttonStyle(.plain)
    }

    private func opened(_ profile: Profile) -> Session? { desk.tabs.all.first { $0.running && $0.target?.id == profile.id } }

    /// A session that matches the profile as it is now comes back to the front.
    private func tap(_ profile: Profile) {
        if let tab = desk.tabs.all.first(where: { $0.running && $0.target == profile }) { desk.select(tab) } else { connect(profile) }
    }

    private var welcome: some View {
        VStack(alignment: .leading, spacing: 16) {
            Text("Connect to your first server").font(.title2.bold()).foregroundColor(Theme.light)
            Text("Add this iPhone's public key to ~/.ssh/authorized_keys on the server. Then connect.")
                .foregroundColor(Theme.muted)
            KeyPanel(store: store)
            Button("New connection") { path.append(.new) }.buttonStyle(WideButton(primary: true))
            Button("Import profiles") { path.append(.importProfiles) }.buttonStyle(WideButton())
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
                            if let session = opened(profile) {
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
                .accessibilityLabel("Connect to \(profile.title), \(profile.address)" + (opened(profile) != nil ? ", open" : ""))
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
                ImportKeyButton(store: store) { id in
                    identity = id
                    problem = nil
                }.card()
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
    @State private var outputVisible = false
    @State private var browsing = false
    @State private var wheel: CGPoint?
    @State private var password: PasswordPrompt?
    @State private var enableSudo = false
    @AppStorage("quick.sudo") private var assist = false
    @ObservedObject var session: Session
    let desk: Desk
    @AppStorage("fontSize") private var fontSize = 13.0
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
                    if !session.live && !(session.ended && outputVisible) { cover }
                    else if let wheel { QuickCircle(point: wheel, choose: perform) }
                }
                .onChange(of: session.live) { if !$0 { wheel = nil; password = nil; paste = nil } }
                .sheet(item: $password, onDismiss: {
                    session.passwordOpen = false
                    _ = try? session.call("watchsecret", ["active": false])
                }) { prompt in
                    PasswordSheet(prompt: prompt, session: session).presentationDetents([.medium, .large])
                }
            if session.ended {
                if outputVisible {
                    Button("Show session options") { outputVisible = false }
                        .frame(maxWidth: .infinity, minHeight: 44).background(Theme.card)
                }
            } else { keys }
        }
        .background(Theme.background.ignoresSafeArea())
        .onChange(of: session.ended) { _ in outputVisible = false }
        .alert("Turn on Secret?", isPresented: $enableSudo) {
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
                Button { perform(.sudo) } label: { Label("Secret", systemImage: "key") }.disabled(!session.live)
            }
            Button { askPaste() } label: { Label("Paste", systemImage: "doc.on.clipboard") }
                .disabled(!session.live)
            Button { UIPasteboard.general.string = session.screen?.text } label: {
                Label("Copy screen", systemImage: "doc.on.doc")
            }
            TextSizeButtons()
            if !session.ended {
                Button(role: .destructive) { desk.disconnect(session) } label: { Label("Disconnect", systemImage: "xmark") }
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
        session.grid?.follow()
        guard session.live, let frame = session.prompt, let target = session.target else {
            session.notice = "Wait for the connected terminal to finish updating."
            return
        }
        session.passwordOpen = true
        _ = try? session.call("watchsecret", ["active": true])
        password = PasswordPrompt(id: frame, account: target.address, concealed: session.concealed)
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
                    if let prompt = session.locked, let key = session.target?.keyID {
                        UnlockCard(session: session, prompt: prompt, key: key).id(prompt)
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
                        if session.screen != nil {
                            Button("Show terminal output") { outputVisible = true }
                                .frame(maxWidth: .infinity, minHeight: 48)
                                .overlay(RoundedRectangle(cornerRadius: 16).stroke(Theme.line))
                        }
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
        TerminalDeck(session: session, paste: askPaste, sudo: { perform(.sudo) })
            .disabled(!session.live)
            .opacity(session.live ? 1 : 0.4)
    }
}
