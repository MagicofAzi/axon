import Foundation

enum LabResult: Sendable {
    case reply(String)
    case unconfirmed(String)
}

enum NativeLab {
    static let limit = Int(AXON_LAB_MAX_TEXT_BYTES)

    static func exchange(_ text: String) -> LabResult {
        let bytes = Array(text.utf8)
        var reply = [UInt8](repeating: 0, count: limit)
        let code = bytes.withUnsafeBufferPointer { input in
            reply.withUnsafeMutableBufferPointer { output in
                axon_lab_exchange(input.baseAddress, input.count, output.baseAddress, output.count)
            }
        }
        if code > 0, Int(code) <= reply.count,
           let body = String(bytes: reply.prefix(Int(code)), encoding: .utf8) {
            return .reply(body)
        }
        return .unconfirmed(code == -2 ? "Local session timed out" : "Local session did not confirm")
    }
}

struct SessionRow: Identifiable, Sendable, Equatable {
    let side: UInt8
    let messageID: UInt8
    let status: UInt8
    let admitted: Bool
    let text: String
    var id: Int { Int(side) * 256 + Int(messageID) }
}

struct SessionSnapshot: Sendable, Equatable {
    let connected: Bool
    let inboxA: Int
    let inboxB: Int
    let rows: [SessionRow]

    init?(_ bytes: [UInt8]) {
        guard bytes.count >= 3, bytes[0] <= 1, bytes[1] <= 32, bytes[2] <= 32 else { return nil }
        connected = bytes[0] == 1
        inboxA = Int(bytes[1]); inboxB = Int(bytes[2])
        var parsed: [SessionRow] = []
        var seen = Set<Int>()
        var i = 3
        while i < bytes.count {
            guard bytes.count - i >= 5, bytes[i] <= 1, (1...32).contains(bytes[i + 1]),
                  bytes[i + 2] <= 2, bytes[i + 3] <= 1 else { return nil }
            let count = Int(bytes[i + 4])
            guard (1...NativeLab.limit).contains(count), i + 5 + count <= bytes.count,
                  let text = String(bytes: bytes[i + 5 ..< i + 5 + count], encoding: .utf8) else { return nil }
            let row = SessionRow(side: bytes[i], messageID: bytes[i + 1], status: bytes[i + 2],
                                 admitted: bytes[i + 3] == 1, text: text)
            guard seen.insert(row.id).inserted else { return nil }
            parsed.append(row)
            i += 5 + count
        }
        rows = parsed
    }
}

// Actor confinement keeps the handle off MainActor and serializes ownership and calls.
actor NativeSession {
    enum Action: Sendable {
        case connect, disconnect, snapshot, cutLocalTransport
        case send(UInt8, String, withhold: Bool)
        case retry(UInt8, UInt8)
        #if AXON_SIM_SMOKE
        case sendInterrupted(String, afterRename: Bool)
        #endif
    }
    struct Outcome: Sendable {
        let code: Int32
        let snapshot: SessionSnapshot?
    }
    private var handle: OpaquePointer?
    private let persistent: Bool
    private let testDirectory: URL?
    private let directoryName: String

    init(persistent: Bool = false, testDirectory: URL? = nil, directoryName: String = "AxonLocalChat") {
        self.persistent = persistent || testDirectory != nil
        self.testDirectory = testDirectory
        self.directoryName = directoryName
    }

    private func openLocal() -> OpaquePointer? {
        do {
            var dir = try testDirectory ?? FileManager.default.url(for: .applicationSupportDirectory, in: .userDomainMask,
                                                                    appropriateFor: nil, create: true)
                .appendingPathComponent(directoryName, isDirectory: true)
            try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
            var values = URLResourceValues()
            values.isExcludedFromBackup = true
            if testDirectory == nil { try dir.setResourceValues(values) }
            return Array(dir.path.utf8).withUnsafeBufferPointer { axon_session_open_local($0.baseAddress, $0.count) }
        } catch { return nil }
    }

    func execute(_ action: Action) -> Outcome {
        // Only a connect can create a new session. A pause before first launch does not allocate one.
        if handle == nil, case .connect = action { handle = persistent ? openLocal() : axon_session_open() }
        guard let handle else { return Outcome(code: persistent ? -6 : -4, snapshot: nil) }
        let code: Int32
        switch action {
        case .connect:
            code = axon_session_command(handle, UInt8(AXON_SESSION_CONNECT), 0, 0, nil, 0)
        case .disconnect:
            code = axon_session_command(handle, UInt8(AXON_SESSION_DISCONNECT), 0, 0, nil, 0)
        case .snapshot:
            code = 0
        case .cutLocalTransport:
            code = axon_session_command(handle, UInt8(AXON_SESSION_CUT_LOCAL_TRANSPORT), 0, 0, nil, 0)
        case .send(let side, let text, let fault):
            code = Array(text.utf8).withUnsafeBufferPointer {
                axon_session_command(handle, UInt8(AXON_SESSION_SEND), side, fault ? 1 : 0, $0.baseAddress, $0.count)
            }
        #if AXON_SIM_SMOKE
        case .sendInterrupted(let text, let afterRename):
            code = Array(text.utf8).withUnsafeBufferPointer {
                axon_session_command(handle, UInt8(AXON_SESSION_SEND), 0, afterRename ? 3 : 2, $0.baseAddress, $0.count)
            }
        #endif
        case .retry(let side, let id):
            code = axon_session_command(handle, UInt8(AXON_SESSION_RETRY), side, id, nil, 0)
        }
        var bytes = [UInt8](repeating: 0, count: Int(AXON_SESSION_SNAPSHOT_CAP))
        let count = bytes.withUnsafeMutableBufferPointer { axon_session_snapshot(handle, $0.baseAddress, $0.count) }
        let snapshot = count > 0 && count <= bytes.count ? SessionSnapshot(Array(bytes.prefix(Int(count)))) : nil
        return Outcome(code: code, snapshot: snapshot)
    }

    func close() {
        if let handle { axon_session_close(handle) }
        handle = nil
    }

    deinit {
        if let handle { axon_session_close(handle) }
    }
}

