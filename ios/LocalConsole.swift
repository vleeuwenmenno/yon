import SwiftUI
import UIKit

/// The line being typed and the lines before it. Positions count UTF-16 units, like UITextView.
/// History lives in memory only.
struct LineEditor: Equatable {
    enum Edit {
        case left, right, start, end, previous, next, clearBefore, clearAfter, clearWord
    }

    static let limit = 512
    private(set) var text = ""
    private(set) var cursor = 0
    private var history: [String] = []
    private var recalled: Int?
    private var draft = ""

    mutating func set(_ value: String, cursor at: Int) {
        text = value
        cursor = min(max(0, at), value.utf16.count)
    }

    /// False when the line would become too long.
    func fits(_ value: String, in range: NSRange) -> Bool {
        (text as NSString).replacingCharacters(in: range, with: value).utf8.count <= LineEditor.limit
    }

    mutating func replace(_ range: NSRange, with value: String) {
        guard fits(value, in: range) else { return }
        set((text as NSString).replacingCharacters(in: range, with: value), cursor: range.location + value.utf16.count)
    }

    mutating func apply(_ edit: Edit) {
        let line = text as NSString
        switch edit {
        case .left: if cursor > 0 { cursor = line.rangeOfComposedCharacterSequence(at: cursor - 1).location }
        case .right: if cursor < line.length { cursor = NSMaxRange(line.rangeOfComposedCharacterSequence(at: cursor)) }
        case .start: cursor = 0
        case .end: cursor = line.length
        case .clearBefore: set(line.substring(from: cursor), cursor: 0)
        case .clearAfter: set(line.substring(to: cursor), cursor: cursor)
        case .clearWord:
            var from = cursor
            while from > 0, line.character(at: from - 1) == 32 { from -= 1 }
            while from > 0, line.character(at: from - 1) != 32 { from -= 1 }
            replace(NSRange(location: from, length: cursor - from), with: "")
        case .previous:
            let index = (recalled ?? history.count) - 1
            guard index >= 0 else { return }
            if recalled == nil { draft = text }
            recall(index)
        case .next:
            guard let index = recalled else { return }
            recall(index + 1)
        }
    }

    private mutating func recall(_ index: Int) {
        recalled = index < history.count ? index : nil
        let line = recalled.map { history[$0] } ?? draft
        set(line, cursor: line.utf16.count)
    }

    /// Takes the line and starts an empty one.
    mutating func submit() -> String {
        let line = text.trimmingCharacters(in: .whitespacesAndNewlines)
        if !line.isEmpty, history.last != line { history = (history + [line]).suffix(100) }
        reset()
        return line
    }

    mutating func reset() {
        set("", cursor: 0)
        recalled = nil
        draft = ""
    }
}

/// Built-in commands only. No shell expansion. It outlives its view, so minimizing keeps output and running commands.
@MainActor
final class Console: ObservableObject {
    enum Ink { case plain, title, input, problem }

    static let prompt = "phone ❯ "
    private static var help: String {
        (try? Bridge.call("console", ["action":"welcome"]).status) ?? "Type help for commands."
    }

    private static var device: String {
        let info = ProcessInfo.processInfo
        let phone = UIDevice.current
        let disk = try? FileManager.default.attributesOfFileSystem(forPath: NSHomeDirectory())
        let free = (disk?[.systemFreeSize] as? NSNumber)?.int64Value ?? 0
        return """
          OS         iOS \(phone.systemVersion)
          Device     \(phone.model)
          CPU        arm64 · \(info.activeProcessorCount) cores
          Memory     \(info.physicalMemory >> 20) MiB
          Storage    \(free >> 30) GiB free
          App uptime \(YonApp.started.duration(to: .now).components.seconds / 60) min
        """
    }

    func complete() {
        guard !busy else { return }
        let names = store?.profiles.filter { $0.archived != true }.map(\.name) ?? []
        guard let choices = try? Bridge.call("console", ["action":"complete", "line":line.text, "names":names]).choices else { return }
        if choices.count == 1, let choice = choices.first, choice.utf8.count <= LineEditor.limit {
            line.set(choice, cursor: choice.utf16.count)
        } else if !choices.isEmpty {
            print(choices.joined(separator: "  "), .title)
        }
        view?.refresh(follow: true)
    }

