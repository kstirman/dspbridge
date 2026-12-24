import Foundation

struct Failure: LocalizedError {
    let message: String
    init(_ message: String) { self.message = message }
    var errorDescription: String? { message }
}

// This client only manages the two per-user jobs. The audio path stays in Rust.
struct Bridge {
    let binary: URL
    let root: URL
    let agents: URL
    let label: String
    private let domain = "gui/\(getuid())"
    private let files = FileManager.default

    init(binary: URL, root: URL, agents: URL, label: String) {
        self.binary = binary
        self.root = root
        self.agents = agents
        self.label = label
    }

    static var local: Bridge {
        let library = FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent("Library")
        return Bridge(binary: Bundle.main.bundleURL.appendingPathComponent("Contents/Helpers/dspbridge"),
                      root: library.appendingPathComponent("Application Support/DSPBridge"),
                      agents: library.appendingPathComponent("LaunchAgents"), label: "io.github.kstirman.dspbridge")
    }

    private func call(_ executable: URL, _ args: [String]) throws -> String {
        let job = Process(), pipe = Pipe()
        job.executableURL = executable
        job.arguments = args
        job.standardOutput = pipe
        job.standardError = pipe
        try job.run()
        let data = pipe.fileHandleForReading.readDataToEndOfFile()
        job.waitUntilExit()
        let text = String(decoding: data, as: UTF8.self).trimmingCharacters(in: .newlines)
        guard job.terminationStatus == 0 else {
            throw Failure(text.isEmpty ? "Command failed (\(job.terminationStatus))" : String(text.prefix(600)))
        }
        return text
    }

    var config: String { root.appendingPathComponent("dspbridge.toml").path }

    @discardableResult
    func run(_ args: [String]) throws -> String {
        try files.createDirectory(at: root, withIntermediateDirectories: true,
                                  attributes: [.posixPermissions: 0o700])
        return try call(binary, ["--config", config] + args)
    }

    private func plist(_ mode: String) -> URL {
        agents.appendingPathComponent("\(label).\(mode).plist")
    }

    var enabled: Bool {
        ["off", "on"].contains { files.fileExists(atPath: plist($0).path) }
    }

    private func arguments(_ mode: String) -> [String] { [binary.path, "--config", config, "run", mode] }

    private func launch(_ args: String...) throws {
        _ = try call(URL(fileURLWithPath: "/bin/launchctl"), args)
    }

    func disable() throws {
        for mode in ["on", "off"] where files.fileExists(atPath: plist(mode).path) {
            let url = plist(mode), name = "\(label).\(mode)"
            let data = try Data(contentsOf: url)
            let record = try PropertyListSerialization.propertyList(from: data, format: nil) as? [String: Any]
            guard record?["Label"] as? String == name,
                  record?["ProgramArguments"] as? [String] == arguments(mode) else {
                throw Failure("Unrecognized job. Check the installed app path in \(url.path).")
            }
            let target = "\(domain)/\(name)"
            if (try? launch("print", target)) != nil { try launch("bootout", target) }
            try files.removeItem(at: url)
        }
    }

    func enable(filtered: Bool) throws {
        guard !enabled else { throw Failure("Disable existing jobs first.") }
        guard !binary.path.contains("/AppTranslocation/"), !binary.path.hasPrefix("/Volumes/") else {
            throw Failure("Copy DSPBridge to Applications and open that copy first.")
        }
        try run(["config", "validate"])
        try files.createDirectory(at: agents, withIntermediateDirectories: true)
        let modes = filtered ? ["off", "on"] : ["off"]
        var installed = [URL]()
        do {
            for mode in modes {
                let url = plist(mode), name = "\(label).\(mode)"
                guard (try? launch("print", "\(domain)/\(name)")) == nil else {
                    throw Failure("A job with this name is already loaded.")
                }
                let record: [String: Any] = [
                    "Label": name, "ProgramArguments": arguments(mode),
                    "KeepAlive": true, "ThrottleInterval": 30, "Umask": 0o077
                ]
                let data = try PropertyListSerialization.data(fromPropertyList: record, format: .xml, options: 0)
                try data.write(to: url, options: .withoutOverwriting)
                installed.append(url)
                try launch("bootstrap", domain, url.path)
            }
        } catch {
            for url in installed.reversed() {
                try? launch("bootout", domain, url.path)
                try? files.removeItem(at: url)
            }
            throw error
        }
    }
}
