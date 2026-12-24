import AppKit
import ServiceManagement

/// The app that Finder sees: menu bar, setup, permissions and the global
/// shortcut. The assistant itself is `vynkor-desktop`, a child of this process.
final class Launcher: NSObject, NSApplicationDelegate, NSMenuDelegate, NSWindowDelegate {
    private let core = Core()
    private let setup = SetupModel()
    private let permissions = PermissionsModel()

    private var setupWindow: NSWindow?
    private var permissionsWindow: NSWindow?

    private var statusItem: NSStatusItem!
    private let healthItem = NSMenuItem()
    private let talkItem = NSMenuItem()
    private let shortcutItem = NSMenuItem()
    private let loginItem = NSMenuItem()

    private var terminateSignal: DispatchSourceSignal?
    private var launched = false
    private var quitting = false
    private var pendingLink: String?
    private var report: (health: String, text: String)?

    private var trigger = "SHIFT+ALT+space"
    private var hotKey: HotKey?
    private var recording = false
    private var pressedAt = Date.distantPast
    private var recordingLimit: Timer?

    // MARK: Start and stop

    func applicationDidFinishLaunching(_ notification: Notification) {
        NSApp.mainMenu = editingMenu()
        createMenu()
        setup.connect = { [weak self] in self?.pair($0) }
        setup.becomeHost = { [weak self] in self?.becomeHost() }
        NSWorkspace.shared.notificationCenter.addObserver(
            self, selector: #selector(willSleep), name: NSWorkspace.willSleepNotification, object: nil)
        // `kill` and some updaters send SIGTERM: leave the same way as Quit
        signal(SIGTERM, SIG_IGN)
        let source = DispatchSource.makeSignalSource(signal: SIGTERM, queue: .main)
        // not from this block: terminate() waits for the core in a nested run
        // loop, and the main queue delivers nothing until its block returns
        source.setEventHandler { RunLoop.main.perform { NSApp.terminate(nil) } }
        source.resume()
        terminateSignal = source
        launched = true
        // opened by macOS at login: no window over the desktop
        let event = NSAppleEventManager.shared().currentAppleEvent
        let atLogin = event?.paramDescriptor(forKeyword: keyAEPropData)?.enumCodeValue == keyAELaunchedAsLogInItem
        if let link = pendingLink {
            pendingLink = nil
            offer(link)
        } else {
            begin(window: !atLogin)
        }
    }

    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows: Bool) -> Bool {
        openVynkor()
        return false
    }

