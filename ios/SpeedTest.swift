import Foundation

enum MobileSpeed {
    private struct Sample: Decodable {
        let line: String
        let values: [Double]
        let summary: String?
    }

    private static func sample(_ values: [Double]) throws -> Sample {
        let request: [String:Any] = ["op": "speed", "values": values]
        let data = try JSONSerialization.data(withJSONObject: request)
        guard let raw = yon_call(String(decoding: data, as: UTF8.self)) else { throw Failure("No measurement") }
        let bytes = Data(String(cString: raw).utf8)
        if let message = try JSONDecoder().decode(Reply.self, from: bytes).error { throw Failure(message) }
        return try JSONDecoder().decode(Sample.self, from: bytes)
    }

    @MainActor
    static func run(_ report: @escaping @MainActor (String) -> Void) async throws {
        report("Cloudflare · single stream · 30 MB + overhead")
        var values: [Double] = []
        while true {
            try Task.checkCancellation()
            let next = try await Task.detached { [values] in try sample(values) }.value
            try Task.checkCancellation()
            report(next.line)
            if let summary = next.summary {
                report(summary)
                return
            }
            values = next.values
        }
    }
}
