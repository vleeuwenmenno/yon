import SwiftUI
import UniformTypeIdentifiers

enum ImportKind: String, Identifiable {
    case profiles, key
    var id: String { rawValue }
    var limit: Int { self == .key ? 65536 : 2 * 1024 * 1024 }
}

// A copy works with providers that cannot grant in-place access to a sideloaded app.
struct CopyPicker: UIViewControllerRepresentable {
    let finish: (URL?) -> Void

    final class Coordinator: NSObject, UIDocumentPickerDelegate {
        let finish: (URL?) -> Void
        init(_ finish: @escaping (URL?) -> Void) { self.finish = finish }
        func documentPicker(_ controller: UIDocumentPickerViewController, didPickDocumentsAt urls: [URL]) {
            finish(urls.first)
        }
        func documentPickerWasCancelled(_ controller: UIDocumentPickerViewController) { finish(nil) }
    }

    func makeCoordinator() -> Coordinator { Coordinator(finish) }
    func makeUIViewController(context: Context) -> UIDocumentPickerViewController {
        let picker = UIDocumentPickerViewController(forOpeningContentTypes: [.data], asCopy: true)
        picker.allowsMultipleSelection = false
        picker.delegate = context.coordinator
        return picker
    }
    func updateUIViewController(_ picker: UIDocumentPickerViewController, context: Context) {}
}

// Independent of the system picker. Only Documents is visible in Files.
// Imported identities, host trust and session state stay outside Documents.
struct LocalImports: View {
    let use: (URL, ImportKind) -> Void
    @State private var files: [URL] = []
    @State private var message = ""
    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Label("Import from this iPhone", systemImage: "folder").font(.headline)
            Text("In Files, copy profiles or an encrypted key to On My iPhone → yon. Refresh here, pick a file, then remove the transfer copy in Files.")
                .font(.footnote).foregroundColor(Theme.muted)
            Button("Refresh files", action: refresh)
            if !message.isEmpty { Text(message).font(.footnote) }
            ForEach(files, id: \.self) { url in
                Divider()
                Text(url.lastPathComponent).lineLimit(2)
                HStack(spacing: 24) {
                    Button("Profiles") { use(url, .profiles) }
                    Button("Private key") { use(url, .key) }
                }.buttonStyle(.bordered)
            }
        }.card().onAppear(perform: refresh)
    }

    private func refresh() {
        do {
            let folder = try FileManager.default.url(for: .documentDirectory, in: .userDomainMask,
                                                     appropriateFor: nil, create: true)
            let urls = try FileManager.default.contentsOfDirectory(at: folder,
                includingPropertiesForKeys: [.isRegularFileKey, .isSymbolicLinkKey], options: [.skipsHiddenFiles])
            files = urls.filter { url in
                guard let info = try? url.resourceValues(forKeys: [.isRegularFileKey, .isSymbolicLinkKey]) else { return false }
                return info.isRegularFile == true && info.isSymbolicLink != true
            }.sorted { $0.lastPathComponent < $1.lastPathComponent }
            message = files.isEmpty ? "No files in yon yet." : ""
        } catch { message = error.localizedDescription }
    }
}
