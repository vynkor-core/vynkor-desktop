import AppKit

// Helper calls from the core and its plugins; each one exits.
runHelper(Array(CommandLine.arguments.dropFirst()))

#if SNAPSHOT
    renderSnapshots(to: CommandLine.arguments.last ?? ".")
#else
    // A pairing process that exits before reading stdin must not kill the launcher.
    signal(SIGPIPE, SIG_IGN)
    let app = NSApplication.shared
    let launcher = Launcher()
    app.delegate = launcher
    app.setActivationPolicy(.accessory)
    app.run()
#endif
