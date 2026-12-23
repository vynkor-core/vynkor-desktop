import AppKit
import AVFoundation
import CoreBluetooth
import CoreLocation
import SwiftUI
import UserNotifications

/// What macOS lets Vynkor do. Plugins are children of this app, so macOS asks
/// for and lists all of it under the name Vynkor.
enum Permission: String, CaseIterable, Identifiable {
    case microphone, notifications, accessibility, screen, automation, bluetooth, location

    enum State { case allowed, denied, notAsked, unknown }

    var id: String { rawValue }

    static let voice: [Permission] = [.microphone, .notifications]
    static let plugins: [Permission] = [.accessibility, .screen, .automation, .bluetooth, .location]

    var title: String {
        switch self {
        case .microphone: return tr("Microphone", "Микрофон")
        case .notifications: return tr("Notifications", "Уведомления")
        case .accessibility: return tr("Accessibility", "Универсальный доступ")
        case .screen: return tr("Screen Recording", "Запись экрана")
        case .automation: return tr("Automation", "Автоматизация")
        case .bluetooth: return "Bluetooth"
        case .location: return tr("Location", "Геопозиция")
        }
    }

    var reason: String {
        switch self {
        case .microphone: return tr("To hear you while you talk to it.", "Чтобы слышать вас во время разговора.")
        case .notifications: return tr("Reminders and connection problems.", "Напоминания и проблемы со связью.")
        case .accessibility: return tr("Windows, typing and clicking for you.", "Окна, набор текста и нажатия за вас.")
        case .screen: return tr("Screenshots, recordings and text on screen.", "Снимки, записи и текст с экрана.")
        case .automation: return tr("Music and Spotify. macOS asks for each app.",
                                    "Музыка и Spotify. macOS спросит о каждом приложении.")
        case .bluetooth: return tr("Connecting your headphones and other devices.",
                                   "Подключение наушников и других устройств.")
        case .location: return tr("macOS hides Wi‑Fi names without it.", "Без неё macOS скрывает имена сетей Wi‑Fi.")
        }
    }

    var symbol: String {
        switch self {
        case .microphone: return "mic.fill"
        case .notifications: return "bell.fill"
        case .accessibility: return "accessibility"
        case .screen: return "rectangle.dashed.badge.record"
        case .automation: return "gearshape.2.fill"
        case .bluetooth: return "dot.radiowaves.left.and.right"
        case .location: return "location.fill"
        }
    }

    fileprivate var settingsURL: URL {
        let privacy = "x-apple.systempreferences:com.apple.preference.security?Privacy_"
        switch self {
        case .microphone: return URL(string: privacy + "Microphone")!
        case .notifications: return URL(string: "x-apple.systempreferences:com.apple.preference.notifications")!
        case .accessibility: return URL(string: privacy + "Accessibility")!
        case .screen: return URL(string: privacy + "ScreenCapture")!
        case .automation: return URL(string: privacy + "Automation")!
        case .bluetooth: return URL(string: privacy + "Bluetooth")!
        case .location: return URL(string: privacy + "LocationServices")!
        }
    }
}

final class PermissionsModel: NSObject, ObservableObject {
    @Published var states: [Permission: Permission.State] = [:]
    /// a client Mac runs no plugins of its own
    @Published var showsPlugins = true

    // kept alive while macOS shows their question
    private var bluetooth: CBCentralManager?
    private var location: CLLocationManager?
    private var timer: Timer?

    /// macOS sends no event when a switch changes, so an open window looks itself.
    func watch(_ on: Bool) {
        timer?.invalidate()
        timer = nil
        guard on else { return }
        refresh()
        timer = Timer.scheduledTimer(withTimeInterval: 1.5, repeats: true) { [weak self] _ in self?.refresh() }
    }

