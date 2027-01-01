import Foundation

enum MobileSpeed {
    private static let worker = DispatchQueue(label: "sh.yon.speed")
    private struct Sample: Decodable {
        let line: String
        let values: [Double]
        let summary: String?
    }

    private static func sample(_ values: [Double], _ generation: UInt64) throws -> Sample {
        let request: [String:Any] = ["op": "speed", "values": values, "generation": generation]
        let data = try JSONSerialization.data(withJSONObject: request)
        guard let raw = yon_call(String(decoding: data, as: UTF8.self)) else { throw Failure("No measurement") }
        let bytes = Data(String(cString: raw).utf8)
        if let message = try JSONDecoder().decode(Reply.self, from: bytes).error { throw Failure(message) }
        return try JSONDecoder().decode(Sample.self, from: bytes)
    }

    @MainActor
    static func run(_ report: @escaping @MainActor (String) -> Void) async throws {
        report("Cloudflare · single stream · 30 MB + overhead")
        let generation = yon_reset_speed()
        var values: [Double] = []
        while true {
            try Task.checkCancellation()
            let next: Sample = try await withCheckedThrowingContinuation { continuation in
                worker.async { [values] in
                    continuation.resume(with: Result { try sample(values, generation) })
                }
            }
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
