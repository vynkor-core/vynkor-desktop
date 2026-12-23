#if SNAPSHOT
    import AppKit
    import SwiftUI

    /// Draws the launcher's windows into PNG files, for a look without a screen:
    /// `snapshot.sh` builds with -D SNAPSHOT. Never part of the app.
    func renderSnapshots(to directory: String) {
        _ = NSApplication.shared
        if let icon = CommandLine.arguments.first(where: { $0.hasSuffix(".icns") }).flatMap(NSImage.init(contentsOfFile:)) {
            NSApp.applicationIconImage = icon
        }
        let folder = URL(fileURLWithPath: directory)
        func save<V: View>(_ name: String, _ view: V) {
            for (suffix, look) in [("light", NSAppearance.Name.aqua), ("dark", .darkAqua)] {
                let window = makeWindow(name, view)
                window.appearance = NSAppearance(named: look)
                window.orderFrontRegardless()
                RunLoop.main.run(until: Date().addingTimeInterval(0.6))
                guard let content = window.contentView,
                      let bitmap = content.bitmapImageRepForCachingDisplay(in: content.bounds) else { continue }
                content.cacheDisplay(in: content.bounds, to: bitmap)
                try? bitmap.representation(using: .png, properties: [:])?
                    .write(to: folder.appendingPathComponent("\(name)-\(suffix).png"))
                window.orderOut(nil)
            }
        }
        save("welcome", SetupView(model: SetupModel()))
        let connect = SetupModel()
        connect.page = .connect
        connect.link = "vynkor://pair?d=example"
        connect.error = tr("The link has expired. Make a new one.", "Срок ссылки истёк. Создайте новую.")
        save("connect", SetupView(model: connect))
        let permissions = PermissionsModel()
        permissions.states = [.microphone: .allowed, .notifications: .allowed, .accessibility: .notAsked,
                              .screen: .denied, .automation: .unknown, .bluetooth: .allowed, .location: .notAsked]
        save("permissions", PermissionsView(model: permissions))
        let mark = menuBarMark()
        let large = NSImage(size: NSSize(width: 144, height: 144), flipped: false) { rect in
            NSColor.white.setFill()
            rect.fill()
            mark.draw(in: rect)
            return true
        }
        if let data = large.tiffRepresentation, let bitmap = NSBitmapImageRep(data: data) {
            try? bitmap.representation(using: .png, properties: [:])?.write(to: folder.appendingPathComponent("mark.png"))
        }
        for text in ["SUPER+ALT+space", "SHIFT+ALT+space", "CTRL+F9", "F13", "v", "SUPER+nope"] {
            print(text, "->", Shortcut(text)?.title ?? "refused")
        }
        exit(0)
    }
#endif
