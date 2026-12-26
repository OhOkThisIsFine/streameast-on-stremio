import CryptoKit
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

struct MacUpdate: Sendable {
    let version: String
    let digest: String
    let image: URL

    init?(_ line: String) {
        let fields = line.split(separator: " ", maxSplits: 3)
        guard fields.count == 4, fields[0] == "UPDATE",
              fields[1].range(of: #"^[0-9]+\.[0-9]+\.[0-9]+$"#, options: .regularExpression) != nil,
              fields[2].count == 64, fields[2].allSatisfy(\.isHexDigit),
              fields[3].hasPrefix("/"), fields[3].hasSuffix(".dmg") else { return nil }
        version = String(fields[1])
        digest = String(fields[2])
        image = URL(fileURLWithPath: String(fields[3]))
    }

    // Read the cache again after each user decision, even for the same offer.
    var verifiedImage: URL? {
        guard let data = try? Data(contentsOf: image, options: .mappedIfSafe) else { return nil }
        let hash = SHA256.hash(data: data).map { String(format: "%02x", $0) }.joined()
        return hash == digest ? image : nil
    }

    private func run(_ tool: String, _ arguments: [String]) throws {
        let process = Process()
        process.executableURL = URL(fileURLWithPath: tool)
        process.arguments = arguments
        try process.run()
        process.waitUntilExit()
        guard process.terminationStatus == 0 else { throw CocoaError(.fileReadCorruptFile) }
    }

    // Read directly so a manual update since launch cannot be overwritten
    // based on cached Bundle.main metadata.
    static func version(of app: URL) throws -> String {
        let data = try Data(contentsOf: app.appendingPathComponent("Contents/Info.plist"))
        guard let info = try PropertyListSerialization.propertyList(from: data, format: nil) as? [String: Any],
              info["CFBundleIdentifier"] as? String == "local.streameast.helper",
              let version = info["CFBundleVersion"] as? String else { throw CocoaError(.fileReadCorruptFile) }
        return version
    }

    func isNewer(than app: URL) -> Bool {
        guard let installed = try? Self.version(of: app) else { return false }
        return installed.compare(version, options: .numeric) == .orderedAscending
    }

    func install(over app: URL) throws {
        guard let image = verifiedImage else { throw CocoaError(.fileReadCorruptFile) }
        let files = FileManager.default
        let mount = files.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try files.createDirectory(at: mount, withIntermediateDirectories: false)
        defer { try? files.removeItem(at: mount) }
        try run("/usr/bin/hdiutil", ["attach", image.path, "-readonly", "-quiet", "-nobrowse", "-mountpoint", mount.path])
        defer { try? run("/usr/bin/hdiutil", ["detach", mount.path, "-quiet"]) }

        // replaceItemAt requires both bundles to be on the same volume.
        let stage = try files.url(for: .itemReplacementDirectory, in: .userDomainMask, appropriateFor: app, create: true)
        defer { try? files.removeItem(at: stage) }
        let next = stage.appendingPathComponent("StreamEast.app")
        try files.copyItem(at: mount.appendingPathComponent("StreamEast.app"), to: next)
        try run("/usr/bin/codesign", ["--verify", "--deep", "--strict", next.path])
        guard try Self.version(of: next) == version, isNewer(than: app)
        else { throw CocoaError(.fileReadCorruptFile) }
        _ = try files.replaceItemAt(app, withItemAt: next)
    }
}

// Drain stderr concurrently without treating diagnostics as update commands.
private final class Diagnostics: Operation, @unchecked Sendable {
    let pipe = Pipe()
    private(set) var data = Data()
    override func main() { data = pipe.fileHandleForReading.readDataToEndOfFile() }
}

// The menu owns the worker's stdin. Closing it also stops the helper on logout.
final class MacHelper: Sendable {
    private let input = Pipe()

    func stop() {
        input.fileHandleForWriting.closeFile()
    }

    // Run off the main thread. Publish the address only after the worker has bound it.
    func run(executable: URL, defaults: UserDefaults = .standard, update: ((MacUpdate) -> Void)? = nil,
             ready: (Addon) -> Void) -> String {
        let saved = defaults.integer(forKey: "helperPort")
        let preferred: UInt16 = (1...Int(UInt16.max)).contains(saved) ? UInt16(saved) : 7000
        let worker = Process()
        worker.executableURL = executable
        worker.arguments = ["--prefer-port", String(preferred), "--parent-pipe"] + (update == nil ? [] : ["--auto-update"])
        worker.standardInput = input
        let output = Pipe()
        let errors = Diagnostics()
        worker.standardOutput = output
        worker.standardError = errors.pipe
        do {
            try worker.run()
            DispatchQueue.global().async { errors.start() }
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
                } else if let update, let package = MacUpdate(line) {
                    update(package)
                } else {
                    diagnostics.append(line)
                }
            }
        }
        worker.waitUntilExit()
        errors.waitUntilFinished()
        diagnostics.append(String(decoding: errors.data, as: UTF8.self))
        diagnostics.append(String(decoding: pending, as: UTF8.self))
        let detail = diagnostics.joined(separator: "\n").trimmingCharacters(in: .whitespacesAndNewlines)
        if !detail.isEmpty { return detail }
        if worker.terminationReason == .uncaughtSignal {
            return "The helper was stopped by signal \(worker.terminationStatus)."
        }
        return "The helper exited with status \(worker.terminationStatus)."
    }
}
