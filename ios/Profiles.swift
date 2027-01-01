import Foundation

struct SavedTunnel: Codable, Hashable {
    let name: String
    let phone: Int
    let host: String
    let server: Int

    func validate() throws {
        guard name.utf16.count <= 48, !name.unicodeScalars.contains(where: {
            $0.properties.generalCategory == .control || $0.properties.generalCategory == .format
        }), host.range(of: "\\A[a-zA-Z0-9][a-zA-Z0-9._-]{0,252}\\z", options: .regularExpression) != nil,
        (1...65535).contains(phone), (1...65535).contains(server) else {
            throw Failure("Check the tunnel name, host and ports")
        }
    }

    var route: String { "Phone \(phone) → \(host):\(server)" }
    var title: String { name.isEmpty ? "Port \(phone)" : name }
}

// Only these fields cross devices. Never encode a local identity, fingerprint or record ID.
struct PortableProfile: Codable {
    let name, host, user, port: String
    let archived: Bool?
    let tunnels: [SavedTunnel]?

    init(_ p: Profile) {
        name = p.name
        host = p.host
        user = p.user
        port = String(p.port)
        archived = p.archived
        tunnels = p.tunnels
    }

    static func read(_ data: Data) throws -> [Profile] {
        let items = try JSONDecoder().decode([PortableProfile].self, from: data)
        guard (1...Profile.limit).contains(items.count) else { throw Failure("Expected 1 to 100 profiles") }
        return try items.map { item in
            var profile = try Profile(name: item.name, host: item.host, user: item.user, port: item.port)
            guard !profile.name.isEmpty, (item.tunnels?.count ?? 0) <= 16 else {
                throw Failure("Each profile needs a name and at most 16 tunnels")
            }
            var routes = Set<String>()
            for tunnel in item.tunnels ?? [] {
                try tunnel.validate()
                guard routes.insert(tunnel.route).inserted else { throw Failure("Duplicate tunnel in \(profile.name)") }
            }
            profile.archived = item.archived
            profile.tunnels = item.tunnels
            profile.identity = ""
            return profile
        }
    }
}

struct Failure: LocalizedError {
    let message: String
    init(_ message: String) { self.message = message }
    var errorDescription: String? { message }
}

struct Profile: Codable, Hashable, Identifiable {
    static let limit = 100
    var id = UUID()
    var name, host, user: String
    var port: Int
    var archived: Bool?
    var tunnels: [SavedTunnel]?
    var identity: String?
    var selectedTunnel: SavedTunnel?

    var keyID: String { identity ?? "device_key" }

    init(id: UUID = UUID(), name: String, host: String, user: String, port: String) throws {
        self.id = id
        self.name = name.trimmingCharacters(in: .whitespacesAndNewlines)
        self.host = host.trimmingCharacters(in: .whitespacesAndNewlines)
        self.user = user.trimmingCharacters(in: .whitespacesAndNewlines)
        if self.host.isEmpty { throw Failure("Enter a host") }
        if self.host.range(of: "\\A[a-zA-Z0-9:][a-zA-Z0-9.:%_-]{0,252}\\z", options: .regularExpression) == nil {
            throw Failure("Enter a host without a port")
        }
        if self.user.isEmpty { throw Failure("Enter a username") }
        guard let number = Int(port), (1...65535).contains(number) else { throw Failure("Port must be 1 to 65535") }
        self.port = number
        let hidden = (self.name + self.user).unicodeScalars.contains {
            $0.properties.generalCategory == .control || $0.properties.generalCategory == .format
        }
        if hidden || self.user.utf16.count > 128 || self.name.utf16.count > 80 {
            throw Failure("Check the username and profile name")
        }
    }

    var address: String { user + "@" + host + (port == 444 ? "" : " · port \(port)") }
    var title: String { name.isEmpty ? user + "@" + host : name }
    func sameServer(as other: Profile) -> Bool { host == other.host && user == other.user && port == other.port }
}