    @Published private(set) var open = false
    @Published private(set) var busy = false
    @Published var visible = false
    private(set) var output: [(text: String, ink: Ink)] = []
    private(set) var dashboard: String?
    var line = LineEditor()
    weak var view: ConsoleText?
    weak var store: Store?
    var connect: @MainActor (Profile) -> Void = { _ in }
    private var work: Task<Void, Never>?
    /// A stopped command may still answer. Its number no longer matches then.
    private var job = 0

    var transcript: String { output.map { $0.text }.joined(separator: "\n") }

    func show() {
        if !open {
            output = [("Local shell", .title), (Console.help + "\n", .plain)]
            line = LineEditor()
            open = true
        }
        visible = true
    }

    func close() {
        stop()
        open = false
        visible = false
        output = []
        line = LineEditor()
    }

    private func stop() {
        dashboard = nil
        job += 1
        work?.cancel()
        work = nil
        if busy { _ = try? Bridge.call("console", ["action":"cancel"]); busy = false }
    }

    func edit(_ edit: LineEditor.Edit) {
        guard !busy else { return }
        line.apply(edit)
        view?.refresh(follow: true)
    }

    /// Inserts at the cursor without running anything, also for text with several lines.
    func insert(_ text: String) {
        guard !busy else { return }
        line.replace(NSRange(location: line.cursor, length: 0), with: Console.clean(text))
        view?.refresh(follow: true)
    }

    static func clean(_ text: String) -> String {
        Keys.paste(text.trimmingCharacters(in: .newlines))
            .replacingOccurrences(of: "\r", with: " ").replacingOccurrences(of: "\t", with: " ")
    }

    func interrupt() {
        if busy {
            stop()
            print("^C")
        } else {
            print(Console.prompt + line.text + "^C", .input)
            line.reset()
        }
        view?.refresh(follow: true)
    }

    func clear() {
        output = []
        view?.refresh(follow: true)
    }

    private func print(_ text: String, _ ink: Ink = .plain) {
        output.append((text, ink))
        if text.utf16.count > 40_000 { output[output.count-1].text = String(text.suffix(40_000)) }
        var size = output.reduce(0) { $0 + $1.text.utf16.count + 1 }
        while size > 40_000, output.count > 1 { size -= output.removeFirst().text.utf16.count + 1 }
        view?.refresh(follow: false)
    }

    func run() {
        guard !busy else { return }
        print(Console.prompt + line.text, .input)
        let input = line.submit()
        perform(input)
        view?.refresh(follow: true)
    }

    private func perform(_ input: String) {
        let words = input.split(separator: " ").map(String.init)
        switch words.first {
        case nil: break
        case "exit": close()
        case "clear": clear()
        case "yon":
            do {
                if let name = try Bridge.call("console", ["action":"destination", "line":input]).status { yon(name) }
            } catch { print(error.localizedDescription, .problem) }
        default: start(input)
        }
    }

    private func yon(_ name: String) {
        let profiles = (store?.profiles ?? []).filter { $0.archived != true }
        if name == "--profiles" {
            print(profiles.isEmpty ? "No saved profiles" : profiles.map { $0.title + "  " + $0.address }.joined(separator: "\n"))
            return
        }
        let matches = profiles.filter { $0.name == name }
        if matches.count == 1 {
            launch(matches[0])
        } else if matches.count > 1 {
            print("Rename duplicate profiles before connecting.", .problem)
        } else if let at = name.lastIndex(of: "@") {
            do {
                launch(try Profile(name: "", host: String(name[name.index(after: at)...]), user: String(name[..<at]), port: "444"))
            } catch { print(error.localizedDescription, .problem) }
        } else {
            print("Use yon PROFILE or yon USER@HOST", .problem)
        }
    }

    private func launch(_ profile: Profile) {
        print("Opening \(profile.title) in its own tab")
        connect(profile)
    }