    func refresh() {
        var next = states
        switch AVCaptureDevice.authorizationStatus(for: .audio) {
        case .authorized: next[.microphone] = .allowed
        case .notDetermined: next[.microphone] = .notAsked
        default: next[.microphone] = .denied
        }
        // these two do not tell "refused" from "never asked"
        next[.accessibility] = AXIsProcessTrusted() ? .allowed : .notAsked
        next[.screen] = CGPreflightScreenCaptureAccess() ? .allowed : .notAsked
        next[.automation] = .unknown
        switch CBCentralManager.authorization {
        case .allowedAlways: next[.bluetooth] = .allowed
        case .notDetermined: next[.bluetooth] = .notAsked
        default: next[.bluetooth] = .denied
        }
        let manager = location ?? CLLocationManager()
        location = manager
        switch manager.authorizationStatus {
        case .authorizedAlways, .authorizedWhenInUse: next[.location] = .allowed
        case .notDetermined: next[.location] = .notAsked
        default: next[.location] = .denied
        }
        if next != states { states = next }
        UNUserNotificationCenter.current().getNotificationSettings { settings in
            let state: Permission.State
            switch settings.authorizationStatus {
            case .authorized, .provisional: state = .allowed
            case .notDetermined: state = .notAsked
            default: state = .denied
            }
            DispatchQueue.main.async {
                if self.states[.notifications] != state { self.states[.notifications] = state }
            }
        }
    }

    /// Asks once; after that only System Settings can change the answer.
    func request(_ permission: Permission) {
        guard states[permission] == .notAsked else {
            NSWorkspace.shared.open(permission.settingsURL)
            return
        }
        switch permission {
        case .microphone: AVCaptureDevice.requestAccess(for: .audio) { _ in }
        case .notifications:
            UNUserNotificationCenter.current().requestAuthorization(options: [.alert, .sound]) { _, _ in }
        case .accessibility:
            let prompt = kAXTrustedCheckOptionPrompt.takeUnretainedValue() as String
            _ = AXIsProcessTrustedWithOptions([prompt: true] as CFDictionary)
        case .screen:
            // macOS shows its question once and answers false at once afterwards
            if !CGRequestScreenCaptureAccess() { NSWorkspace.shared.open(permission.settingsURL) }
        case .bluetooth: bluetooth = CBCentralManager(delegate: nil, queue: nil)
        case .location: location?.requestWhenInUseAuthorization()
        case .automation: NSWorkspace.shared.open(permission.settingsURL)
        }
    }
}

struct PermissionsView: View {
    @ObservedObject var model: PermissionsModel

    var body: some View {
        VStack(alignment: .leading, spacing: 18) {
            VStack(alignment: .leading, spacing: 4) {
                Text(tr("Permissions", "Разрешения")).font(.system(size: 22, weight: .semibold))
                Text(tr("Nothing here is required. Allow what you want to use.",
                        "Ничего обязательного. Разрешите то, чем хотите пользоваться."))
                    .foregroundStyle(.secondary)
            }
            section(tr("Voice and reminders", "Голос и напоминания"), Permission.voice)
            if model.showsPlugins {
                section(tr("Plugins on this Mac", "Плагины на этом Mac"), Permission.plugins)
            }
        }
        .padding([.horizontal, .bottom], 24)
        .padding(.top, 10)
        .frame(width: 520)
        .fixedSize(horizontal: false, vertical: true)
        .background(Color(nsColor: .windowBackgroundColor).ignoresSafeArea())
    }

    private func section(_ title: String, _ items: [Permission]) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(title).font(.headline)
            Card {
                VStack(spacing: 10) {
                    ForEach(items) { item in
                        row(item)
                        if item != items.last { Divider().padding(.leading, 42) }
                    }
                }
            }
        }
    }

    private func row(_ item: Permission) -> some View {
        HStack(spacing: 12) {
            Badge(symbol: item.symbol)
            VStack(alignment: .leading, spacing: 1) {
                Text(item.title)
                Text(item.reason).font(.callout).foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
            Spacer(minLength: 8)
            switch model.states[item] ?? .unknown {
            case .allowed:
                Label(tr("Allowed", "Разрешено"), systemImage: "checkmark.circle.fill")
                    .foregroundStyle(.green)
                    .font(.callout)
            case .notAsked:
                Button(tr("Allow…", "Разрешить…")) { model.request(item) }
            case .denied, .unknown:
                Button(tr("Settings…", "Настройки…")) { model.request(item) }
            }
        }
    }
}
