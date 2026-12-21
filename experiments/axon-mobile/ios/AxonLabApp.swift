import SwiftUI
#if os(macOS)
import AppKit
#endif

@main
struct AxonLabApp: App {
    #if os(macOS) && !AXON_ROOM && !AXON_BLUETOOTH
    @NSApplicationDelegateAdaptor(HostDelegate.self) private var hostDelegate
    #endif
    var body: some Scene {
        #if AXON_ROOM
        #if os(macOS)
        WindowGroup("Axon Room") { RoomShell().frame(minWidth:465,minHeight:650) }.defaultSize(width:500,height:720)
        #else
        WindowGroup { RoomShell() }
        #endif
        #elseif os(macOS) && AXON_BLUETOOTH
        WindowGroup("Axon Bluetooth") { BluetoothShell().frame(minWidth:430,minHeight:640) }.defaultSize(width:460,height:720)
        #elseif os(macOS)
        WindowGroup("Axon Preview") { MessengerShell().frame(width: 402, height: 874) }
            .windowStyle(.hiddenTitleBar)
            .windowResizability(.contentSize)
        #elseif AXON_BLUETOOTH
        WindowGroup { BluetoothShell() }
        #elseif AXON_NEARBY
        WindowGroup { NearbyShell() }
        #else
        WindowGroup { MessengerShell() }
        #endif
    }
}

#if os(macOS)
final class HostDelegate: NSObject, NSApplicationDelegate {
    func applicationDidFinishLaunching(_ notification: Notification) {
        // A user-launched preview is discoverable in the Dock; neither mode activates itself.
        let environment = ProcessInfo.processInfo.environment
        let preview = environment["AXON_HOST_PREVIEW"] == "1"
        NSApp.setActivationPolicy(preview ? .regular : .accessory)
        if let path = environment["AXON_PREVIEW_PID_FILE"] {
            try? "\(ProcessInfo.processInfo.processIdentifier)".write(toFile: path, atomically: true, encoding: .utf8)
        }
        let idPath = environment["AXON_WINDOW_ID_FILE"]
        let isScreenshot = ProcessInfo.processInfo.arguments.contains { $0.hasPrefix("--axon-ui=") }
        Timer.scheduledTimer(withTimeInterval: 0.15, repeats: true) { timer in
            guard let window = NSApp.windows.first(where: { $0.isVisible }) else { return }
            window.titleVisibility = .hidden
            window.titlebarAppearsTransparent = true
            window.isMovableByWindowBackground = true
            if isScreenshot {
                window.standardWindowButton(.closeButton)?.isHidden = true
                window.standardWindowButton(.miniaturizeButton)?.isHidden = true
                window.standardWindowButton(.zoomButton)?.isHidden = true
            }
            if let idPath {
                try? "\(window.windowNumber)".write(toFile: idPath, atomically: true, encoding: .utf8)
            }
            timer.invalidate()
        }
    }
}
#endif

enum MessengerPage: String { case discover, messages, chat }
enum ChatKind: Hashable { case local, paired }

@MainActor
final class Conversation: ObservableObject {
    @Published var draft = ""
    private var sender: UInt8 = 0
    @Published var page: MessengerPage = .discover
    @Published private(set) var chatKind: ChatKind = .local
    @Published private(set) var pairedView: SessionSnapshot?
    @Published private(set) var pairedConfigured = false
    @Published private(set) var pairedConnected = false
    @Published private(set) var pairedSeen = false
    @Published private(set) var pairedBusy = false
    @Published private(set) var pairedProblem: String?
    private var drafts: [ChatKind: String] = [:]
    private let peer = NativePeer()
    private var peerPolling = false
    private var peerEpoch = 0
    private var peerLifecycle: Task<Void, Never>?

    var pairedOnline: Bool { active && pairedConnected }
    var showPaired: Bool { pairedConfigured && (pairedSeen || pairedOnline || pairedView?.rows.isEmpty == false) }
    var chatRows: [SessionRow] { (chatKind == .local ? view : pairedView)?.rows ?? [] }
    var chatOnline: Bool { chatKind == .local ? connected : pairedOnline }
    var chatBusy: Bool { chatKind == .local ? busy : pairedBusy }
    var chatProblem: String? { chatKind == .local ? problem : pairedProblem }
    var peerTitle: String {
        #if AXON_DEVICE_SMOKE
        if deviceArgs.contains("--axon-host-preflight") { return "Mac test peer" }
        #endif
        return "Pixel 8" // Name of the device assigned to this demo pairing.
    }
    private(set) var previousPage: MessengerPage = .messages

