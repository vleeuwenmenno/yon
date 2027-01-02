import LocalAuthentication
import Security
import SwiftUI

/// Key files, bcrypt and Keychain prompts can all block, so they run off the main thread.
private func background<T>(_ work: @escaping () throws -> T) async throws -> T {
    try await withCheckedThrowingContinuation { done in
        DispatchQueue.global(qos: .userInitiated).async { done.resume(with: Result(catching: work)) }
    }
}

enum KeyProtection {
    static func encrypted(_ id: String) async throws -> Bool {
        try await background {
            guard let value = try Bridge.exchange("protection", ["id": id]).encrypted else {
                throw Failure("Could not read the key's protection")
            }
            return value
        }
    }

    static func verify(_ id: String, _ passphrase: String) async throws {
        try await background { _ = try Bridge.exchange("verifykey", ["id": id, "current": passphrase]) }
    }

    /// An empty `new` removes the passphrase.
    static func change(_ id: String, current: String, new: String) async throws {
        try await background { _ = try Bridge.exchange("protect", ["id": id, "current": current, "new": new]) }
    }

    /// Why a new passphrase will not do. Matches the limits of the connection library.
    static func problem(_ new: String, _ again: String) -> String? {
        if new.unicodeScalars.count < 12 { return "Use at least 12 characters." }
        if new.utf8.count > 1024 { return "Use at most 1024 bytes." }
        if new.unicodeScalars.contains(where: { $0.properties.generalCategory == .control }) {
            return "Remove characters that cannot be typed."
        }
        // Compare bytes, because Swift treats different encodings of a letter as equal.
        if !new.utf8.elementsEqual(again.utf8) { return "The new passphrases do not match." }
        return nil
    }
}

/// Passphrases in the Keychain. Each needs a biometric match, stays on this device and is lost when
/// the enrolled biometrics change or the phone passcode is turned off. There is no weaker fallback.
enum SavedPassphrase {
    private static func query(_ id: String) -> [String: Any] {
        [kSecClass as String: kSecClassGenericPassword,
         kSecAttrService as String: "sh.yon.terminal.key-passphrase",
         kSecAttrAccount as String: id,
         kSecAttrSynchronizable as String: false]
    }

    private static func failure(_ status: OSStatus) -> Failure {
        switch status {
        case errSecMissingEntitlement: return Failure("This build is not signed for Keychain access.")
        case errSecInteractionNotAllowed: return Failure("Unlock the phone and try again.")
        case errSecAuthFailed: return Failure("Biometrics did not match. Enter the passphrase.")
        default: return Failure(SecCopyErrorMessageString(status, nil) as String? ?? "Keychain error \(status)")
        }
    }

    /// Why biometrics cannot be used now, or nil.
    static func unavailable() -> String? {
        var error: NSError?
        if LAContext().canEvaluatePolicy(.deviceOwnerAuthenticationWithBiometrics, error: &error) { return nil }
        switch error.flatMap({ LAError.Code(rawValue: $0.code) }) {
        case .biometryNotEnrolled: return "Set up Face ID or Touch ID in iPhone Settings first."
        case .passcodeNotSet: return "Set an iPhone passcode first."
        case .biometryLockout: return "Biometrics are locked. Lock the phone and unlock it with its passcode."
        default: return "Face ID or Touch ID is unavailable or not allowed for yon."
        }
    }

    /// Looks without asking for a biometric match.
    static func exists(_ id: String) async -> Bool {
        let found = try? await background { () -> Bool in
            let context = LAContext()
            context.interactionNotAllowed = true
            var search = query(id)
            search[kSecReturnAttributes as String] = true
            search[kSecUseAuthenticationContext as String] = context
            let status = SecItemCopyMatching(search as CFDictionary, nil)
            return status == errSecSuccess || status == errSecInteractionNotAllowed
        }
        return found ?? false
    }

