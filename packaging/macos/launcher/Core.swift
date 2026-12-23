import Foundation

/// What the core reports over its stdout, one JSON object per line.
struct CoreReport: Decodable {
    var health: String?
    var text: String?
    var shortcut: String?

    static let prefix = "@vynkor "

    init?(line: String) {
        guard line.hasPrefix(CoreReport.prefix),
              let report = try? JSONDecoder().decode(
                  CoreReport.self, from: Data(line.dropFirst(CoreReport.prefix.count).utf8))
        else { return nil }
        self = report
    }
}

/// The running `vynkor-desktop` and short calls to it.
final class Core {
    static let binary = Bundle.main.executableURL!
        .deletingLastPathComponent().appendingPathComponent("vynkor-desktop")
    static let log = FileManager.default.urls(for: .libraryDirectory, in: .userDomainMask)[0]
        .appendingPathComponent("Logs/Vynkor/desktop.log")

    private let commands = DispatchQueue(label: "Vynkor launcher commands")
    private var process: Process?
    /// the last thing the core said on stderr: why it stopped
    private var lastError = ""

    var isRunning: Bool { process?.isRunning == true }

    /// Runs one command off the main thread, in order, and answers on it.
    /// `input` goes to stdin: a pairing link is a credential and must not show
    /// in the process list. Nothing of the call is logged.
    func command(_ args: [String], input: String? = nil,
                 then done: @escaping (_ ok: Bool, _ output: String, _ error: String) -> Void = { _, _, _ in }) {
        commands.async {
            let process = Process()
            process.executableURL = Core.binary
            process.arguments = args
            process.environment = Core.environment
            let output = Pipe(), error = Pipe(), source = Pipe()
            process.standardOutput = output
            process.standardError = error
            process.standardInput = source
            var result = (false, "", "")
            do {
                try process.run()
                if let input { try? source.fileHandleForWriting.write(contentsOf: Data((input + "\n").utf8)) }
                try? source.fileHandleForWriting.close()
                // both answers are far below a pipe's buffer, so reading in turn is safe
                let out = output.fileHandleForReading.readDataToEndOfFile()
                let err = error.fileHandleForReading.readDataToEndOfFile()
                process.waitUntilExit()
                result = (process.terminationStatus == 0, String(decoding: out, as: UTF8.self),
                          String(decoding: err, as: UTF8.self).trimmingCharacters(in: .whitespacesAndNewlines))
            } catch {}
            DispatchQueue.main.async { done(result.0, result.1, result.2) }
        }
    }

    /// `window` also opens the app's window. `stopped` gets nil after a clean exit.
    func start(window: Bool, report: @escaping (CoreReport) -> Void,
               stopped: @escaping (_ failure: String?) -> Void) -> Bool {
        guard !isRunning else { return true }
        let process = Process()
        process.executableURL = Core.binary
        process.arguments = [window ? "open" : "run"]
        process.environment = Core.environment
        process.standardInput = FileHandle.nullDevice
        let log = Core.openLog()
        lastError = ""
        let output = Pipe(), error = Pipe()
        process.standardOutput = output
        process.standardError = error
        Core.readLines(output) { line in
            if let parsed = CoreReport(line: line) { report(parsed) } else { log?.write(line) }
        }
        Core.readLines(error) { [weak self] line in
            log?.write(line)
            if !line.trimmingCharacters(in: .whitespaces).isEmpty { self?.lastError = line }
        }
        process.terminationHandler = { [weak self] ended in
            // the last lines of stderr are delivered before this block runs
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.2) {
                guard let self, self.process === ended else { return }
                self.process = nil
                let failed = ended.terminationStatus != 0
                stopped(failed ? self.lastError.replacingOccurrences(of: "Error: ", with: "") : nil)
            }
        }
        do { try process.run() } catch { return false }
        self.process = process
        return true
    }

    /// Asks the core to stop; `stopped` of `start` follows.
    func stop() { process?.terminate() }

    func kill() {
        if let process, process.isRunning { Darwin.kill(process.processIdentifier, SIGKILL) }
    }

    private static var environment: [String: String] {
        var env = ProcessInfo.processInfo.environment
        if let launcher = Bundle.main.executableURL?.path {
            env["VYNKOR_MAC_LAUNCHER"] = "1"
            env["VYNKOR_MAC_NOTIFICATION_HELPER"] = launcher
            env["VYNKOR_MAC_DESKTOP_HELPER"] = launcher
        }
        if env["LANG", default: ""].isEmpty { env["LANG"] = Language.locale }
        return env
    }

    private static func readLines(_ pipe: Pipe, _ line: @escaping (String) -> Void) {
        var pending = Data()
        pipe.fileHandleForReading.readabilityHandler = { handle in
            let data = handle.availableData
            if data.isEmpty { handle.readabilityHandler = nil }
            pending.append(data)
            while let end = pending.firstIndex(of: 0x0A) {
                let text = String(decoding: pending[pending.startIndex..<end], as: UTF8.self)
                pending = Data(pending[pending.index(after: end)...])
                DispatchQueue.main.async { line(text) }
            }
        }
    }

    private static func openLog() -> LogFile? { LogFile(log) }
}

/// The log of the current run and the one before it. Used on the main thread.
private final class LogFile {
    private let handle: FileHandle
    private var size = 0
    private static let limit = 8 << 20

    init?(_ url: URL) {
        let files = FileManager.default
        try? files.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
        let previous = url.deletingPathExtension().appendingPathExtension("previous.log")
        try? files.removeItem(at: previous)
        try? files.moveItem(at: url, to: previous)
        guard files.createFile(atPath: url.path, contents: nil, attributes: [.posixPermissions: 0o600]),
              let handle = try? FileHandle(forWritingTo: url) else { return nil }
        self.handle = handle
    }

    func write(_ line: String) {
        guard size < LogFile.limit else { return }
        let data = Data((line + "\n").utf8)
        size += data.count
        try? handle.write(contentsOf: data)
    }
}