// Provisioning supplies only this device's pinned journal. It does not use Local chat's pair.
actor NativePeer {
    private var handle: OpaquePointer?
    static func journalDirectory() -> URL? {
        #if os(iOS)
        var name = "AxonNearbyPeer"
        #if AXON_DEVICE_SMOKE
        if ProcessInfo.processInfo.arguments.contains("--axon-host-preflight") { name = "AxonNearbyPreflight" }
        #endif
        return try? FileManager.default.url(for: .applicationSupportDirectory, in: .userDomainMask,
                                            appropriateFor: nil, create: false).appendingPathComponent(name, isDirectory: true)
        #else
        nil
        #endif
    }
    static var provisioned: Bool {
        guard let dir = journalDirectory() else { return false }
        return FileManager.default.fileExists(atPath: dir.appendingPathComponent("session.axon").path)
    }

    func connect() -> NativeSession.Outcome {
        #if os(iOS)
        if handle == nil, let dir = Self.journalDirectory(), Self.provisioned {
            handle = Array(dir.path.utf8).withUnsafeBufferPointer {
                axon_peer_open($0.baseAddress, $0.count, 1, UInt16(AXON_DEMO_PEER_PORT))
            }
        }
        #endif
        return outcome(handle == nil ? -6 : 0)
    }
    func snapshot() -> NativeSession.Outcome { outcome(0) }
    func send(_ text: String) -> NativeSession.Outcome {
        #if os(iOS)
        if let handle {
            let code = Array(text.utf8).withUnsafeBufferPointer {
                axon_peer_command(handle, UInt8(AXON_SESSION_SEND), 0, $0.baseAddress, $0.count)
            }
            return outcome(code)
        }
        #endif
        return outcome(-3)
    }
    func retry(_ id: UInt8) -> NativeSession.Outcome {
        #if os(iOS)
        if let handle { return outcome(axon_peer_command(handle, UInt8(AXON_SESSION_RETRY), id, nil, 0)) }
        #endif
        return outcome(-3)
    }
    func close() {
        #if os(iOS)
        if let handle { axon_peer_close(handle) }
        #endif
        handle = nil
    }
    private func outcome(_ code: Int32) -> NativeSession.Outcome {
        #if os(iOS)
        if let handle {
            var data = [UInt8](repeating: 0, count: Int(AXON_SESSION_SNAPSHOT_CAP))
            let count = data.withUnsafeMutableBufferPointer { axon_peer_snapshot(handle, $0.baseAddress, $0.count) }
            let view = count > 0 && count <= data.count ? SessionSnapshot(Array(data.prefix(Int(count)))) : nil
            return .init(code: code, snapshot: view)
        }
        #endif
        return .init(code: code, snapshot: nil)
    }
    deinit {
        #if os(iOS)
        if let handle { axon_peer_close(handle) }
        #endif
    }
}
