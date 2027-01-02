import SwiftUI

/// Decides once per start whether to open the welcome guide.
enum FirstLaunch {
    private static let state = "onboarding"

    /// Read before the device key is made. Installs that predate the guide never see it unasked.
    static let pending: Bool = {
        let defaults = UserDefaults.standard
        if let saved = defaults.string(forKey: state) { return saved == "pending" }
        let key = NSHomeDirectory() + "/Library/Application Support/yon/device_key"
        let used = FileManager.default.fileExists(atPath: key)
            || ["profiles", "identities", "last"].contains { defaults.object(forKey: $0) != nil }
        defaults.set(used ? "done" : "pending", forKey: state)
        return !used
    }()

    static func finish() { UserDefaults.standard.set("done", forKey: state) }
}

enum GuideStep: Hashable { case welcome, start, machines, access, restore }

/// The line in the settings that opens the guide again.
struct GuideLink: View {
    var body: some View {
        Text("Help").font(.headline)
        NavigationLink(value: Route.guide(.welcome)) {
            ImportRow(title: "Welcome guide", symbol: "terminal", detail: "Server setup, restoring and how yon compares with SSH").card()
        }
        NavigationLink {
            ScrollView {
                Text(Bundle.main.url(forResource: "privacy", withExtension: "md").flatMap { try? String(contentsOf: $0, encoding: .utf8) } ?? "Privacy policy unavailable.")
                    .frame(maxWidth: .infinity, alignment: .leading).padding().textSelection(.enabled)
            }.navigationTitle("Privacy policy")
        } label: {
            ImportRow(title: "Privacy policy", symbol: "hand.raised", detail: "What stays on this phone and what leaves it").card()
        }
    }
}

/// One step of the welcome guide. It only links to the real import, key and connection screens, so it never
/// changes saved data. android/Onboarding.java has the same text.
@MainActor
struct Onboarding: View {
    private enum Machine: String, CaseIterable { case linux = "Linux", windows = "Windows", mac = "macOS" }
    private static let repo = "https://github.com/vleeuwenmenno/yon"