    func openChat(_ kind: ChatKind = .local) {
        guard page != .chat else { return }
        if chatKind != kind {
            drafts[chatKind] = draft
            chatKind = kind
            draft = drafts[kind] ?? ""
        }
        previousPage = page
        page = .chat
    }

    func closeChat() { page = previousPage }
    @Published private(set) var view: SessionSnapshot?
    @Published private(set) var busy = false
    @Published private(set) var problem: String?
    private var active = false
    private var commandedOnline = false
    private var polling = false
    private let session: NativeSession = {
        #if os(macOS)
        if let path = ProcessInfo.processInfo.environment["AXON_SCREENSHOT_DATA_DIR"] {
            return NativeSession(persistent: true, testDirectory: URL(fileURLWithPath: path))
        }
        #endif
        #if AXON_SIM_SMOKE
        let args = ProcessInfo.processInfo.arguments
        if args.contains(where: { ["--axon-peer-seed", "--axon-recover-before", "--axon-recover-after"].contains($0) }) {
            return NativeSession(persistent: true, directoryName: "AxonLabPeerJournals")
        }
        #endif
        return NativeSession(persistent: true)
    }()

    var connected: Bool { view?.connected == true }
    var canSend: Bool {
        active && chatOnline && !chatBusy && draft.utf8.count <= NativeLab.limit
            && !draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }

    func phaseChanged(_ phase: ScenePhase) {
        switch phase {
        case .active: active = true
        case .background:
            active = false
            pairedConnected = false
        default: return // A transient interruption is not a detach.
        }
        reconcile()
        reconcilePeer()
    }

    func reconnect() {
        if chatKind == .paired { if active && !pairedBusy { reconcilePeer() }; return }
        guard active && !busy && !connected else { return }
        commandedOnline = false
        reconcile()
    }

    func send() {
        guard canSend else { return }
        let text = draft
        draft = ""
        if chatKind == .paired { performPeer(text: text) }
        else { perform(.send(sender, text, withhold: false), restoreOnError: text) }
    }

    func retry(_ row: SessionRow) {
        guard active && chatOnline && !chatBusy && row.side == 0 && row.status == 1 else { return }
        if chatKind == .paired { performPeer(retry: row.messageID) }
        else { perform(.retry(row.side, row.messageID)) }
    }

    private func reconcile() {
        guard !busy else { return }
        let desired = active
        if desired != commandedOnline {
            commandedOnline = desired
            perform(desired ? .connect : .disconnect, lifecycle: true)
        }
    }

    func poll() {
        pollPeer()
        guard active && view != nil && !busy && !polling else { return }
        polling = true
        Task {
            let result = await session.execute(.snapshot)
            polling = false
            guard active && !busy, let next = result.snapshot else { return }
            if view != next { view = next }
            #if AXON_SIM_SMOKE
            advanceFixture()
            #endif
        }
    }

    private func reconcilePeer() {
        if active { pairedConfigured = NativePeer.provisioned }
        guard pairedConfigured else { return }
        // Serialize foreground resumes against a previous background close.
        let last = peerLifecycle
        let resume = active
        peerEpoch += 1
        let epoch = peerEpoch
        peerLifecycle = Task {
            await last?.value
            if resume {
                let result = await peer.connect()
                if active && peerEpoch == epoch {
                    if result.code == 0 && result.snapshot != nil { pairedProblem = nil }
                    applyPeer(result)
                }
            } else {
                await peer.close()
            }
        }
    }

    private func pollPeer() {
        guard active && pairedConfigured && !peerPolling && !pairedBusy else { return }
        peerPolling = true
        let epoch = peerEpoch
        Task {
            let result = await peer.snapshot()
            peerPolling = false
            guard active && !pairedBusy && peerEpoch == epoch else { return }
            applyPeer(result)
        }
    }

    private func applyPeer(_ result: NativeSession.Outcome) {
        if let next = result.snapshot, pairedView != next { pairedView = next }
        let online = result.snapshot?.connected == true
        if pairedConnected != online { pairedConnected = online }
        if result.snapshot?.connected == true { pairedSeen = true }
        if result.code == -6 { pairedProblem = "Couldn’t open or save the paired conversation." }
        #if AXON_DEVICE_SMOKE
        advanceDeviceCheck()
        #endif
    }

