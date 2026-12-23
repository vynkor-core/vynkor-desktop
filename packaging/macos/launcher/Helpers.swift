import AppKit
import UserNotifications

/// The core and the plugins call this executable for what macOS grants to the
/// app bundle: notifications, the clipboard and the Trash. Texts come on stdin
/// and never become command-line arguments.
func runHelper(_ args: [String]) {
    switch args.first {
    case "--deliver-notification": deliverNotification()
    case "--read-clipboard-text":
        if let text = NSPasteboard.general.string(forType: .string) {
            FileHandle.standardOutput.write(Data(text.utf8))
        }
        exit(0)
    case "--write-clipboard-text":
        let data = FileHandle.standardInput.readDataToEndOfFile()
        guard let text = String(data: data, encoding: .utf8), !text.isEmpty else { exit(1) }
        let board = NSPasteboard.general
        board.clearContents()
        exit(board.setString(text, forType: .string) ? 0 : 1)
    case "--trash-item":
        guard args.count == 2, args[1].hasPrefix("/"), args[1] != "/" else { exit(2) }
        do {
            try FileManager.default.trashItem(at: URL(fileURLWithPath: args[1]), resultingItemURL: nil)
            exit(0)
        } catch {
            FileHandle.standardError.write(Data(error.localizedDescription.utf8))
            exit(1)
        }
    default: return
    }
}

private func deliverNotification() -> Never {
    let input = FileHandle.standardInput.readDataToEndOfFile()
    guard let body = try? JSONSerialization.jsonObject(with: input) as? [String: String],
          let title = body["title"], let message = body["body"] else { exit(1) }
    let center = UNUserNotificationCenter.current()
    center.getNotificationSettings { settings in
        guard [.authorized, .provisional].contains(settings.authorizationStatus) else { exit(2) }
        let content = UNMutableNotificationContent()
        content.title = title
        content.body = message
        center.add(UNNotificationRequest(identifier: UUID().uuidString, content: content, trigger: nil)) {
            error in exit(error == nil ? 0 : 1)
        }
    }
    DispatchQueue.global().asyncAfter(deadline: .now() + 5) { exit(1) }
    dispatchMain()
}
