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
