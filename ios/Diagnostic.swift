import SwiftUI

@main
struct Diagnostic: App {
    private let screen = yon_screen_check()
    private let quic = yon_quic_check()

    var body: some Scene {
        WindowGroup {
            NavigationStack {
                List {
                    Section("Offline checks") {
                        LabeledContent("Terminal cursor movement", value: screen ? "Passed" : "Failed")
                        LabeledContent("QUIC client setup", value: quic ? "Passed" : "Failed")
                    }
                    Text("This build tests the Rust libraries on your iPhone. Remote sessions are not available yet.")
                        .foregroundStyle(.secondary)
                }
                .navigationTitle("yon Diagnostics")
            }
        }
    }
}
