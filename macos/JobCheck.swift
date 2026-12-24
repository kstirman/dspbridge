// Optional integration fixture. Jobs use random labels, a temporary directory
// outside LaunchAgents and loopback only. The real app's jobs are never touched.
import Foundation

@main
struct JobCheck {
    static func main() throws {
        let args = CommandLine.arguments
        guard args.count == 5, let id = UUID(uuidString: args[3]) else { throw Failure("Invalid fixture") }
        let root = URL(fileURLWithPath: args[2])
        let bridge = Bridge(binary: URL(fileURLWithPath: args[1]), root: root,
                            agents: root.appendingPathComponent("test-jobs"),
                            label: "io.github.kstirman.dspbridge.test." + id.uuidString)
        switch args[4] {
        case "enable":
            let config = try bridge.run(["desktop", "show"])
            guard config.hasPrefix("127.0.0.1:"), config.contains("\t127.0.0.1\tuuid:fixture\t") else {
                throw Failure("Expected loopback fixture")
            }
            try bridge.enable(filtered: true)
        case "disable": try bridge.disable()
        default: throw Failure("Invalid action")
        }
    }
}
