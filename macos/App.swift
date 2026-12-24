import SwiftUI

@main
struct DSPBridgeApp: App {
    init() { umask(0o077) }

    var body: some Scene {
        Window("DSPBridge", id: "setup") {
            Setup().frame(width: 590).fixedSize(horizontal: false, vertical: true)
        }.windowResizability(.contentSize)
    }
}

struct Setup: View {
    private let bridge = Bridge.local
    @State private var target = ""
    @State private var ip = ""
    @State private var id = ""
    @State private var minim = "9790"
    @State private var ports = ""
    @State private var bank = ""
    @State private var previous = false
    @State private var gain = "-4"
    @State private var saved = [String]()
    @State private var enabled = false
    @State private var busy = false
    @State private var failed = false
    @State private var message = "Enter the DirettaUPnP address and HTTP port."

    var dirty: Bool { [target, ip, id, minim, ports] != saved }

    private func perform(_ action: @escaping () throws -> String,
                         then finish: @escaping (String) -> Void) {
        busy = true
        failed = false
        DispatchQueue.global(qos: .userInitiated).async {
            let result = Result { try action() }
            DispatchQueue.main.async {
                busy = false
                enabled = bridge.enabled
                switch result {
                case .success(let text): finish(text)
                case .failure(let error): failed = true; message = error.localizedDescription
                }
            }
        }
    }

    private func load(_ text: String) {
        let fields = text.components(separatedBy: "\t")
        guard fields.count == 7 else {
            if !text.isEmpty { failed = true; message = "Unexpected response from DSPBridge." }
            return
        }
        target = fields[0]
        ip = fields[1]
        id = fields[2]
        minim = fields[3]
        ports = fields[4]
        bank = fields[5]
        previous = fields[6] == "true"
        saved = [target, ip, id, minim, ports]
        message = enabled ? "Login jobs installed. Check outputs to verify their identities." :
                            "Settings saved. Start the bridge when ready."
    }

    private func configure(_ args: [String]) {
        perform({
            if !args.isEmpty { try bridge.run(args) }
            return try bridge.run(["desktop", "show"])
        }, then: load)
    }

    private func importBank() {
        let panel = NSOpenPanel()
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        panel.prompt = "Import and activate"
        panel.message = "Choose a folder with 44100.wav, 48000.wav, 88200.wav and 96000.wav."
        guard panel.runModal() == .OK, let folder = panel.url else { return }
        let name = "room-" + String(UUID().uuidString.prefix(8)).lowercased()
        let level = gain
        perform({
            try bridge.run(["filters", "import", name, folder.path, level])
            try bridge.run(["filters", "activate", name])
            return try bridge.run(["desktop", "show"])
        }, then: load)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            HStack(spacing: 12) {
                Image(systemName: "waveform.circle.fill").font(.system(size: 42)).foregroundStyle(.teal)
                VStack(alignment: .leading) {
                    Text("DSPBridge").font(.title.bold())
                    Text("JPLAY  ·  Audirvāna Studio  ·  DirettaUPnP").foregroundStyle(.secondary)
                }
                Spacer()
                if busy { ProgressView().controlSize(.small) }
            }
            GroupBox {
                Grid(alignment: .leading, horizontalSpacing: 14, verticalSpacing: 10) {
                    GridRow {
                        Text("Renderer")
                        HStack {
                            TextField("IPv4 address:port", text: Binding(get: { target }, set: {
                                target = $0; ip = ""; id = ""
                            }))
                            Button("Identify") {
                                let address = target
                                perform({ try bridge.run(["desktop", "identify", address]) }) { text in
                                    let result = text.components(separatedBy: "\t")
                                    guard result.count == 2 else { failed = true; message = "Invalid identity"; return }
                                    ip = result[0]; id = result[1]
                                    message = "Check the renderer ID before saving."
                                }
                            }.disabled(target.isEmpty)
                        }
                    }
                    if !id.isEmpty {
                        GridRow {
                            Text("This Mac")
                            Text(ip).monospacedDigit()
                        }
                        GridRow {
                            Text("Renderer ID")
                            Text(id).font(.caption.monospaced()).textSelection(.enabled).lineLimit(2)
                        }
                    }
                    GridRow {
                        Text("MinimServer port")
                        TextField("9790", text: $minim)
                    }
                    GridRow {
                        Text("Studio audio ports")
                        TextField("Optional, separated by commas", text: $ports)
                    }
                    GridRow {
                        Button("Save settings") { configure(["desktop","save",target,id,minim,ports]) }
                            .disabled(id.isEmpty)
                        Text("Leave blank to disable experimental Studio input.").font(.caption).foregroundStyle(.secondary)
                    }
                }.padding(10)
            } label: { Label("Network", systemImage: "network") }.disabled(enabled)
            GroupBox {
                VStack(alignment: .leading, spacing: 9) {
                    Text(bank.isEmpty ? "Filters Off only" : "Active bank  ·  \(bank)").fontWeight(.medium)
                    HStack {
                        Text("Gain (dB)")
                        TextField("-4", text: $gain).frame(width: 54)
                        Button("Import and activate…", action: importBank)
                        Spacer()
                        Button("Restore previous") { configure(["rollback"]) }.disabled(!previous)
                    }
                    Text("Use four stereo, 65,536-frame float WAV files. Keep your original filters.")
                        .font(.caption).foregroundStyle(.secondary)
                }.padding(10)
            } label: { Label("Room correction", systemImage: "slider.horizontal.3") }.disabled(enabled || dirty)
            Divider()
            HStack {
                Button(enabled ? "Stop and disable login" : "Start and enable at login") {
                    let stop = enabled, filtered = !bank.isEmpty
                    perform({
                        if stop { try bridge.disable() } else { try bridge.enable(filtered: filtered) }
                        return stop ? "Login jobs removed. Your settings are saved." :
                            "Login jobs installed. Allow a few seconds, then check outputs."
                    }) { message = $0 }
                }.buttonStyle(.borderedProminent).disabled(!enabled && dirty)
                Button("Check outputs") {
                    perform({ try bridge.run(["config", "status"]) }) { message = $0 }
                }.disabled(!enabled)
                Spacer()
                Button("Show files") { NSWorkspace.shared.open(bridge.root) }
            }
            Text(enabled ? "Jobs run after this window closes. Stop them to edit settings." :
                    "Starting adds per-user login jobs. Use only on a trusted private network.")
                .font(.caption).foregroundStyle(.secondary)
            HStack(alignment: .top) {
                Image(systemName: failed ? "exclamationmark.triangle.fill" : "info.circle")
                    .foregroundStyle(failed ? Color.orange : .secondary)
                Text(message).font(.callout).textSelection(.enabled).lineLimit(5)
            }.frame(minHeight: 36, alignment: .top)
        }.padding(24).disabled(busy).onAppear { configure([]) }
    }
}