    private func start(_ input: String) {
        job += 1
        let id = job
        busy = true
        work = Task { [weak self] in
            guard !Task.isCancelled, self?.job == id else { return }
            var problem: String?
            do {
                try Bridge.call("console", ["action":"start", "line":input, "device":Console.device])
                var continued = false
                while !Task.isCancelled {
                    guard let self = self, self.job == id else { return }
                    let reply = try Bridge.call("console", ["action":"poll"])
                    if let frame = reply.dashboard, reply.ended != true {
                        self.dashboard = frame
                        self.view?.refresh(follow: false)
                    }
                    if let text = reply.status, !text.isEmpty {
                        self.dashboard = nil
                        let prefix = continued && !self.output.isEmpty ? self.output.removeLast().text : ""
                        continued = !text.hasSuffix("\n")
                        self.print(prefix + String(text.dropLast(continued ? 0 : 1)))
                    }
                    if reply.ended == true { break }
                    try await Task.sleep(nanoseconds: 32_000_000)
                }
            } catch { problem = error.localizedDescription }
            guard let self = self, self.job == id else { return }
            self.dashboard = nil
            self.work = nil
            self.busy = false
            if let problem = problem { self.print(problem, .problem) } else { self.view?.refresh(follow: false) }
        }
    }

}

/// Output and prompt in one text view. Only the text after the prompt can change.
final class ConsoleText: UITextView {
    private weak var console: Console?
    private let ink = NSTextStorage()
    private var palette: Palette?
    private var size: CGFloat = 0
    private var heavy = false
    private var mono = UIFont.monospacedSystemFont(ofSize: 13, weight: .regular)
    private var laidOut = CGSize.zero
    /// Keeps the newest line in sight until the user scrolls up.
    fileprivate var following = true
    fileprivate private(set) var refreshing = false
    /// Where the typed line begins.
    fileprivate private(set) var start = 0

    init(console: Console) {
        self.console = console
        // An explicit layout manager selects TextKit 1, which scrolls to the end reliably.
        let manager = NSLayoutManager(), container = NSTextContainer(size: .zero)
        container.widthTracksTextView = true
        container.lineFragmentPadding = 0
        manager.addTextContainer(container)
        ink.addLayoutManager(manager)
        super.init(frame: .zero, textContainer: container)
        textContainerInset = UIEdgeInsets(top: 6, left: 6, bottom: 6, right: 6)
        autocorrectionType = .no
        autocapitalizationType = .none
        spellCheckingType = .no
        smartQuotesType = .no
        smartDashesType = .no
        smartInsertDeleteType = .no
        if #available(iOS 17.0, *) { inlinePredictionType = .no }
        keyboardAppearance = .dark
        alwaysBounceVertical = true
        tintColor = UIColor(rgb: Theme.accentRGB)
        accessibilityLabel = "Local console"
    }

    required init?(coder: NSCoder) { nil }

    /// Undo would bring back text from before a command ran.
    override var undoManager: UndoManager? { nil }

    func style(_ palette: Palette, size: CGFloat, heavy: Bool) {
        guard palette != self.palette || size != self.size || heavy != self.heavy else { return }
        self.palette = palette
        self.size = size
        self.heavy = heavy
        mono = Theme.mono(size, bold: heavy)
        backgroundColor = UIColor(rgb: palette.colors[0])
        refresh(follow: false)
    }

    private func attributes(_ ink: Console.Ink) -> [NSAttributedString.Key: Any] {
        let colors = (palette ?? .wave).colors, paragraph = NSMutableParagraphStyle()
        paragraph.lineBreakMode = .byCharWrapping
        let color: Int
        switch ink {
        case .plain, .input: color = colors[1]
        case .title: color = colors[6]
        case .problem: color = colors[5]
        }
        return [.font: ink == .title ? Theme.mono(size, bold: true) : mono, .ligature: 0,
                .foregroundColor: UIColor(rgb: color), .paragraphStyle: paragraph]
    }

