import AppKit

// Closing the app closes the worker's parent pipe, including on logout.
final class AppDelegate: NSObject, NSApplicationDelegate {
    private let worker = Process()
    private let input = Pipe()
    private var status: NSStatusItem!

    func applicationDidFinishLaunching(_ notification: Notification) {
        status = NSStatusBar.system.statusItem(withLength: NSStatusItem.variableLength)
        status.button?.title = "StreamEast"
        let menu = NSMenu()
        menu.addItem(withTitle: "Open in Stremio", action: #selector(openStremio), keyEquivalent: "o").target = self
        menu.addItem(withTitle: "Copy Add-on URL", action: #selector(copyURL), keyEquivalent: "c").target = self
        menu.addItem(.separator())
        menu.addItem(withTitle: "Quit StreamEast", action: #selector(NSApplication.terminate(_:)), keyEquivalent: "q")
        status.menu = menu

        worker.executableURL = Bundle.main.executableURL!.deletingLastPathComponent().appendingPathComponent("streameast")
        worker.arguments = ["--parent-pipe"]
        worker.standardInput = input
        worker.terminationHandler = { _ in
            DispatchQueue.main.async { self.failed() }
        }
        do {
            try worker.run()
        } catch {
            failed()
        }
    }

    private func failed() {
        let alert = NSAlert()
        alert.messageText = "StreamEast stopped"
        alert.informativeText = "Check that no other helper is using port 7000, then reopen StreamEast."
        alert.runModal()
        NSApp.terminate(nil)
    }

    @objc private func copyURL() {
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString("http://127.0.0.1:7000/manifest.json", forType: .string)
    }

    @objc private func openStremio() {
        let link = URL(string: "stremio:///addons?addon=http%3A%2F%2F127.0.0.1%3A7000%2Fmanifest.json")!
        if !NSWorkspace.shared.open(link) { copyURL() }
    }

    func applicationWillTerminate(_ notification: Notification) {
        worker.terminationHandler = nil
        input.fileHandleForWriting.closeFile()
    }
}

let delegate = AppDelegate()
let app = NSApplication.shared
app.delegate = delegate
app.run()
