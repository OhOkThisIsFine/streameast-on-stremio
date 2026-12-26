import AppKit

@main
@MainActor
final class AppDelegate: NSObject, NSApplicationDelegate {
    private let helper = MacHelper()
    private var addon: Addon?
    private var update: MacUpdate?
    private var installing = false
    private var quitting = false
    private var status: NSStatusItem!

    static func main() {
        let delegate = AppDelegate()
        NSApplication.shared.delegate = delegate
        withExtendedLifetime(delegate) { NSApplication.shared.run() }
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        status = NSStatusBar.system.statusItem(withLength: NSStatusItem.variableLength)
        updateMenu()

        guard let executable = Bundle.main.executableURL?.deletingLastPathComponent().appendingPathComponent("streameast") else {
            failed("Couldn’t locate the helper in StreamEast.app.")
            return
        }
        DispatchQueue.global().async { [helper] in
            let error = helper.run(executable: executable, update: { package in
                DispatchQueue.main.async {
                    self.update = package
                    self.updateMenu()
                }
            }) { address in
                DispatchQueue.main.async { self.ready(address) }
            }
            DispatchQueue.main.async { self.failed(error) }
        }
    }

    private func updateMenu() {
        status.button?.title = update == nil ? "StreamEast" : "StreamEast ↑"
        let menu = NSMenu()
        if addon == nil {
            menu.addItem(withTitle: "Starting StreamEast…", action: nil, keyEquivalent: "")
        } else {
            menu.addItem(withTitle: "Open in Stremio", action: #selector(openStremio), keyEquivalent: "o").target = self
            menu.addItem(withTitle: "Copy Add-on URL", action: #selector(copyURL), keyEquivalent: "c").target = self
        }
        menu.addItem(.separator())
        if installing {
            menu.addItem(withTitle: "Updating StreamEast…", action: nil, keyEquivalent: "")
            status.menu = menu
            return
        }
        if let update {
            menu.addItem(withTitle: "Install \(update.version) and Quit…", action: #selector(installUpdate), keyEquivalent: "").target = self
        }
        menu.addItem(withTitle: "Quit StreamEast", action: #selector(NSApplication.terminate(_:)), keyEquivalent: "q")
        status.menu = menu
    }

    private func currentOffer(_ package: MacUpdate) -> Bool {
        guard package.isNewer(than: Bundle.main.bundleURL) else {
            update = nil
            updateMenu()
            let alert = NSAlert()
            alert.messageText = "StreamEast couldn’t confirm this update is newer"
            alert.informativeText = "Reopen StreamEast to check for updates again."
            alert.runModal()
            return false
        }
        return true
    }

    @objc private func installUpdate() {
        guard let update, !installing, currentOffer(update) else { return }
        let alert = NSAlert()
        alert.messageText = "Install StreamEast \(update.version) and quit?"
        alert.informativeText = "This will stop playback. Wait until your game ends, then install and reopen StreamEast."
        alert.addButton(withTitle: "Install and Quit")
        alert.addButton(withTitle: "Later")
        guard alert.runModal() == .alertFirstButtonReturn else { return }

        installing = true
        updateMenu()
        let app = Bundle.main.bundleURL
        DispatchQueue.global().async {
            do {
                try update.install(over: app)
                DispatchQueue.main.async {
                    self.installing = false
                    NSApp.terminate(nil)
                }
            } catch {
                DispatchQueue.main.async { self.manualUpdate(update) }
            }
        }
    }

    private func manualUpdate(_ package: MacUpdate, confirmed: Bool = false) {
        DispatchQueue.global().async {
            let image = package.verifiedImage
            DispatchQueue.main.async {
                self.installing = false
                guard self.currentOffer(package) else { return }
                if image == nil { self.update = nil }
                self.updateMenu()
                if confirmed, let image {
                    NSWorkspace.shared.open(image)
                    return
                }
                let alert = NSAlert()
                alert.messageText = "StreamEast couldn’t install the update"
                guard image != nil else {
                    alert.informativeText = "The download couldn’t be verified. Reopen StreamEast to retry."
                    alert.runModal()
                    return
                }
                alert.informativeText = "You can open the disk image and drag StreamEast to Applications after quitting."
                alert.addButton(withTitle: "Open Disk Image")
                alert.addButton(withTitle: "Later")
                guard alert.runModal() == .alertFirstButtonReturn else { return }
                self.installing = true
                self.updateMenu()
                self.manualUpdate(package, confirmed: true)
            }
        }
    }

    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        installing ? .terminateCancel : .terminateNow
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