    /// Replaces any saved passphrase. Call only with one that just opened the key.
    static func save(_ id: String, _ passphrase: String) async throws {
        if let reason = unavailable() { throw Failure(reason) }
        try await background {
            guard let access = SecAccessControlCreateWithFlags(nil, kSecAttrAccessibleWhenPasscodeSetThisDeviceOnly,
                                                               .biometryCurrentSet, nil) else {
                throw Failure("This phone cannot protect the passphrase with biometrics.")
            }
            try forget(id)
            var item = query(id)
            item[kSecAttrAccessControl as String] = access
            item[kSecValueData as String] = Data(passphrase.utf8)
            let status = SecItemAdd(item as CFDictionary, nil)
            guard status == errSecSuccess else { throw failure(status) }
        }
    }

    /// Shows the system's biometric prompt. Invalidate `context` to dismiss it.
    static func read(_ id: String, _ context: LAContext) async throws -> String {
        context.localizedReason = "Unlock the private key for this connection"
        context.localizedFallbackTitle = ""
        return try await background {
            var search = query(id)
            search[kSecReturnData as String] = true
            search[kSecUseAuthenticationContext as String] = context
            var result: CFTypeRef?
            let status = SecItemCopyMatching(search as CFDictionary, &result)
            if status == errSecUserCanceled { throw CancellationError() }
            if status == errSecItemNotFound {
                try? forget(id)
                throw Failure("The saved passphrase is gone. This happens when Face ID or Touch ID changes. Enter the passphrase.")
            }
            guard status == errSecSuccess else { throw failure(status) }
            guard let data = result as? Data, let text = String(data: data, encoding: .utf8) else {
                throw Failure("The saved passphrase is unreadable. Enter the passphrase.")
            }
            return text
        }
    }

    static func forget(_ id: String) throws {
        let status = SecItemDelete(query(id) as CFDictionary)
        // Without the entitlement nothing could have been saved.
        guard [errSecSuccess, errSecItemNotFound, errSecMissingEntitlement].contains(status) else { throw failure(status) }
    }
}

struct PassphraseField: View {
    let label: String
    @Binding var text: String
    init(_ label: String, _ text: Binding<String>) {
        self.label = label
        _text = text
    }

    var body: some View {
        SecureField(label, text: $text)
            .textInputAutocapitalization(.never)
            .autocorrectionDisabled()
            .textFieldStyle(.roundedBorder)
            .privacySensitive()
    }
}

struct BiometricToggle: View {
    @Binding var on: Bool
    let unavailable: String?

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Toggle("Save with biometrics", isOn: $on).disabled(unavailable != nil)
            Text(unavailable ?? "Stored on this iPhone only. Changing Face ID or Touch ID erases it.")
                .font(.footnote).foregroundColor(Theme.muted)
        }
    }
}