    @ObservedObject var store: Store
    let step: GuideStep
    @Binding var path: [Route]
    let localShell: @MainActor () -> Void
    @State private var machine = Machine.linux
    @State private var added = false

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 20) {
                switch step {
                case .welcome: welcome
                case .start: start
                case .machines: machines
                case .access: access
                case .restore: restore
                }
            }
            .padding(.horizontal, 16)
            .padding(.top, 8)
            .padding(.bottom, 28)
            .frame(maxWidth: 600)
            .frame(maxWidth: .infinity)
        }
        .page("")
        .navigationBarTitleDisplayMode(.inline)
        // On a new install nothing comes before the first step. Skip leads to the profiles.
        .navigationBarBackButtonHidden(path.count == 1)
        .toolbar {
            ToolbarItem(placement: .navigationBarTrailing) {
                if step != .access && step != .restore { Button("Skip") { path = [] } }
            }
        }
    }

    @ViewBuilder private var welcome: some View {
        title("Welcome to yon", "A remote terminal for slow, distant and unreliable connections. It sends only what changed on screen and keeps your session when the network changes.")
        heading("Compared with SSH")
        VStack(spacing: 20) {
            Comparison(name: "First shell screen", yon: "0.68–0.70 s", ssh: "3.4 s", share: 0.70 / 3.4)
            Comparison(name: "One command on a new connection", yon: "0.71 s", ssh: "3.1 s", share: 0.71 / 3.1)
            Comparison(name: "Data for one package update and install", yon: "60 KB", ssh: "253 KB", share: 60.0 / 253)
        }.card()
        note("Our own measurements with the desktop client. Times are from one Europe–Japan VPN link with a 266 ms round trip and a hardware security key. Nearby servers save less time. Data savings depend on the program, and light output already costs little over SSH.")
        link("See the measurements", "Methods, limits and more results", "/blob/main/docs/research.md").card()
        NavigationLink("Continue", value: Route.guide(.start)).buttonStyle(WideButton(primary: true))
    }

    @ViewBuilder private var start: some View {
        title("How do you want to start?", "yon connects this phone to one or more of your own machines. Each one needs the yon service running. An SSH server alone is not enough.")
        NavigationLink(value: Route.guide(.machines)) {
            ImportRow(title: "Start fresh", symbol: "plus", detail: "Set up a machine and give this phone access. Anything already saved here stays.").card()
        }
        NavigationLink(value: Route.guide(.restore)) {
            ImportRow(title: "Restore", symbol: "square.and.arrow.down", detail: "Import profiles and keys from another phone or an earlier install.").card()
        }
        Button(action: localShell) {
            ImportRow(title: "Just use the local shell", symbol: "terminal", detail: "Works without a server. Try ping, dig, speedtest and more on this phone.").card()
        }
    }

    @ViewBuilder private var machines: some View {
        title("Prepare your machines", "Install the yon service on every machine you want to reach. Start with one and add more at any time.")
        Picker("System", selection: $machine) {
            ForEach(Machine.allCases, id: \.self) { Text($0.rawValue).tag($0) }
        }.pickerStyle(.segmented)
        VStack(alignment: .leading, spacing: 18) {
            switch machine {
            case .linux:
                part("1. Download and check", "Get the package from Releases on that machine. Check it as the install guide shows.")
                part("2. Install", "On Debian or Ubuntu. The guide also covers Fedora and Arch.", "sudo apt install ./yon_*.deb")
                part("3. Choose its address", "Set listen in /etc/yon/yond.toml to its VPN or private address.", "listen = [\"10.0.0.7\"]")
                part("4. Start the service", "It uses UDP port 444. Allow that through the firewall if it has one.", "sudo systemctl enable --now yond")
            case .windows:
                part("1. Install", "Follow the install guide in PowerShell on Windows 10 or later. It checks the installer before running it.")
                part("2. Start the service", "Open PowerShell as administrator. Use the machine's own VPN or private address. This opens UDP port 444 for that address.", "yond --install --listen 10.0.0.7")
                part("Good to know", "The Windows service is newer and less tested than the Linux one.")
            case .mac:
                part("Client only", "The yon service does not run on macOS. Install the client there to reach your Linux and Windows machines.", "brew install vleeuwenmenno/tap/yon")
            }
        }.card()
        Text("Use a private network or VPN. Nobody outside the project has reviewed yon's security.")
            .font(.subheadline).foregroundColor(Theme.warn)
        VStack(spacing: 12) {
            link("Install guide", "Commands and package checks for each system", "#install")
            Divider()
            link("Releases", "Packages for Linux and Windows", "/releases")
        }.card()
        NavigationLink("Continue", value: Route.guide(.access)).buttonStyle(WideButton(primary: true))
    }

    @ViewBuilder private var access: some View {
        title("Give this phone access", "Add this public key as one line to ~/.ssh/authorized_keys in your account on each machine. Keep the lines already there. On Windows use .ssh\\authorized_keys in your user folder.")
        KeyPanel(store: store).card()
        heading("When you first connect")
        VStack(alignment: .leading, spacing: 18) {
            part("Check the fingerprint", "yon shows the machine's fingerprint. Trust it only if this command on a Linux machine prints the same one.", "ssh-keygen -lf /etc/yon/host_key.pub")
            part("On Windows", "Run this one instead.", "ssh-keygen -lf C:\\ProgramData\\yon\\host_key.pub")
        }.card()
        VStack(spacing: 10) {
            Button("New connection") { path = [.new] }.buttonStyle(WideButton(primary: true))
            Button("Go to profiles") { path = [] }.buttonStyle(WideButton())
        }
    }

    @ViewBuilder private var restore: some View {
        title("Restore your setup", "yon has no cloud backup. Phone backups leave out your keys and trusted servers, and may leave out profiles. Restore from files you exported before.")
        VStack(alignment: .leading, spacing: 10) {
            heading("1. Key")
            VStack(spacing: 12) {
                ImportKeyButton(store: store, detail: "An encrypted export from yon on Android, or another OpenSSH Ed25519 key. Import it first to choose it for your profiles.") { _ in added = true }
                if added { Text("Key imported. Choose it in a profile to use it.").font(.footnote).foregroundColor(Theme.accent) }
                Divider()
                NavigationLink(value: Route.guide(.access)) {
                    ImportRow(title: "No key file?", symbol: "key", detail: "Use this phone's own key and add it to each machine.")
                }
            }.card()
            count(store.identities.keys.filter { store.hasKey($0) }.count, "imported key")
        }
        VStack(alignment: .leading, spacing: 10) {
            heading("2. Profiles")
            NavigationLink(value: Route.importProfiles) {
                ImportRow(title: "Import profiles", symbol: "square.and.arrow.down", detail: "The JSON file from Settings → Export profiles on the other phone. You review it before anything is added.").card()
            }
            count(store.profiles.count, "profile")
        }
        note("Imports are added to what is already here. Trusted servers do not transfer, so check each fingerprint again when you connect.")
        Button("Go to profiles") { path = [] }.buttonStyle(WideButton(primary: true))
    }

    private func title(_ value: String, _ detail: String) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            Text(value).font(.title.bold()).foregroundColor(Theme.light).accessibilityAddTraits(.isHeader)
            Text(detail).foregroundColor(Theme.muted)
        }
    }

    private func heading(_ value: String) -> some View {
        Text(value).font(.headline).foregroundColor(Theme.light).accessibilityAddTraits(.isHeader)
    }

    private func note(_ value: String) -> some View {
        Text(value).font(.footnote).foregroundColor(Theme.muted)
    }

    @ViewBuilder private func count(_ n: Int, _ what: String) -> some View {
        if n > 0 { Text("● \(n) \(what)\(n == 1 ? "" : "s") on this phone").font(.footnote).foregroundColor(Theme.live) }
    }

    @ViewBuilder private func link(_ name: String, _ detail: String, _ place: String) -> some View {
        if let url = URL(string: Self.repo + place) {
            Link(destination: url) { ImportRow(title: name, symbol: "arrow.up.right.square", detail: detail) }
                .accessibilityHint("Opens in a browser")
        }
    }

    /// One instruction, with what to type when there is something.
    private func part(_ name: String, _ detail: String, _ code: String? = nil) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(name).font(.headline).foregroundColor(Theme.light)
            Text(detail).font(.subheadline).foregroundColor(Theme.muted)
            if let code {
                Text(verbatim: code)
                    .font(.system(.footnote, design: .monospaced))
                    .foregroundColor(Theme.light)
                    .textSelection(.enabled)
                    .padding(12)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(Theme.background)
                    .clipShape(RoundedRectangle(cornerRadius: 10))
                    .padding(.top, 4)
            }
        }
    }
}

private struct Comparison: View {
    let name, yon, ssh: String
    /// The length of the yon bar. SSH fills the line.
    let share: CGFloat

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(name).font(.subheadline.weight(.semibold)).foregroundColor(Theme.light)
            line("yon", yon, share, Theme.accent)
            line("SSH", ssh, 1, Theme.muted.opacity(0.6))
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("\(name): yon \(yon), SSH \(ssh)")
    }

    private func line(_ who: String, _ value: String, _ share: CGFloat, _ color: Color) -> some View {
        VStack(spacing: 4) {
            HStack {
                Text(who).foregroundColor(Theme.muted)
                Spacer()
                Text(value).fontWeight(.medium).foregroundColor(Theme.light)
            }.font(.footnote)
            GeometryReader { area in
                Capsule().fill(color).frame(width: area.size.width * share)
            }.frame(height: 6)
        }
    }
}
