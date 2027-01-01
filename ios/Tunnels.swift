import SwiftUI

struct TunnelList: View {
    @Binding var items: [SavedTunnel]
    var autosave = false
    let start: (SavedTunnel) -> Void
    @State private var expanded = false
    @State private var editing: SavedTunnel?
    @State private var showEditor = false
    @State private var removal: SavedTunnel?

    var body: some View {
        DisclosureGroup("Tunnels · \(items.count)", isExpanded: $expanded) {
            VStack(alignment: .leading, spacing: 12) {
                Text("Start a shell with a tunnel. Closing that shell stops forwarding. Other apps on this phone can reach the local port.")
                    .font(.footnote).foregroundColor(Theme.muted)
                ForEach(items, id: \.self) { item in
                    HStack {
                        Button { start(item) } label: {
                            VStack(alignment: .leading) {
                                Label(item.title, systemImage: "play.fill")
                                Text(item.route).font(.caption).foregroundColor(Theme.muted)
                            }
                        }
                        Spacer()
                        Button { editing = item; showEditor = true } label: {
                            Image(systemName: "pencil").frame(width: 40, height: 44)
                        }.accessibilityLabel("Edit tunnel")
                        Button(role: .destructive) { removal = item } label: {
                            Image(systemName: "trash").frame(width: 40, height: 44)
                        }.accessibilityLabel("Remove tunnel")
                    }
                }
                Button { editing = nil; showEditor = true } label: { Label("Add tunnel", systemImage: "plus") }
                    .disabled(items.count >= 16)
                if !autosave { Text("Save the profile to keep changes.").font(.caption).foregroundColor(Theme.muted) }
            }.padding(.top, 12)
        }.padding(.vertical, 4)
        .sheet(isPresented: $showEditor) { TunnelForm(items: $items, original: editing) }
        .alert("Remove tunnel?", isPresented: Binding(get: { removal != nil }, set: { if !$0 { removal = nil } }),
               presenting: removal) { item in
            Button("Remove", role: .destructive) { items.removeAll { $0 == item } }
            Button("Cancel", role: .cancel) {}
        }
    }
}

private struct TunnelForm: View {
    @Binding var items: [SavedTunnel]
    let original: SavedTunnel?
    @Environment(\.dismiss) private var dismiss
    @State private var name = ""
    @State private var host = "127.0.0.1"
    @State private var phone = ""
    @State private var server = ""
    @State private var problem: String?
    var body: some View {
        NavigationStack {
            Form {
                TextField("Name (optional)", text: $name)
                TextField("Server host", text: $host).textInputAutocapitalization(.never).autocorrectionDisabled()
                TextField("Server port", text: $server).keyboardType(.numberPad)
                TextField("Phone port (defaults to server port)", text: $phone).keyboardType(.numberPad)
                if let problem { Text(problem).foregroundColor(Theme.danger) }
            }
            .navigationTitle(original == nil ? "New tunnel" : "Edit tunnel")
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                ToolbarItem(placement: .confirmationAction) { Button("Done") { save() } }
            }
            .onAppear {
                if let original {
                    name = original.name
                    host = original.host
                    phone = String(original.phone)
                    server = String(original.server)
                }
            }
        }
    }
    private func save() {
        let item = SavedTunnel(name: name, phone: Int(phone.isEmpty ? server : phone) ?? 0, host: host, server: Int(server) ?? 0)
        do {
            try item.validate()
            guard !items.contains(where: { $0 != original && $0.route == item.route }) else { throw Failure("Already saved") }
            if let original, let i = items.firstIndex(of: original) { items[i] = item }
            else { items.append(item) }
            dismiss()
        } catch { problem = error.localizedDescription }
    }
}
