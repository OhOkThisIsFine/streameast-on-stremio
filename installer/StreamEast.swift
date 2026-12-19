import AppKit

@main
@MainActor
final class AppDelegate: NSObject, NSApplicationDelegate {
    private let helper = MacHelper()
    private var addon: Addon?
    private var quitting = false
    private var status: NSStatusItem!

    static func main() {
        let delegate = AppDelegate()
        NSApplication.shared.delegate = delegate
        withExtendedLifetime(delegate) { NSApplication.shared.run() }
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        status = NSStatusBar.system.statusItem(withLength: NSStatusItem.variableLength)
        status.button?.title = "StreamEast"
        updateMenu()

        guard let executable = Bundle.main.executableURL?.deletingLastPathComponent().appendingPathComponent("streameast") else {
            failed("Couldn’t locate the helper in StreamEast.app.")
            return
        }
        DispatchQueue.global().async { [helper] in
            let error = helper.run(executable: executable) { address in
                DispatchQueue.main.async { self.ready(address) }
            }
            DispatchQueue.main.async { self.failed(error) }
        }
    }

    private func updateMenu() {
        let menu = NSMenu()
        if addon == nil {
            menu.addItem(withTitle: "Starting StreamEast…", action: nil, keyEquivalent: "")
        } else {
            menu.addItem(withTitle: "Open in Stremio", action: #selector(openStremio), keyEquivalent: "o").target = self
            menu.addItem(withTitle: "Copy Add-on URL", action: #selector(copyURL), keyEquivalent: "c").target = self
        }
        menu.addItem(.separator())
        menu.addItem(withTitle: "Quit StreamEast", action: #selector(NSApplication.terminate(_:)), keyEquivalent: "q")
        status.menu = menu
    }

    private func ready(_ address: Addon) {
        guard !quitting else { return }
        addon = address
        updateMenu()
        guard address.changed else { return }
        let alert = NSAlert()
        alert.messageText = "StreamEast is ready at a new address"
        alert.informativeText = "The previous address was in use. Choose Install in Stremio to use the new address."
        alert.addButton(withTitle: "Open in Stremio")
        alert.addButton(withTitle: "Later")
        if alert.runModal() == .alertFirstButtonReturn { openStremio() }
    }

    private func failed(_ reason: String) {
        guard !quitting else { return }
        let alert = NSAlert()
        alert.messageText = addon == nil ? "StreamEast couldn’t start" : "StreamEast stopped"
        alert.informativeText = reason
        alert.runModal()
        NSApp.terminate(nil)
    }

    @objc private func copyURL() {
        guard let addon else { return }
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(addon.manifest, forType: .string)
    }

    @objc private func openStremio() {
        guard let addon else { return }
        if !NSWorkspace.shared.open(addon.installURL) { copyURL() }
    }

    func applicationWillTerminate(_ notification: Notification) {
        quitting = true
        helper.stop()
    }
}
