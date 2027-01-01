// Run with the iPhone app's Foundation-only profile model.
import Foundation

@main
struct TransferTests {
    static func main() throws {
        if CommandLine.arguments.count == 2 {
            let records = try PortableProfile.read(Data(contentsOf: URL(fileURLWithPath: CommandLine.arguments[1])))
            precondition(records.allSatisfy { $0.identity == "" && $0.selectedTunnel == nil })
            print("Read \(records.count) profiles with \(records.compactMap { $0.tunnels?.count }.reduce(0,+)) tunnels")
            return
        }
        let android = #"""
        [{"name":"My laptop","host":"laptop","user":"dev","port":"4440","archived":true,
          "key":"device_key","identity":"do-not-use","tunnels":[{"phone":8000,"server":5173,"host":"127.0.0.1","name":"Dev"}]}]
        """#
        let first = try PortableProfile.read(Data(android.utf8))[0]
        precondition(first.identity == "" && first.archived == true && first.port == 4440)
        precondition(first.tunnels?.first?.server == 5173 && first.selectedTunnel == nil)
        let encoded = try JSONEncoder().encode([PortableProfile(first)])
        let fields = try JSONSerialization.jsonObject(with: encoded) as! [[String:Any]]
        precondition(Set(fields[0].keys) == ["name", "host", "user", "port", "archived", "tunnels"])
        precondition(fields[0]["port"] as? String == "4440")
        let second = try PortableProfile.read(encoded)[0]
        precondition(second.id != first.id && second.tunnels == first.tunnels && second.name == first.name)
        let invalid = android.replacingOccurrences(of: "5173", with: "65536")
        precondition((try? PortableProfile.read(Data(invalid.utf8))) == nil)
        let legacy = #"{"id":"7AB2A009-AB13-42AA-A85A-981DB72AD162","host":"host","name":"saved","port":444,"user":"dev"}"#
        let old = try JSONDecoder().decode(Profile.self, from: Data(legacy.utf8))
        precondition(old.keyID == "device_key" && old.tunnels == nil && old.archived != true)
        FileHandle.standardOutput.write(encoded)
    }
}