    func refresh(follow: Bool) {
        guard let console = console, console.open, size > 0 else { return }
        if follow { following = true }
        let all = NSMutableAttributedString()
        if let frame = console.dashboard {
            for (index, line) in frame.components(separatedBy: "\n").enumerated() {
                let emphasis = index == 0 || line.contains("Mbps") || line.hasPrefix("━")
                all.append(NSAttributedString(string: line + "\n", attributes: attributes(emphasis ? .title : .plain)))
            }
        } else {
            for part in console.output {
                let from = all.length
                all.append(NSAttributedString(string: part.text + "\n", attributes: attributes(part.ink)))
                if part.ink == .input { color(all, from) }
            }
        }
        if !console.busy {
            let from = all.length
            all.append(NSAttributedString(string: Console.prompt, attributes: attributes(.plain)))
            color(all, from)
        }
        start = all.length
        if !console.busy { all.append(NSAttributedString(string: console.line.text, attributes: attributes(.plain))) }
        let selection = selectedRange, offset = contentOffset
        // Output that arrives while text is selected or scrolled back leaves both alone.
        let stay = !follow && (selection.length > 0 || !following) && NSMaxRange(selection) <= all.length
        refreshing = true
        attributedText = all
        typingAttributes = attributes(.plain)
        selectedRange = stay ? selection : NSRange(location: console.busy ? start : start + console.line.cursor, length: 0)
        refreshing = false
        layoutIfNeeded()
        if stay { setContentOffset(offset, animated: false) } else { scrollToEnd() }
    }

    private func color(_ text: NSMutableAttributedString, _ from: Int) {
        text.addAttribute(.foregroundColor, value: UIColor(rgb: (palette ?? .wave).colors[2]),
                          range: NSRange(location: from, length: Console.prompt.utf16.count))
    }

    private var end: CGFloat {
        max(-adjustedContentInset.top, contentSize.height + adjustedContentInset.bottom - bounds.height)
    }

    fileprivate var atEnd: Bool { contentOffset.y >= end - 8 }

    private func scrollToEnd() {
        layoutManager.ensureLayout(for: textContainer)
        setContentOffset(CGPoint(x: 0, y: end), animated: false)
    }

    /// The keyboard and rotation change the height.
    override func layoutSubviews() {
        super.layoutSubviews()
        guard bounds.size != laidOut else { return }
        laidOut = bounds.size
        if following { scrollToEnd() }
    }

    /// A block at the end of the line, a bar between characters.
    override func caretRect(for position: UITextPosition) -> CGRect {
        var rect = super.caretRect(for: position)
        if compare(position, to: endOfDocument) == .orderedSame {
            rect.size.width = ("0" as NSString).size(withAttributes: [.font: mono]).width
        }
        return rect
    }

    override func didMoveToWindow() {
        super.didMoveToWindow()
        guard window != nil else { return }
        DispatchQueue.main.async { [weak self] in
            guard let self = self, self.window != nil, self.console?.visible == true else { return }
            _ = self.becomeFirstResponder()
        }
    }

    func toggleKeyboard() {
        _ = isFirstResponder ? resignFirstResponder() : becomeFirstResponder()
    }

    // MARK: Hardware keyboard

    private static let edits: [String: LineEditor.Edit] = [
        "a": .start, "e": .end, "b": .left, "f": .right, "p": .previous, "n": .next,
        "u": .clearBefore, "k": .clearAfter, "w": .clearWord,
    ]

    private lazy var commands: [UIKeyCommand] = {
        let plain = [UIKeyCommand.inputUpArrow, UIKeyCommand.inputDownArrow, "\t"].map { ($0, UIKeyModifierFlags()) }
        let control = (Array(ConsoleText.edits.keys) + ["c", "d", "l"]).map { ($0, UIKeyModifierFlags.control) }
        return (plain + control).map { input, flags in
            let command = UIKeyCommand(input: input, modifierFlags: flags, action: #selector(hardwareKey(_:)))
            command.wantsPriorityOverSystemBehavior = true
            return command
        }
    }()

    /// A composing keyboard needs the arrows for its own list.
    override var keyCommands: [UIKeyCommand]? { markedTextRange == nil ? commands : super.keyCommands }

    @objc private func hardwareKey(_ command: UIKeyCommand) {
        guard let console = console, let input = command.input else { return }
        switch input {
        case "\t": console.complete()
        case UIKeyCommand.inputUpArrow: console.edit(.previous)
        case UIKeyCommand.inputDownArrow: console.edit(.next)
        case "c": console.interrupt()
        case "l": console.clear()
        case "d": if !console.busy, console.line.text.isEmpty { console.close() }
        default: if let edit = ConsoleText.edits[input] { console.edit(edit) }
        }
    }
}

private struct ConsoleArea: UIViewRepresentable {
    let console: Console
    @AppStorage("fontSize") private var size = 13.0
    @AppStorage("palette") private var palette = Palette.wave
    @AppStorage("bold") private var heavy = false