    func application(_ application: NSApplication, open urls: [URL]) {
        guard let link = urls.map(\.absoluteString).first(where: SetupModel.isPairingLink) else { return }
        if launched { offer(link) } else { pendingLink = link }
    }

    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        quitting = true
        cancelRecording()
        hotKey = nil
        guard core.isRunning else { return .terminateNow }
        core.stop()
        // a core that hangs must not hold up a logout
        DispatchQueue.main.asyncAfter(deadline: .now() + 15) { [core] in core.kill() }
        return .terminateLater
    }

    /// Starts the core if this Mac is set up, else shows how to set it up.
    private func begin(window: Bool) {
        core.command(["mac-pair-state"]) { [weak self] ok, output, error in
            guard let self, !self.quitting else { return }
            let line = output.split(whereSeparator: \.isNewline).last.map(String.init) ?? ""
            guard ok, let role = Role(rawValue: line) else {
                self.show(tr("Vynkor could not read its settings.", "Vynkor не смог прочитать настройки."), error)
                return
            }
            self.setup.role = role
            self.permissions.showsPlugins = role != .paired
            if role == .unpaired { self.showSetup() } else { self.start(window: window) }
        }
    }

    private func start(window: Bool) {
        let started = core.start(window: window) { [weak self] in
            self?.apply($0)
        } stopped: { [weak self] failure in
            guard let self else { return }
            self.report = nil
            self.recording = false
            self.refresh()
            if self.quitting {
                NSApp.reply(toApplicationShouldTerminate: true)
            } else if let failure {
                self.show(tr("Vynkor stopped.", "Vynkor остановился."), failure)
            }
        }
        if !started {
            show(tr("Vynkor could not start.", "Vynkor не запустился."),
                 tr("Reinstall the app and try again.", "Переустановите приложение и попробуйте снова."))
        }
        refresh()
        setHotKey()
    }

    @objc private func openVynkor() {
        guard !quitting else { return }
        if core.isRunning {
            core.command(["ctl", "show-window"])
        } else if setupWindow?.isVisible == true {
            showSetup()
        } else {
            begin(window: true)
        }
    }

    private func apply(_ update: CoreReport) {
        if let health = update.health { report = (health, update.text ?? "") }
        if let shortcut = update.shortcut, shortcut != trigger {
            trigger = shortcut
            setHotKey()
        }
        refresh()
    }

    // MARK: Setup

    @objc private func showSetup() {
        setup.error = nil
        let window = setupWindow ?? makeWindow("Vynkor", SetupView(model: setup))
        if setupWindow == nil { window.delegate = self }
        setupWindow = window
        NSApp.activate(ignoringOtherApps: true)
        window.makeKeyAndOrderFront(nil)
    }

    /// A link opened from a browser fills the form. Any page can open one, so
    /// joining still takes a click here.
    private func offer(_ link: String) {
        guard !setup.busy else { return }
        setup.link = link
        setup.page = .connect
        showSetup()
        refreshRole()
    }

    private func pair(_ link: String) {
        guard !setup.busy, !quitting else { return }
        setup.busy = true
        core.command(["join", "--name", Host.current().localizedName ?? "Mac"], input: link) {
            [weak self] ok, _, error in
            guard let self else { return }
            self.setup.busy = false
            if ok {
                self.setup.link = ""
                self.finishSetup()
            } else {
                self.setup.error = error.isEmpty
                    ? tr("Could not connect. Make a new link and try again.",
                         "Не удалось подключиться. Создайте новую ссылку и попробуйте снова.") : error
            }
        }
    }

    private func becomeHost() {
        guard !setup.busy, !quitting else { return }
        guard setup.role != .host else {
            finishSetup()
            return
        }
        setup.busy = true
        core.command(["mac-start-host"]) { [weak self] ok, _, error in
            guard let self else { return }
            self.setup.busy = false
            if ok { self.finishSetup() } else {
                self.setup.error = error.isEmpty
                    ? tr("Could not save the settings.", "Не удалось сохранить настройки.") : error
            }
        }
    }

    /// A running core restarts itself after either change; a stopped one starts.
    private func finishSetup() {
        setupWindow?.close()
        setup.page = .choose
        if core.isRunning { refreshRole() } else { begin(window: true) }
    }

    private func refreshRole() {
        core.command(["mac-pair-state"]) { [weak self] ok, output, _ in
            let line = output.split(whereSeparator: \.isNewline).last.map(String.init) ?? ""
            guard let self, ok, let role = Role(rawValue: line) else { return }
            self.setup.role = role
            self.permissions.showsPlugins = role != .paired
        }
    }

    func windowWillClose(_ notification: Notification) {
        if (notification.object as? NSWindow) === permissionsWindow { permissions.watch(false) }
        if (notification.object as? NSWindow) === setupWindow, !setup.busy {
            setup.link = ""
            setup.page = .choose
        }
    }

    // MARK: Menu bar

    private func createMenu() {
        statusItem = NSStatusBar.system.statusItem(withLength: NSStatusItem.squareLength)
        statusItem.button?.image = menuBarMark()
        let menu = NSMenu()
        menu.autoenablesItems = false
        menu.delegate = self
        func add(_ item: NSMenuItem, _ title: String, _ action: Selector, _ symbol: String? = nil, key: String = "") {
            item.title = title
            item.action = action
            item.target = self
            item.keyEquivalent = key
            item.image = symbol.flatMap { NSImage(systemSymbolName: $0, accessibilityDescription: nil) }
            menu.addItem(item)
        }
        healthItem.isEnabled = false
        menu.addItem(healthItem)
        menu.addItem(.separator())
        add(NSMenuItem(), tr("Open Vynkor", "Открыть Vynkor"), #selector(openVynkor), "macwindow", key: "o")
        add(talkItem, "", #selector(toggleTalk), "mic")
        menu.addItem(.separator())
        add(shortcutItem, "", #selector(toggleShortcut))
        add(loginItem, tr("Open at Login", "Открывать при входе"), #selector(toggleLoginItem))
        menu.addItem(.separator())
        add(NSMenuItem(), tr("How This Mac Is Used…", "Как используется этот Mac…"), #selector(showSetup), "laptopcomputer")
        add(NSMenuItem(), tr("Permissions…", "Разрешения…"), #selector(showPermissions), "hand.raised")
        add(NSMenuItem(), tr("Show Log", "Показать журнал"), #selector(showLog), "doc.text")
        menu.addItem(.separator())
        let quit = NSMenuItem(title: tr("Quit Vynkor", "Завершить Vynkor"),
                              action: #selector(NSApplication.terminate(_:)), keyEquivalent: "q")
        quit.target = NSApp
        menu.addItem(quit)
        statusItem.menu = menu
        refresh()
    }

    /// A menu bar app shows no main menu, but ⌘V in its windows comes from one.
    private func editingMenu() -> NSMenu {
        let edit = NSMenu(title: "Edit")
        edit.addItem(withTitle: "Undo", action: Selector(("undo:")), keyEquivalent: "z")
        edit.addItem(withTitle: "Cut", action: #selector(NSText.cut(_:)), keyEquivalent: "x")
        edit.addItem(withTitle: "Copy", action: #selector(NSText.copy(_:)), keyEquivalent: "c")
        edit.addItem(withTitle: "Paste", action: #selector(NSText.paste(_:)), keyEquivalent: "v")
        edit.addItem(withTitle: "Select All", action: #selector(NSText.selectAll(_:)), keyEquivalent: "a")
        edit.addItem(withTitle: "Close", action: #selector(NSWindow.performClose(_:)), keyEquivalent: "w")
        let item = NSMenuItem()
        item.submenu = edit
        let main = NSMenu()
        main.addItem(item)
        return main
    }

    func menuWillOpen(_ menu: NSMenu) { refresh() }

    private func refresh() {
        let (title, color): (String, NSColor)
        switch report?.health {
        case "ok": (title, color) = (tr("Vynkor is ready", "Vynkor готов"), .systemGreen)
        case "connecting": (title, color) = (tr("Connecting…", "Подключение…"), .systemOrange)
        case "down": (title, color) = (tr("No connection", "Нет связи"), .systemRed)
        default:
            (title, color) = core.isRunning
                ? (tr("Starting…", "Запуск…"), .systemOrange)
                : (tr("Vynkor is not running", "Vynkor не запущен"), .systemGray)
        }
        healthItem.title = title
        healthItem.image = statusDot(color)
        healthItem.toolTip = report?.text
        statusItem.button?.toolTip = report.map { $0.text.isEmpty ? title : $0.text } ?? title
        statusItem.button?.appearsDisabled = report?.health != "ok"
        statusItem.button?.contentTintColor = recording ? .systemRed : nil

        talkItem.title = recording ? tr("Stop Listening", "Закончить запись") : tr("Talk", "Говорить")
        talkItem.isEnabled = core.isRunning
        let name = Shortcut(trigger)?.title ?? trigger
        shortcutItem.title = tr("Hold \(name) to Talk", "Говорить, удерживая \(name)")
        shortcutItem.state = hotKey == nil ? .off : .on
        let login = SMAppService.mainApp.status
        loginItem.state = login == .enabled ? .on : login == .requiresApproval ? .mixed : .off
    }

    @objc private func showPermissions() {
        let window = permissionsWindow
            ?? makeWindow(tr("Permissions", "Разрешения"), PermissionsView(model: permissions))
        if permissionsWindow == nil { window.delegate = self }
        permissionsWindow = window
        permissions.watch(true)
        NSApp.activate(ignoringOtherApps: true)
        window.makeKeyAndOrderFront(nil)
    }

    @objc private func showLog() {
        let files = FileManager.default
        if files.fileExists(atPath: Core.log.path) {
            NSWorkspace.shared.activateFileViewerSelecting([Core.log])
        } else {
            show(tr("There is no log yet.", "Журнала пока нет."), "")
        }
    }

    @objc private func toggleLoginItem() {
        let service = SMAppService.mainApp
        do {
            switch service.status {
            case .enabled: try service.unregister()
            case .requiresApproval: SMAppService.openSystemSettingsLoginItems()
            default:
                try service.register()
                if service.status == .requiresApproval { SMAppService.openSystemSettingsLoginItems() }
            }
        } catch {
            show(tr("Could not change the login item.", "Не удалось изменить объект входа."),
                 error.localizedDescription)
        }
        refresh()
    }

    private func show(_ title: String, _ text: String) {
        let alert = NSAlert()
        alert.messageText = title
        alert.informativeText = text
        NSApp.activate(ignoringOtherApps: true)
        alert.runModal()
    }

    // MARK: Push to talk

    private static let shortcutOff = "shortcutOff"

    private func setHotKey() {
        hotKey = nil
        cancelRecording()
        if !UserDefaults.standard.bool(forKey: Launcher.shortcutOff), let shortcut = Shortcut(trigger) {
            hotKey = HotKey(shortcut) { [weak self] pressed in self?.key(pressed) }
        }
        refresh()
    }

    @objc private func toggleShortcut() {
        let turnOn = hotKey == nil
        UserDefaults.standard.set(!turnOn, forKey: Launcher.shortcutOff)
        setHotKey()
        if turnOn, hotKey == nil {
            show(tr("The shortcut \(trigger) cannot be used.", "Сочетание \(trigger) использовать нельзя."),
                 tr("Another app may hold it. Choose a different one in Vynkor: Settings, Shortcuts.",
                    "Возможно, его заняло другое приложение. Выберите другое в Vynkor: «Настройки», «Сочетания клавиш»."))
        }
    }

    /// Hold to talk; a short tap keeps listening until the next press.
    private func key(_ pressed: Bool) {
        if pressed {
            if recording { record(false) } else {
                pressedAt = Date()
                record(true)
            }
        } else if recording, Date().timeIntervalSince(pressedAt) > 0.3 {
            record(false)
        }
    }

    @objc private func toggleTalk() { record(!recording) }

    private func record(_ start: Bool) {
        guard start != recording, core.isRunning, !quitting else { return }
        recording = start
        recordingLimit?.invalidate()
        recordingLimit = start
            ? Timer.scheduledTimer(withTimeInterval: 60, repeats: false) { [weak self] _ in self?.record(false) }
            : nil
        core.command(["ctl", "ptt", start ? "start" : "stop"]) { [weak self] ok, _, _ in
            guard let self, start, !ok else { return }
            self.recording = false
            self.recordingLimit?.invalidate()
            self.refresh()
        }
        refresh()
    }

    @objc private func willSleep() { cancelRecording() }

    private func cancelRecording() {
        guard recording else { return }
        recording = false
        recordingLimit?.invalidate()
        core.command(["ctl", "ptt", "cancel"])
        refresh()
    }
}