/// Answers one passphrase question. Give each question its own view identity, so no input carries over.
@MainActor
struct UnlockCard: View {
    @ObservedObject var session: Session
    let prompt: UUID
    let key: String
    @Environment(\.scenePhase) private var phase
    @State private var passphrase = ""
    @State private var save = false
    @State private var saved = false
    @State private var unavailable: String?
    @State private var problem: String?
    @State private var attempt: Task<Void, Never>?
    @State private var context: LAContext?

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            Text("Unlock private key").font(.headline)
            if session.question?.hasPrefix("That was not it") == true, problem == nil {
                Text("That passphrase did not open the key. Try again.").foregroundColor(Theme.danger)
            }
            if let problem { Text(problem).foregroundColor(Theme.danger) }
            PassphraseField("Passphrase", $passphrase).disabled(attempt != nil)
            BiometricToggle(on: $save, unavailable: unavailable).disabled(attempt != nil)
            Button("Unlock") { start(biometric: false) }
                .buttonStyle(WideButton(primary: true))
                .disabled(attempt != nil || passphrase.isEmpty)
            if attempt != nil { ProgressView("Unlocking…") }
            Button("Cancel") { stop(); session.close() }.buttonStyle(WideButton())
        }
        .task(id: phase) {
            guard phase == .active else { return }
            await refresh()
            guard !Task.isCancelled, session.locked == prompt, session.biometricAttempt != prompt,
                  saved, unavailable == nil, attempt == nil, passphrase.isEmpty, !save,
                  session.question?.hasPrefix("That was not it") != true else { return }
            session.biometricAttempt = prompt
            start(biometric: true)
        }
        .onDisappear { stop() }
        .onChange(of: phase) { now in
            if now == .background { stop() }
        }
    }

    private func refresh() async {
        unavailable = SavedPassphrase.unavailable()
        if unavailable != nil { save = false }
        saved = await SavedPassphrase.exists(key)
    }

    private func stop() {
        attempt?.cancel()
        attempt = nil
        context?.invalidate()
        context = nil
        passphrase = ""
    }

    private func start(biometric: Bool) {
        guard attempt == nil else { return }
        problem = nil
        let typed = passphrase, keep = save && !biometric
        let reader = biometric ? LAContext() : nil
        context = reader
        attempt = Task {
            var message: String?
            do {
                let value: String
                if let reader { value = try await SavedPassphrase.read(key, reader) } else { value = typed }
                try await session.unlock(value, prompt: prompt, save: keep)
            } catch is CancellationError {
            } catch {
                message = error.localizedDescription
                if biometric { message! += " You can enter the passphrase instead." }
            }
            // A stopped attempt no longer owns this view's state.
            guard !Task.isCancelled else { return }
            attempt = nil
            context = nil
            problem = message
            passphrase = ""
            if biometric { await refresh() }
        }
    }
}

struct ProtectedKey: Identifiable {
    let id: String
    let title: String
}

@MainActor
struct KeyProtectionView: View {
    let key: ProtectedKey
    @ObservedObject var tabs: RemoteTabs
    @Environment(\.dismiss) private var dismiss
    @Environment(\.scenePhase) private var phase
    @State private var encrypted: Bool?
    @State private var saved = false
    @State private var unavailable: String?
    @State private var current = ""
    @State private var new = ""
    @State private var again = ""
    @State private var save = false
    @State private var busy = false
    @State private var removing = false
    @State private var notice: String?
    @State private var problem: String?

