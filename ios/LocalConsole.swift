import SwiftUI

/// Built-in commands only. No shell expansion or command history on disk.
@MainActor
struct LocalConsole: View {
    @ObservedObject var store: Store
    let connect: @MainActor (Profile) -> Void
    @Environment(\.dismiss) private var dismiss
    @AppStorage("fontSize") private var size = 13.0
    @AppStorage("palette") private var palette = Palette.wave
    @State private var line = ""
    @State private var output = helpText
    @State private var work: Task<Void, Never>?
    @FocusState private var focus: Bool

    private static let helpText = """
    iPhone · built-in commands
    yon --profiles      yon "My laptop"
    dig HOST            ping HOST [TCP port]
    speedtest           12 MB via Cloudflare
    clear               exit
    """

    var body: some View {
        VStack(spacing: 0) {
            ScrollViewReader { reader in
                ScrollView {
                    Text(output).textSelection(.enabled).frame(maxWidth: .infinity, alignment: .leading).padding(14)
                    Color.clear.frame(height: 1).id("end")
                }
                .onChange(of: output) { _ in reader.scrollTo("end") }
            }
            HStack {
                Text("$").foregroundColor(Color(uiColor: UIColor(rgb: palette.colors[2])))
                TextField("Command", text: $line).textInputAutocapitalization(.never).autocorrectionDisabled()
                    .focused($focus).onSubmit(run).disabled(work != nil)
                if let work { Button("Stop") { work.cancel() } }
                else { Button(action: run) { Image(systemName: "arrow.up.circle.fill").font(.title2) }.accessibilityLabel("Run") }
            }.padding(14).background(.primary.opacity(0.06))
        }.font(.system(size: size, design: .monospaced))
        .foregroundColor(Color(uiColor: UIColor(rgb: palette.colors[1])))
        .background(Color(uiColor: UIColor(rgb: palette.colors[0])))
        .page("Local console").navigationBarTitleDisplayMode(.inline)
        .onAppear { focus = true }
        .onDisappear { work?.cancel() }
    }

    private func append(_ text: String) {
        output = String((output + "\n" + text).suffix(24000))
    }

    private func run() {
        let input = line.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !input.isEmpty, work == nil else { return }
        line = ""
        guard input.utf8.count <= 512 else { append("Command too long"); return }
        append("$ " + input)
        let words = input.split(separator: " ").map(String.init)
        switch words.first {
        case "exit": dismiss()
        case "clear": output = ""
        case "help": append(Self.helpText)
        case "yon":
            var name = input.dropFirst(3).trimmingCharacters(in: .whitespaces)
            if name == "--profiles" || name.isEmpty {
                let active = store.profiles.filter { $0.archived != true }
                append(active.isEmpty ? "No saved profiles" : active.map { $0.title + "  " + $0.address }.joined(separator: "\n"))
                return
            }
            if name.hasPrefix("--profile ") { name = String(name.dropFirst(10)) }
            if name.count > 1, let first = name.first, first == name.last, first == "\"" || first == "'" {
                name = String(name.dropFirst().dropLast())
            }
            let matches = store.profiles.filter { $0.archived != true && $0.name == name }
            if matches.count == 1 { connect(matches[0]) }
            else if matches.count > 1 { append("Rename duplicate profiles before connecting.") }
            else if let at = name.lastIndex(of: "@") {
                do { connect(try Profile(name: "", host: String(name[name.index(after: at)...]), user: String(name[..<at]), port: "444")) }
                catch { append(error.localizedDescription) }
            } else { append("Use yon PROFILE or yon USER@HOST") }
        case "dig", "ping", "speedtest":
            work = Task {
                defer { work = nil; focus = true }
                do {
                    if words == ["speedtest"] {
                        append("Cloudflare HTTPS · 10 MB down, 2 MB up")
                        try await speed()
                    } else {
                        let answer = try await Task.detached { try Self.probe(words) }.value
                        try Task.checkCancellation()
                        append(answer)
                    }
                } catch { append(Task.isCancelled ? "Stopped" : error.localizedDescription) }
            }
        default: append(Self.helpText)
        }
    }

    nonisolated static func probe(_ words: [String]) throws -> String {
        guard words.count == 2 || (words.count == 3 && words[0] == "ping"), words[0] != "speedtest" else {
            throw Failure("Use dig HOST, ping HOST [TCP port] or speedtest")
        }
        var request: [String:Any] = ["op": "probe", "host": words[1]]
        if words[0] == "ping" {
            guard let port = UInt16(words.count == 3 ? words[2] : "443"), port > 0 else { throw Failure("Invalid port") }
            request["port"] = port
        }
        let data = try JSONSerialization.data(withJSONObject: request)
        guard let raw = yon_call(String(decoding: data, as: UTF8.self)) else { throw Failure("Lookup failed") }
        let reply = try JSONDecoder().decode(Reply.self, from: Data(String(cString: raw).utf8))
        return reply.status ?? reply.error ?? "Lookup failed"
    }

    private func speed() async throws {
        let session = URLSession(configuration: .ephemeral)
        defer { session.invalidateAndCancel() }
        var down = URLRequest(url: URL(string: "https://speed.cloudflare.com/__down?bytes=10000000")!)
        down.cachePolicy = .reloadIgnoringLocalCacheData
        down.timeoutInterval = 60
        let now = ProcessInfo.processInfo.systemUptime
        let (bytes, response) = try await session.data(for: down)
        guard (response as? HTTPURLResponse)?.statusCode == 200, bytes.count == 10_000_000 else { throw Failure("Download failed") }
        append(String(format: "Download %.2f Mbps", 80 / (ProcessInfo.processInfo.systemUptime - now)))
        try Task.checkCancellation()
        var up = URLRequest(url: URL(string: "https://speed.cloudflare.com/__up")!)
        up.httpMethod = "POST"
        let start = ProcessInfo.processInfo.systemUptime
        let (_, result) = try await session.upload(for: up, from: Data(count: 2_000_000))
        guard let http = result as? HTTPURLResponse, (200...299).contains(http.statusCode) else { throw Failure("Upload failed") }
        append(String(format: "Upload %.2f Mbps", 16 / (ProcessInfo.processInfo.systemUptime - start)))
    }
}