    func makeCoordinator() -> Coordinator { Coordinator(console) }

    func makeUIView(context: Context) -> ConsoleText {
        let view = ConsoleText(console: console)
        view.delegate = context.coordinator
        console.view = view
        return view
    }

    func updateUIView(_ view: ConsoleText, context: Context) {
        view.style(palette, size: CGFloat(size), heavy: heavy)
    }

    /// Separate from the view: a text view that is its own delegate can recurse without end.
    @MainActor
    final class Coordinator: NSObject, UITextViewDelegate {
        private let console: Console
        init(_ console: Console) { self.console = console }

        func textView(_ view: UITextView, shouldChangeTextIn range: NSRange, replacementText text: String) -> Bool {
            guard let view = view as? ConsoleText, !console.busy else { return false }
            if text == "\n" {
                console.run()
                return false
            }
            guard range.location >= view.start else {
                // Typing over old output goes to the prompt instead.
                if !text.isEmpty { console.insert(text) }
                return false
            }
            let local = NSRange(location: range.location - view.start, length: range.length), clean = Console.clean(text)
            guard clean == text else {
                console.line.replace(local, with: clean)
                view.refresh(follow: true)
                return false
            }
            return console.line.fits(text, in: local)
        }

        func textViewDidChange(_ view: UITextView) { sync(view) }

        func textViewDidChangeSelection(_ view: UITextView) {
            // While typing this comes before the change itself, when the saved line is still the old one.
            guard let view = view as? ConsoleText, view.textStorage.length == view.start + console.line.text.utf16.count
            else { return }
            sync(view)
        }

        private func sync(_ view: UITextView) {
            guard let view = view as? ConsoleText, !view.refreshing, !console.busy,
                  view.textStorage.length >= view.start else { return }
            let at = view.selectedRange.location
            console.line.set((view.textStorage.string as NSString).substring(from: view.start),
                             cursor: at >= view.start ? at - view.start : console.line.cursor)
        }

        func scrollViewDidScroll(_ scroll: UIScrollView) {
            guard let view = scroll as? ConsoleText, view.isDragging || view.isDecelerating else { return }
            view.following = view.atEnd
        }
    }
}

@MainActor
struct LocalConsole<Bar: View>: View {
    @ObservedObject var console: Console
    let bar: Bar
    @AppStorage("quick.enabled") private var shortcuts = true
    @State private var wheel: CGPoint?

    private func perform(_ action: QuickAction?) {
        wheel = nil
        guard let action else { return }
        switch action {
        case .paste: if let value = UIPasteboard.general.string { console.insert(value) }
        case .copy: UIPasteboard.general.string = console.transcript
        case .keyboard: console.view?.toggleKeyboard()
        case .interrupt: console.interrupt()
        case .escape: console.view?.resignFirstResponder()
        case .end: if !console.busy && console.line.text.isEmpty { console.close() }
        case .tab: console.complete()
        case .sudo: break
        }
    }

    var body: some View {
        VStack(spacing: 0) {
            bar
            ConsoleArea(console: console)
                .simultaneousGesture(SpatialTapGesture(count: 2).onEnded { tap in
                    if shortcuts { wheel = tap.location }
                })
                .overlay {
                    if let wheel { QuickCircle(point: wheel, local: true, choose: perform) }
                }
            HStack(spacing: 5) {
                TerminalKey("^C", label: "Stop or clear the line") { console.interrupt() }
                Group {
                    TerminalKey("Tab", label: "Complete command or profile") { console.complete() }
                    TerminalKey("Home") { console.edit(.start) }
                    TerminalKey("End") { console.edit(.end) }
                    TerminalKey("Left", icon: "arrow.left") { console.edit(.left) }
                    TerminalKey("Previous command", icon: "arrow.up") { console.edit(.previous) }
                    TerminalKey("Next command", icon: "arrow.down") { console.edit(.next) }
                    TerminalKey("Right", icon: "arrow.right") { console.edit(.right) }
                }
                .disabled(console.busy)
                .opacity(console.busy ? 0.4 : 1)
                TerminalKey("Show or hide keyboard", icon: "keyboard") { console.view?.toggleKeyboard() }
            }
            .padding(6)
            .background(Theme.card)
        }
        .background(Theme.background.ignoresSafeArea())
    }
}
