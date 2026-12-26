import CryptoKit
import Darwin
import Foundation

@main
enum MacHelperTests {
    static func main() throws {
        // Launch this test executable as a failing helper to exercise stderr at exit.
        if CommandLine.arguments.contains("--parent-pipe") {
            if CommandLine.arguments.contains("--auto-update") {
                let line = "UPDATE 2.6.0 \(String(repeating: "0", count: 64)) /tmp/Stream East.dmg\n"
                FileHandle.standardError.write(Data(line.utf8))
                print("PORT 7000")
                print(line, terminator: "")
                return
            }
            FileHandle.standardError.write(Data("fixture startup failure".utf8))
            exit(1)
        }

        let worker = URL(fileURLWithPath: CommandLine.arguments[1])
        let suite = UUID().uuidString
        let defaults = UserDefaults(suiteName: suite)!
        defer { defaults.removePersistentDomain(forName: suite) }

        // Hold an OS-assigned loopback port without disturbing the installed add-on.
        let listener = socket(AF_INET, SOCK_STREAM, 0)
        precondition(listener >= 0)
        defer { close(listener) }
        var address = sockaddr_in()
        address.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
        address.sin_family = sa_family_t(AF_INET)
        address.sin_addr.s_addr = inet_addr("127.0.0.1")
        var size = socklen_t(address.sin_len)
        withUnsafeMutablePointer(to: &address) { pointer in
            pointer.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                precondition(bind(listener, $0, size) == 0)
                precondition(listen(listener, SOMAXCONN) == 0)
                precondition(getsockname(listener, $0, &size) == 0)
            }
        }
        let busy = UInt16(bigEndian: address.sin_port)
        defaults.set(Int(busy), forKey: "helperPort")

        func start() -> Addon {
            let helper = MacHelper()
            var result: Addon?
            let reason = helper.run(executable: worker, defaults: defaults) { addon in
                result = addon
                helper.stop()
            }
            guard let addon = result else { fatalError(reason) }
            return addon
        }

        let first = start()
        precondition(first.changed && first.port != busy && first.port != 0)
        precondition(first.manifest == "http://127.0.0.1:\(first.port)/manifest.json")
        precondition(first.installURL.absoluteString == "stremio:///addons?addon=http%3A%2F%2F127.0.0.1%3A\(first.port)%2Fmanifest.json")
        let second = start()
        precondition(!second.changed && second.port == first.port)

        func failure(_ executable: URL) -> String {
            MacHelper().run(executable: executable, defaults: defaults) { _ in
                fatalError("A failed worker reported ready")
            }
        }
        let missing = failure(worker.deletingLastPathComponent().appendingPathComponent(suite))
        precondition(!missing.isEmpty && !missing.contains("port 7000"))
        let diagnostic = failure(URL(fileURLWithPath: CommandLine.arguments[0]))
        precondition(diagnostic == "fixture startup failure")
        precondition(defaults.integer(forKey: "helperPort") == Int(first.port))
        print("Verified macOS helper fallback, restart, Stremio links and startup failures")

        var offers = [MacUpdate]()
        _ = MacHelper().run(executable: URL(fileURLWithPath: CommandLine.arguments[0]), defaults: defaults,
                            update: { offers.append($0) }) { _ in }
        precondition(offers.count == 1 && offers[0].version == "2.6.0" && offers[0].image.path == "/tmp/Stream East.dmg")
        precondition(MacUpdate("UPDATE 2.6.0 \(offers[0].digest) relative.dmg") == nil)

        // Exercise the actual signed bundle in an isolated copy of the release image.
        let files = FileManager.default
        let tmp = files.temporaryDirectory.appendingPathComponent(suite)
        try files.createDirectory(at: tmp, withIntermediateDirectories: false)
        defer { try? files.removeItem(at: tmp) }
        let app = tmp.appendingPathComponent("StreamEast.app")
        let image = tmp.appendingPathComponent("Stream East.dmg")
        try files.copyItem(at: URL(fileURLWithPath: CommandLine.arguments[2]), to: image)
        let contents = app.appendingPathComponent("Contents")
        try files.createDirectory(at: contents, withIntermediateDirectories: true)
        let info = ["CFBundleIdentifier": "local.streameast.helper", "CFBundleVersion": "0.0.0"]
        try PropertyListEncoder().encode(info).write(to: contents.appendingPathComponent("Info.plist"))
        let mounted = worker.deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
        let version = try MacUpdate.version(of: mounted)
        let bad = MacUpdate("UPDATE \(version) \(offers[0].digest) \(image.path)")!
        do {
            try bad.install(over: app)
            fatalError("Accepted a mismatched update digest")
        } catch {
            let preserved = try MacUpdate.version(of: app)
            precondition(preserved == "0.0.0")
        }
        let hash = SHA256.hash(data: try Data(contentsOf: image, options: .mappedIfSafe))
        let digest = hash.map { String(format: "%02x", $0) }.joined()
        let update = MacUpdate("UPDATE \(version) \(digest) \(image.path)")!
        precondition(update.isNewer(than: app))
        // A manual-install confirmation can outlive the verified file.
        precondition(update.verifiedImage == image)
        let original = tmp.appendingPathComponent("original.dmg")
        try files.moveItem(at: image, to: original)
        try Data("changed".utf8).write(to: image)
        precondition(update.verifiedImage == nil)
        try files.removeItem(at: image)
        try files.moveItem(at: original, to: image)
        try update.install(over: app)
        let installed = try MacUpdate.version(of: app)
        precondition(installed == version)
        // An equal or older offer must not trigger a manual replacement either.
        precondition(!update.isNewer(than: app))
        let older = MacUpdate("UPDATE 0.0.0 \(digest) \(image.path)")!
        precondition(!older.isNewer(than: app))
        precondition(files.isExecutableFile(atPath: contents.appendingPathComponent("MacOS/streameast").path))
        print("Verified macOS update announcements, digest rejection and app replacement")
    }
}
