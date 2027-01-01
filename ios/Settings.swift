import SwiftUI
import UniformTypeIdentifiers

struct ProfileDocument: FileDocument {
    static var readableContentTypes: [UTType] { [.json] }
    let data: Data
    init(_ profiles: [Profile]) throws { data = try JSONEncoder().encode(profiles.map(PortableProfile.init)) }
    init(configuration: ReadConfiguration) throws {
        guard let bytes = configuration.file.regularFileContents else { throw Failure("Choose a JSON file") }
        data = bytes
    }
    func fileWrapper(configuration: WriteConfiguration) throws -> FileWrapper {
        FileWrapper(regularFileWithContents: data)
    }
}

enum Palette: String, CaseIterable {
    case midnight = "Midnight", paper = "Paper", carbon = "Carbon", sand = "Sand", wave = "Wave", forest = "Forest"
    var colors: [Int] {
        switch self {
        case .midnight: return [0x141729,0xe0e5f1,0x54dea1,0x8fbaff,0xffcd7a,0xff8181,0xbe9fff,0x76dae3]
        case .paper: return [0xe4e9ed,0x283145,0x15764b,0x305aa4,0x835900,0xaa3742,0x724695,0x14686e]
        case .carbon: return [0x101110,0xdad9cf,0xa4c34c,0x86abdb,0xecba65,0xf07968,0xc897de,0x6ac3b0]
        case .sand: return [0xfffaec,0x282721,0x677c19,0x335c94,0x8a5c1e,0xb02f36,0x874781,0x226b69]
        case .wave: return [0x20202a,0xded9c1,0x99ba72,0x8caee4,0xdfbc7d,0xed737c,0xb89bd3,0x87bbb1]
        case .forest: return [0x191e1c,0xced7cb,0x97c58a,0x93b5bc,0xdbbd85,0xdc8174,0xbda9cb,0x82c5b2]
        }
    }
    func rgb(_ value: Int) -> Int {
        switch value {
        case 0x121119, 0x232332: return colors[0]
        case 0xf1effa, 0xd4d3df: return colors[1]
        case 0x93d998, 0xb7ecab: return colors[2]
        case 0x86afff, 0xadcaff: return colors[3]
        case 0xf4cb83, 0xffdfa1: return colors[4]
        case 0xff7987, 0xff9aab: return colors[5]
        case 0xc0a1ff, 0xdbc0ff: return colors[6]
        case 0x83dbe8, 0xaceefa: return colors[7]
        default: return value
        }
    }
}

@MainActor
struct SettingsView: View {
    @ObservedObject var store: Store
    @ObservedObject var session: Session

    @State private var document: ProfileDocument?
    @State private var exporting = false
    @State private var picker: ImportKind?
    @State private var showFiles = false
    @State private var reading = false
    @State private var notice = ""
    @State private var reviewKey = ""
    @State private var review: [Profile] = []
    @State private var problem: String?
    @State private var removing: String?

    var body: some View {
        ScrollViewReader { reader in
            ScrollView {
                VStack(alignment: .leading, spacing: 16) {
                    Color.clear.frame(height: 1).id("top")
                    if reading { ProgressView("Opening file…") }
                    if !notice.isEmpty { Text(notice).foregroundColor(Theme.accent) }
                    if !review.isEmpty { pendingProfiles }
                    Text("Profiles").font(.headline)
                    VStack(spacing: 12) {
                        action("Import profiles", "square.and.arrow.down") { picker = .profiles }
                        Divider()
                        action("Export profiles", "square.and.arrow.up") {
                            do { document = try ProfileDocument(store.profiles); exporting = true }
                            catch { problem = error.localizedDescription }
                        }.disabled(store.profiles.isEmpty)
                        Text("Share names, addresses, saved tunnels and archive status. Keys and host fingerprints stay here.")
                            .font(.footnote).foregroundColor(Theme.muted)
                    }.card()
                    Button(showFiles ? "Hide local files" : "Picker stuck? Import from yon folder") { showFiles.toggle() }
                    if showFiles { LocalImports { url, kind in read(url, kind, temporary: false) } }
                    QuickSettings()
                    TerminalAppearance()
                    Text("Device key").font(.headline)
                    KeyPanel(store: store).card()
                    Text("Imported keys").font(.headline)
                    VStack(alignment: .leading, spacing: 14) {
                        ForEach(store.identities.keys.sorted(), id: \.self) { id in
                            HStack {
                                Text(store.identities[id] ?? "").font(.caption.monospaced())
                                if !store.hasKey(id) { Text("Key missing").foregroundColor(Theme.warn) }
                                Spacer()
                                Button(role: .destructive) { removing = id } label: { Image(systemName: "trash") }
                                    .disabled(session.running && session.target?.identity == id)
                            }
                        }
                        action("Import key", "key") { picker = .key }
                        Text("Copies an OpenSSH Ed25519 private key into this app. Use an encrypted key for passphrase protection.")
                            .font(.footnote).foregroundColor(Theme.muted)
                    }.card()
                }.padding(16)
            }
            .onChange(of: reading) { _ in reader.scrollTo("top", anchor: .top) }
        }
        .page("Settings")
        .disabled(reading)
        .sheet(item: $picker) { kind in
            CopyPicker { url in
                picker = nil
                if let url { read(url, kind, temporary: true) }
            }.ignoresSafeArea()
        }
        .fileExporter(isPresented: $exporting, document: document, contentType: .json, defaultFilename: "yon-profiles") {
            if case .failure(let error) = $0 { problem = error.localizedDescription }
        }
        .alert("Remove this key?", isPresented: Binding(get: { removing != nil }, set: { if !$0 { removing = nil } }),
               presenting: removing) { id in
            Button("Remove", role: .destructive) {
                do { try store.removeKey(id) } catch { problem = error.localizedDescription }
            }
            Button("Cancel", role: .cancel) {}
        } message: { _ in Text("Choose another key before using the affected profiles.") }
        .alert("Settings", isPresented: Binding(get: { problem != nil }, set: { if !$0 { problem = nil } })) {
            Button("OK") {}
        } message: { Text(problem ?? "") }
    }