    /// A login that still needs this key has already read its file.
    private var connecting: Bool { tabs.all.contains { $0.running && !$0.ready && $0.target?.keyID == key.id } }

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: 16) {
                    Text(key.title).font(.caption.monospaced()).foregroundColor(Theme.muted)
                    if let notice { Text(notice).foregroundColor(Theme.accent) }
                    if let problem { Text(problem).foregroundColor(Theme.danger) }
                    if connecting {
                        Text("Finish or cancel the connection that uses this key first.").foregroundColor(Theme.warn)
                    }
                    if busy { ProgressView("Working…") }
                    if let encrypted {
                        Group {
                            if encrypted { existing }
                            replacement(encrypted)
                            if encrypted { removal }
                        }.disabled(busy || connecting)
                    } else if problem == nil {
                        ProgressView()
                    } else {
                        Button("Try again") { Task { await refresh() } }.buttonStyle(WideButton())
                    }
                }.padding(16)
            }
            .scrollDismissesKeyboard(.interactively)
            .page("Key protection")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) { Button("Done") { dismiss() }.disabled(busy) }
            }
        }
        .interactiveDismissDisabled(busy)
        .task { await refresh() }
        .onDisappear { clear() }
        .onChange(of: phase) { now in
            if now == .background { clear() }
            if now == .active && !busy { unavailable = SavedPassphrase.unavailable() }
        }
        .alert("Remove the passphrase?", isPresented: $removing) {
            Button("Remove passphrase", role: .destructive) { apply(new: "", keep: false, done: "Passphrase removed.") }
            Button("Cancel", role: .cancel) {}
        } message: {
            Text("The private key will be stored unencrypted. Anyone who can open yon or read its files can use it.")
        }
    }

    @ViewBuilder private var existing: some View {
        VStack(alignment: .leading, spacing: 12) {
            Label("Protected by a passphrase", systemImage: "lock.fill").font(.headline)
            Text("Needed to change, remove or save the passphrase.").font(.footnote).foregroundColor(Theme.muted)
            PassphraseField("Current passphrase", $current)
        }.card()
        VStack(alignment: .leading, spacing: 12) {
            Text("Face ID or Touch ID").font(.headline)
            if saved {
                Text("The passphrase is saved on this iPhone.").font(.footnote).foregroundColor(Theme.muted)
                Button("Forget saved passphrase") { forget() }.buttonStyle(WideButton())
            } else {
                Text(unavailable ?? "Stored on this iPhone only. Changing Face ID or Touch ID erases it.")
                    .font(.footnote).foregroundColor(Theme.muted)
                Button("Save with biometrics") { saveCurrent() }.buttonStyle(WideButton())
                    .disabled(unavailable != nil || current.isEmpty)
            }
        }.card()
    }

    private func replacement(_ encrypted: Bool) -> some View {
        VStack(alignment: .leading, spacing: 12) {
            Text(encrypted ? "Change passphrase" : "Add a passphrase").font(.headline)
            if !encrypted {
                Text("This key is stored unencrypted.").font(.footnote).foregroundColor(Theme.warn)
            }
            Text("At least 12 characters. yon cannot recover a forgotten passphrase.")
                .font(.footnote).foregroundColor(Theme.muted)
            PassphraseField("New passphrase", $new)
            PassphraseField("Repeat new passphrase", $again)
            BiometricToggle(on: $save, unavailable: unavailable)
            Button(encrypted ? "Change passphrase" : "Add passphrase") {
                if let reason = KeyProtection.problem(new, again) { notice = nil; problem = reason; return }
                apply(new: new, keep: save, done: encrypted ? "Passphrase changed." : "Passphrase added.")
            }
            .buttonStyle(WideButton(primary: true))
            .disabled(new.isEmpty || again.isEmpty || encrypted && current.isEmpty)
        }.card()
    }

    private var removal: some View {
        Button("Remove passphrase", role: .destructive) { removing = true }
            .frame(maxWidth: .infinity, minHeight: 48)
            .foregroundColor(Theme.danger)
            .disabled(current.isEmpty)
    }

    private func clear() {
        current = ""
        new = ""
        again = ""
    }

    private func refresh() async {
        unavailable = SavedPassphrase.unavailable()
        if unavailable != nil { save = false }
        do {
            let value = try await KeyProtection.encrypted(key.id)
            // Left behind by an interrupted removal or an earlier installation.
            if !value { try? SavedPassphrase.forget(key.id) }
            saved = value ? await SavedPassphrase.exists(key.id) : false
            encrypted = value
        } catch {
            encrypted = nil
            problem = error.localizedDescription
        }
    }

    private func run(_ work: @escaping @MainActor () async throws -> String) {
        guard !busy, !connecting else { return }
        busy = true
        notice = nil
        problem = nil
        Task {
            do { notice = try await work(); clear() } catch { problem = error.localizedDescription }
            await refresh()
            busy = false
        }
    }

    private func saveCurrent() {
        let value = current
        run {
            try await KeyProtection.verify(key.id, value)
            try await SavedPassphrase.save(key.id, value)
            return "Passphrase saved with biometrics."
        }
    }

    private func forget() {
        run {
            try SavedPassphrase.forget(key.id)
            return "Saved passphrase forgotten."
        }
    }

    private func apply(new: String, keep: Bool, done: String) {
        let old = encrypted == true ? current : ""
        run {
            try await KeyProtection.change(key.id, current: old, new: new)
            clear()
            // The key has changed, so a saved passphrase is out of date even if the next step fails.
            do {
                try SavedPassphrase.forget(key.id)
                if keep { try await SavedPassphrase.save(key.id, new) }
            } catch {
                throw Failure(done + (keep ? " It was not saved with biometrics: " : " The old saved passphrase was not erased: ")
                    + error.localizedDescription)
            }
            return done
        }
    }
}