    private func performPeer(text: String? = nil, retry: UInt8? = nil) {
        pairedBusy = true
        pairedProblem = nil
        let epoch = peerEpoch
        Task {
            let result: NativeSession.Outcome
            if let text { result = await peer.send(text) }
            else if let retry { result = await peer.retry(retry) }
            else { pairedBusy = false; return }
            pairedBusy = false
            if active && peerEpoch == epoch { applyPeer(result) }
            if result.code < 0 {
                if let text, result.code != -6 && result.code != -2 {
                    if chatKind == .paired && draft.isEmpty { draft = text }
                    else if chatKind != .paired && drafts[.paired, default: ""].isEmpty { drafts[.paired] = text }
                }
                pairedProblem = result.code == -5 ? "This conversation has reached its message limit." : "Message couldn’t be confirmed. Check the conversation before trying again."
            }
        }
    }

    #if AXON_DEVICE_SMOKE
    private var deviceSent = false
    private var deviceRetried = false
    private var lastDeviceMarker = ""
    private let deviceArgs = ProcessInfo.processInfo.arguments
    private func advanceDeviceCheck() {
        guard active, deviceArgs.contains("--axon-device-check"), let view = pairedView else { return }
        let rows = view.rows.map { "\($0.side):\($0.status):\($0.text)" }.joined(separator: "|")
        let marker = "AXON_DEVICE online=\(view.connected) rows=\(rows)"
        if marker != lastDeviceMarker { print(marker); fflush(stdout); lastDeviceMarker = marker }
        if view.connected && page != .chat && deviceArgs.contains("--axon-device-chat") { openChat(.paired) }
        if !deviceSent && view.connected && !pairedBusy,
           let arg = deviceArgs.first(where: { $0.hasPrefix("--axon-device-send=") }) {
            deviceSent = true
            openChat(.paired)
            draft = String(arg.dropFirst("--axon-device-send=".count))
            send()
        }
        // The host preflight deliberately withholds a receipt and reuses the same app row on retry.
        if !deviceRetried && view.connected && !pairedBusy && deviceArgs.contains("--axon-device-retry"),
           let row = view.rows.first(where: { $0.side == 0 && $0.status == 1 }) {
            deviceRetried = true
            openChat(.paired)
            retry(row)
        }
        if page != .messages && deviceArgs.contains("--axon-device-messages") { page = .messages }
    }
    #endif

    private func perform(_ action: NativeSession.Action, lifecycle: Bool = false, restoreOnError: String? = nil) {
        busy = true
        problem = nil
        Task {
            let result = await session.execute(action)
            if let snapshot = result.snapshot { view = snapshot }
            busy = false
            if result.code >= 0 && result.snapshot != nil {
                #if AXON_SIM_SMOKE
                advanceFixture()
                #endif
                reconcile()
            } else {
                if let restoreOnError, draft.isEmpty, result.code != -6 { draft = restoreOnError }
                if result.code == -6 { problem = "Axon couldn’t open or save your local chat. Existing messages weren’t reset." }
                else if result.code == -5 { problem = "This local chat has reached its message limit." }
                else { problem = "Axon couldn’t complete that action. Try again when connected." }
                // Don't turn a failed dial into an explicit UI retry loop: native owns backoff.
                if !lifecycle && !active { reconcile() }
            }
        }
    }

    #if AXON_SIM_SMOKE
    private var stage = 0
    private var captureStage = 0
    private let args = ProcessInfo.processInfo.arguments

    private func marker(_ value: String) {
        FileHandle.standardOutput.write(Data("AXON_PEER_SMOKE \(value)\n".utf8))
    }

