import Carbon
import Foundation

/// A global shortcut written as in the settings, for example `SHIFT+ALT+space`.
struct Shortcut: Equatable {
    let key: UInt32
    let modifiers: UInt32
    /// how macOS writes it: ⇧⌥Space
    let title: String

    init?(_ trigger: String) {
        var modifiers = 0
        var key: (code: Int, title: String)?
        for part in trigger.split(separator: "+") {
            let name = part.trimmingCharacters(in: .whitespaces).lowercased()
            switch name {
            case "super", "cmd", "command", "meta", "win", "logo": modifiers |= cmdKey
            case "alt", "opt", "option": modifiers |= optionKey
            case "ctrl", "control": modifiers |= controlKey
            case "shift": modifiers |= shiftKey
            default:
                guard key == nil, let found = Shortcut.keys[name] else { return nil }
                key = found
            }
        }
        guard let key else { return nil }
        // a bare letter would stop working in every other app
        guard modifiers & (cmdKey | optionKey | controlKey) != 0 || Shortcut.isFunctionKey(key.title) else {
            return nil
        }
        self.key = UInt32(key.code)
        self.modifiers = UInt32(modifiers)
        let marks = [(controlKey, "⌃"), (optionKey, "⌥"), (shiftKey, "⇧"), (cmdKey, "⌘")]
        title = marks.filter { modifiers & $0.0 != 0 }.map(\.1).joined() + key.title
    }

    private static func isFunctionKey(_ title: String) -> Bool {
        title.count > 1 && title.hasPrefix("F") && Int(title.dropFirst()) != nil
    }

    private static let keys: [String: (code: Int, title: String)] = {
        var keys: [String: (code: Int, title: String)] = [
            "space": (kVK_Space, "Space"), "tab": (kVK_Tab, "⇥"),
            "return": (kVK_Return, "↩"), "enter": (kVK_Return, "↩"),
            "left": (kVK_LeftArrow, "←"), "right": (kVK_RightArrow, "→"),
            "up": (kVK_UpArrow, "↑"), "down": (kVK_DownArrow, "↓"),
            "home": (kVK_Home, "↖"), "end": (kVK_End, "↘"),
            "pageup": (kVK_PageUp, "⇞"), "pagedown": (kVK_PageDown, "⇟"),
            "grave": (kVK_ANSI_Grave, "`"), "`": (kVK_ANSI_Grave, "`"),
            "minus": (kVK_ANSI_Minus, "-"), "equal": (kVK_ANSI_Equal, "="),
            "comma": (kVK_ANSI_Comma, ","), "period": (kVK_ANSI_Period, "."),
            "slash": (kVK_ANSI_Slash, "/"), "semicolon": (kVK_ANSI_Semicolon, ";")
        ]
        let letters = [
            "a": kVK_ANSI_A, "b": kVK_ANSI_B, "c": kVK_ANSI_C, "d": kVK_ANSI_D, "e": kVK_ANSI_E,
            "f": kVK_ANSI_F, "g": kVK_ANSI_G, "h": kVK_ANSI_H, "i": kVK_ANSI_I, "j": kVK_ANSI_J,
            "k": kVK_ANSI_K, "l": kVK_ANSI_L, "m": kVK_ANSI_M, "n": kVK_ANSI_N, "o": kVK_ANSI_O,
            "p": kVK_ANSI_P, "q": kVK_ANSI_Q, "r": kVK_ANSI_R, "s": kVK_ANSI_S, "t": kVK_ANSI_T,
            "u": kVK_ANSI_U, "v": kVK_ANSI_V, "w": kVK_ANSI_W, "x": kVK_ANSI_X, "y": kVK_ANSI_Y,
            "z": kVK_ANSI_Z, "0": kVK_ANSI_0, "1": kVK_ANSI_1, "2": kVK_ANSI_2, "3": kVK_ANSI_3,
            "4": kVK_ANSI_4, "5": kVK_ANSI_5, "6": kVK_ANSI_6, "7": kVK_ANSI_7, "8": kVK_ANSI_8,
            "9": kVK_ANSI_9
        ]
        for (name, code) in letters { keys[name] = (code, name.uppercased()) }
        let functions = [
            kVK_F1, kVK_F2, kVK_F3, kVK_F4, kVK_F5, kVK_F6, kVK_F7, kVK_F8, kVK_F9, kVK_F10,
            kVK_F11, kVK_F12, kVK_F13, kVK_F14, kVK_F15, kVK_F16, kVK_F17, kVK_F18, kVK_F19, kVK_F20
        ]
        for (index, code) in functions.enumerated() { keys["f\(index + 1)"] = (code, "F\(index + 1)") }
        return keys
    }()
}

/// One system-wide hot key. It needs no permission from the user.
final class HotKey {
    private var reference: EventHotKeyRef?
    private var handler: EventHandlerRef?
    private let action: (Bool) -> Void

    /// `action` gets true on press and false on release.
    init?(_ shortcut: Shortcut, action: @escaping (Bool) -> Void) {
        self.action = action
        let types = [
            EventTypeSpec(eventClass: OSType(kEventClassKeyboard), eventKind: UInt32(kEventHotKeyPressed)),
            EventTypeSpec(eventClass: OSType(kEventClassKeyboard), eventKind: UInt32(kEventHotKeyReleased))
        ]
        let installed = InstallEventHandler(GetApplicationEventTarget(), { _, event, data in
            guard let event, let data else { return OSStatus(eventNotHandledErr) }
            let hotKey = Unmanaged<HotKey>.fromOpaque(data).takeUnretainedValue()
            hotKey.action(GetEventKind(event) == UInt32(kEventHotKeyPressed))
            return noErr
        }, types.count, types, Unmanaged.passUnretained(self).toOpaque(), &handler)
        guard installed == noErr,
              RegisterEventHotKey(shortcut.key, shortcut.modifiers, EventHotKeyID(signature: 0x5659_4e4b, id: 1),
                                  GetApplicationEventTarget(), 0, &reference) == noErr
        else {
            remove()
            return nil
        }
    }

    func remove() {
        if let reference { UnregisterEventHotKey(reference) }
        if let handler { RemoveEventHandler(handler) }
        reference = nil
        handler = nil
    }

    deinit { remove() }
}
