import Darwin
import Foundation

@main
enum MacHelperTests {
    static func main() {
        // Launch this test executable as a failing helper to exercise stderr at exit.
        if CommandLine.arguments.contains("--parent-pipe") {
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
    }
}