    private func read(_ url: URL, _ kind: ImportKind, temporary: Bool) {
        guard !reading else { return }
        reading = true
        notice = ""
        problem = nil
        review = []
        reviewKey = ""
        Task { @MainActor in
            defer { reading = false }
            do {
                let data = try await Task.detached {
                    defer {
                        let tmp = FileManager.default.temporaryDirectory.resolvingSymlinksInPath().path
                        if temporary && url.resolvingSymlinksInPath().path.hasPrefix(tmp + "/") {
                            try? FileManager.default.removeItem(at: url)
                        }
                    }
                    return try ImportFile.read(url, limit: kind.limit)
                }.value
                if kind == .key {
                    try store.importKey(data)
                    notice = "Key imported. Choose it in a profile."
                } else {
                    let items = try PortableProfile.read(data)
                    guard items.count + store.profiles.count <= Profile.limit else { throw Failure("Up to 100 profiles") }
                    review = items
                }
            } catch is DecodingError {
                problem = "Choose a yon profiles JSON export. For a private key, use Import key."
            } catch { problem = error.localizedDescription }
        }
    }

    private var pendingProfiles: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Review profiles").font(.headline)
            Text("Existing profiles stay unchanged. Only use a shared key if all these servers are yours.").font(.footnote)
            Picker("Key for new profiles", selection: $reviewKey) {
                Text("Choose later").tag("")
                Text("Device key").tag("device_key")
                ForEach(store.identities.keys.filter { store.hasKey($0) }.sorted(), id: \.self) { id in
                    Text(store.identities[id] ?? "").tag(id)
                }
            }
            ForEach(review) { p in
                Divider()
                Text(p.title + (p.archived == true ? " (archived)" : "")).bold()
                Text(p.address).font(.subheadline)
                ForEach(p.tunnels ?? [], id: \.self) { Text($0.route).font(.caption) }
            }
            HStack {
                Button("Cancel") { review = [] }
                Spacer()
                Button("Add \(review.count) profiles") {
                    for index in review.indices { review[index].identity = reviewKey }
                    store.append(review)
                    notice = "Added \(review.count)." + (reviewKey.isEmpty ? " Choose a key in each profile." : "")
                    review = []
                }.buttonStyle(.borderedProminent)
            }
        }.card()
    }

    private func action(_ title: String, _ symbol: String, _ tap: @escaping () -> Void) -> some View {
        Button(action: tap) { Label(title, systemImage: symbol).frame(maxWidth: .infinity, minHeight: 40, alignment: .leading) }
    }

}

struct TerminalAppearance: View {
    @AppStorage("fontSize") private var size = 13.0
    @AppStorage("bold") private var bold = false
    @AppStorage("palette") private var palette = Palette.wave

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text("Appearance").font(.headline)
            VStack(spacing: 12) {
                Stepper("Text size  \(Int(size))", value: $size, in: 8...24)
                Toggle("Bold text", isOn: $bold)
                LazyVGrid(columns: [.init(.adaptive(minimum: 95))]) {
                    ForEach(Palette.allCases, id: \.self) { item in
                        Button { palette = item } label: {
                            VStack {
                                Text("$ yon").foregroundColor(Color(uiColor: UIColor(rgb: item.colors[2])))
                                    .font(.system(size: size, weight: bold ? .bold : .regular, design: .monospaced))
                                    .frame(maxWidth: .infinity, minHeight: 54)
                                    .background(Color(uiColor: UIColor(rgb: item.colors[0])))
                                    .clipShape(RoundedRectangle(cornerRadius: 10))
                                    .overlay(RoundedRectangle(cornerRadius: 10).stroke(item == palette ? Theme.accent : .clear, lineWidth: 2))
                                Text(item.rawValue).font(.caption)
                            }
                        }
                    }
                }
            }.card()
        }
    }
}

// Coordinate provider downloads off the UI thread, holding access through the last read.
private enum ImportFile {
    static func read(_ url: URL, limit: Int) throws -> Data {
        let scoped = url.startAccessingSecurityScopedResource()
        defer { if scoped { url.stopAccessingSecurityScopedResource() } }
        var error: NSError?
        var result: Result<Data, Error>?
        NSFileCoordinator().coordinate(readingItemAt: url, options: [], error: &error) { file in
            result = Result {
                let info = try file.resourceValues(forKeys: [.isRegularFileKey, .isSymbolicLinkKey])
                guard info.isRegularFile == true, info.isSymbolicLink != true else {
                    throw Failure("Choose a regular file")
                }
                let handle = try FileHandle(forReadingFrom: file)
                defer { try? handle.close() }
                var bytes = Data()
                while let part = try handle.read(upToCount: min(65536, limit + 1 - bytes.count)), !part.isEmpty {
                    bytes.append(part)
                    guard bytes.count <= limit else { throw Failure("File too large") }
                }
                guard !bytes.isEmpty else { throw Failure("Empty file") }
                return bytes
            }
        }
        if let error { throw error }
        guard let result else { throw Failure("Could not read the file. Try saving a copy in Files.") }
        return try result.get()
    }
}