    private func advanceFixture() {
        guard let view else { return }
        if let request = args.first(where: { $0.hasPrefix("--axon-ui=") }) {
            capture(request, view: view)
            return
        }
        if args.contains("--axon-peer-seed") {
            switch stage {
            case 0 where active && connected:
                guard view.rows.isEmpty else { marker("failed-not-fresh"); return }
                stage = 1; draft = "A opens the conversation 👋"; sender = 0; send()
            case 1:
                guard view.rows.count == 1, view.rows[0].status == 2, view.inboxB == 1 else { marker("failed-a"); return }
                stage = 2; draft = "B starts an independent send"; sender = 1; send()
            case 2:
                guard view.rows.count == 2, view.rows[1].status == 2, view.inboxA == 1 else { marker("failed-b"); return }
                stage = 3; perform(.send(0, "Admitted, but receipt deliberately withheld", withhold: true))
            case 3:
                guard view.rows.count == 3, view.rows[2].status == 1, view.rows[2].admitted, view.inboxB == 2 else { marker("failed-loss"); return }
                stage = 4; perform(.cutLocalTransport)
            case 4 where !connected:
                stage = 5; marker("unexpected-transport-down")
            case 5 where connected:
                guard view.rows.count == 3, view.rows[2].status == 1 else { marker("failed-reconnect-state"); return }
                stage = 6; marker("auto-reconnected-receipt-still-unconfirmed")
                perform(.sendInterrupted("Receiver interrupted before rename", afterRename: false))
            default: break
            }
        } else if args.contains("--axon-recover-before") {
            switch stage {
            case 0 where active && connected:
                guard view.rows.count == 4, view.inboxA == 1, view.inboxB == 2,
                      view.rows.map(\.status) == [2,2,1,1], view.rows[2].admitted,
                      view.rows[3].messageID == 3, !view.rows[3].admitted else { marker("failed-before-recovery"); return }
                marker("before-rename-ignored-staging-and-kept-outbox")
                stage = 1; retry(view.rows[2])
            case 1:
                guard view.inboxB == 2, view.rows[2].status == 2 else { marker("failed-lost-receipt-dedup"); return }
                marker("lost-receipt-retry-deduplicated")
                stage = 2; retry(view.rows[3])
            case 2:
                guard view.rows.count == 4, view.rows[3].status == 2, view.inboxB == 3 else { marker("failed-first-admission-on-retry"); return }
                marker("retry-admitted-previously-uncommitted-id-once")
                stage = 3; perform(.sendInterrupted("Receiver interrupted after rename", afterRename: true))
            default: break
            }
        } else if args.contains("--axon-recover-after") {
            switch stage {
            case 0 where active && connected:
                guard view.rows.count == 5, view.inboxA == 1, view.inboxB == 4,
                      view.rows.map(\.status) == [2,2,2,2,1], view.rows[4].admitted,
                      view.rows[4].messageID == 4 else { marker("failed-after-recovery"); return }
                marker("after-rename-restored-admission-without-receipt")
                stage = 1; retry(view.rows[4])
            case 1:
                guard view.rows.count == 5, view.inboxB == 4, view.rows[4].status == 2 else { marker("failed-post-rename-dedup"); return }
                marker("post-rename-retry-deduplicated")
                stage = 2; draft = "B sends after both interruptions"; sender = 1; send()
            case 2:
                guard view.rows.count == 6, view.inboxA == 2, view.inboxB == 4, view.rows[5].status == 2,
                      view.rows[5].messageID == 2 else { marker("failed-post-restart-send"); return }
                stage = 3; marker("separate-journals-restart-two-way-ok")
            default: break
            }
        }
    }
    // Screenshot fixture only. All rows come from the same native send path.
    private func capture(_ request: String, view: SessionSnapshot) {
        guard connected, active else { return }
        let screen = String(request.dropFirst("--axon-ui=".count))
        switch (screen, captureStage) {
        case ("chat-retried", 0):
            guard view.rows.count == 3, view.rows.last?.status == 2 else { marker("failed-ui-retry-persistence"); return }
            page = .chat
            captureStage = 10
        case ("chat-limit", 0):
            page = .chat
            draft = String(repeating: "é", count: 81)
            captureStage = 10
        case ("discover", 0), ("messages-empty", 0), ("chat-empty", 0):
            page = screen == "discover" ? .discover : screen == "messages-empty" ? .messages : .chat
            if screen != "discover" && !view.rows.isEmpty { marker("failed-ui-not-empty"); return }
            captureStage = 10
        case ("chat", 0):
            guard view.rows.isEmpty else { marker("failed-ui-seed"); return }
            page = .chat; captureStage = 1
            draft = "Ideas for Saturday: coffee, the bookshop, and a walk by the river."
            send()
        case ("chat", 1):
            guard view.rows.count == 1, view.rows[0].status == 2 else { marker("failed-ui-save"); return }
            captureStage = 2
            perform(.send(1, "One more thing: bring the camera.", withhold: false))
        case ("chat", 2):
            guard view.rows.count == 2, view.rows[1].status == 2 else { marker("failed-ui-incoming"); return }
            captureStage = 3
            perform(.send(0, "Good call. I’ll leave it by the door.", withhold: true))
        case ("chat", 3):
            guard view.rows.count == 3, view.rows[2].status == 1 else { marker("failed-ui-retry"); return }
            draft = "Pick up a roll of film"
            captureStage = 10
        case ("messages", 0):
            guard view.rows.count == 3 else { marker("failed-ui-history"); return }
            page = .messages; captureStage = 10
        default: return
        }
        if captureStage == 10 { marker("ui-ready-" + screen) }
    }
    #endif
}
