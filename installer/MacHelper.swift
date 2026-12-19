import Foundation

struct Addon {
    let port: UInt16
    let changed: Bool

    var manifest: String { "http://127.0.0.1:\(port)/manifest.json" }

    var installURL: URL {
        let allowed = CharacterSet.alphanumerics.union(CharacterSet(charactersIn: "."))
        let encoded = manifest.addingPercentEncoding(withAllowedCharacters: allowed)!
        return URL(string: "stremio:///addons?addon=\(encoded)")!
    }
}

// The menu owns the worker's stdin. Closing it also stops the helper on logout.
final class MacHelper: Sendable {
    private let input = Pipe()

    func stop() {
        input.fileHandleForWriting.closeFile()
    }

    // Run off the main thread. Publish the address only after the worker has bound it.
    func run(executable: URL, defaults: UserDefaults = .standard, ready: (Addon) -> Void) -> String {
        let saved = defaults.integer(forKey: "helperPort")
        let preferred: UInt16 = (1...Int(UInt16.max)).contains(saved) ? UInt16(saved) : 7000
        let worker = Process()
        worker.executableURL = executable
        worker.arguments = ["--prefer-port", String(preferred), "--parent-pipe"]
        worker.standardInput = input
        // Drain both streams together so a diagnostic cannot block startup or race exit.
        let output = Pipe()
        worker.standardOutput = output
        worker.standardError = output
        do {
            try worker.run()
        } catch {
            return error.localizedDescription
        }

        var announced = false
        var pending = Data()
        var diagnostics = [String]()
        while true {
            let chunk = output.fileHandleForReading.availableData
            if chunk.isEmpty { break }
            pending.append(chunk)
            while let end = pending.firstIndex(of: 10) {
                let line = String(decoding: pending[..<end], as: UTF8.self)
                pending.removeSubrange(...end)
                if !announced, line.hasPrefix("PORT "), let port = UInt16(line.dropFirst(5)), port > 0 {
                    announced = true
                    defaults.set(Int(port), forKey: "helperPort")
                    ready(Addon(port: port, changed: port != preferred))
                } else {
                    diagnostics.append(line)
                }
            }
        }
        worker.waitUntilExit()
        diagnostics.append(String(decoding: pending, as: UTF8.self))
        let detail = diagnostics.joined(separator: "\n").trimmingCharacters(in: .whitespacesAndNewlines)
        if !detail.isEmpty { return detail }
        if worker.terminationReason == .uncaughtSignal {
            return "The helper was stopped by signal \(worker.terminationStatus)."
        }
        return "The helper exited with status \(worker.terminationStatus)."
    }
}
