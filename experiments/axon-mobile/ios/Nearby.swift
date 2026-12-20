#if os(iOS) && AXON_NEARBY
import Darwin
import Foundation
import Network
import SwiftUI
import UIKit

private let nearbyPort: Int32 = 49164
private let nearbyType = "_axon-chat._tcp."
private struct WiFiIPv4: Equatable {
    let address: UInt32
    let prefix: UInt8
    static func current() -> Self? {
        var interfaces: UnsafeMutablePointer<ifaddrs>?
        guard getifaddrs(&interfaces) == 0 else { return nil }
        defer { freeifaddrs(interfaces) }
        var item = interfaces
        while let p = item {
            let entry = p.pointee
            item = entry.ifa_next
            guard String(cString: entry.ifa_name) == "en0", let addr = entry.ifa_addr,
                  addr.pointee.sa_family == AF_INET, let maskAddr = entry.ifa_netmask else { continue }
            let a = UnsafeRawPointer(addr).loadUnaligned(as: sockaddr_in.self).sin_addr.s_addr.bigEndian
            let mask = UnsafeRawPointer(maskAddr).loadUnaligned(as: sockaddr_in.self).sin_addr.s_addr.bigEndian
            let bits = mask.nonzeroBitCount
            if (8...30).contains(bits), mask == UInt32.max << (32 - bits), Self.privateAddress(a) {
                return .init(address: a, prefix: UInt8(bits))
            }
        }
        return nil
    }
    static func privateAddress(_ a: UInt32) -> Bool {
        a >> 24 == 10 || a >> 20 == 0xac1 || a >> 16 == 0xc0a8 || a >> 16 == 0xa9fe
    }
    func allows(_ remote: UInt32) -> Bool {
        let mask = UInt32.max << (32 - Int(prefix))
        return Self.privateAddress(remote) && remote != address && remote & mask == address & mask
    }
}

private struct Offer: Identifiable, Equatable, Sendable {
    let id: String
    let address: UInt32
    let platform: String
    var name: String { "\(platform) · \(id.prefix(8))" }
}

private actor NearbyNative {
    private var handle: OpaquePointer?
    private var token = 0
    private let path: [UInt8]
    init() {
        var url = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
            .appendingPathComponent("Nearby", isDirectory: true)
        do {
            try FileManager.default.createDirectory(at: url, withIntermediateDirectories: true)
            var values = URLResourceValues(); values.isExcludedFromBackup = true
            try url.setResourceValues(values)
            path = Array(url.path.utf8)
        } catch { path = [] }
    }
    func identity() -> String? {
        guard !path.isEmpty else { return nil }
        var id = [UInt8](repeating: 0, count: 16)
        let n = path.withUnsafeBufferPointer { p in
            id.withUnsafeMutableBufferPointer { axon_nearby_identity(p.baseAddress, p.count, $0.baseAddress) }
        }
        return n == 16 ? id.map { String(format: "%02x", $0) }.joined() : nil
    }
    func history(_ id: String) -> SessionSnapshot? {
        let chars = Array(id.utf8)
        guard chars.count == 32 else { return nil }
        let pin = stride(from:0,to:32,by:2).compactMap { UInt8(String(decoding:chars[$0...$0+1],as:UTF8.self),radix:16) }
        guard pin.count == 16 else { return nil }
        var bytes = [UInt8](repeating:0,count:Int(AXON_SESSION_SNAPSHOT_CAP))
        let n = path.withUnsafeBufferPointer { p in
            pin.withUnsafeBufferPointer { key in
                bytes.withUnsafeMutableBufferPointer { axon_nearby_history(p.baseAddress,p.count,key.baseAddress,$0.baseAddress,$0.count) }
            }
        }
        return n > 0 && n <= bytes.count ? SessionSnapshot(Array(bytes.prefix(Int(n)))) : nil
    }
    func open(_ generation: Int, _ id: String, _ local: UInt32, _ remote: UInt32, _ prefix: UInt8) -> Bool {
        guard generation >= token, id.utf8.count == 32 else { return false }
        close(generation)
        let chars = Array(id.utf8)
        let bytes = stride(from: 0, to: 32, by: 2).compactMap { i in
            UInt8(String(decoding: chars[i...i+1], as: UTF8.self), radix: 16)
        }
        guard bytes.count == 16 else { return false }
        handle = path.withUnsafeBufferPointer { p in
            bytes.withUnsafeBufferPointer { axon_nearby_open(p.baseAddress, p.count, $0.baseAddress, local, remote, prefix) }
        }
        return handle != nil
    }
    func close(_ generation: Int) {
        guard generation >= token else { return }
        token = generation
        if let handle { axon_peer_close(handle) }
        handle = nil
    }
    func poll(_ generation: Int) -> SessionSnapshot? {
        guard generation == token, let handle else { return nil }
        var bytes = [UInt8](repeating: 0, count: Int(AXON_SESSION_SNAPSHOT_CAP))
        let n = bytes.withUnsafeMutableBufferPointer { axon_peer_snapshot(handle, $0.baseAddress, $0.count) }
        return n > 0 && n <= bytes.count ? SessionSnapshot(Array(bytes.prefix(Int(n)))) : nil
    }
    func send(_ generation: Int, _ body: String, retry: UInt8?) -> Int32 {
        guard generation == token, let handle else { return -3 }
        if let retry { return axon_peer_command(handle, UInt8(AXON_SESSION_RETRY), retry, nil, 0) }
        return Array(body.utf8).withUnsafeBufferPointer {
            axon_peer_command(handle, UInt8(AXON_SESSION_SEND), 0, $0.baseAddress, $0.count)
        }
    }
    deinit { if let handle { axon_peer_close(handle) } }
}

@MainActor private final class NearbyModel: NSObject, ObservableObject, @preconcurrency NetServiceBrowserDelegate, @preconcurrency NetServiceDelegate {
    @Published var own: String?
    @Published var candidates: [Offer] = []
    @Published var chosen: Offer?
    @Published var accepted: String?
    @Published var snapshot: SessionSnapshot?
    @Published var online = false
    @Published var error: String?
    @Published var searching = false
    @Published var operating = false
    @Published var draft = ""
    @Published var page = 0
    @Published var dismissed: String?
    @Published var confirmForget = false

    private var active = false
    private var generation = 0
    private var epoch = 0
    private var wifi: WiFiIPv4?
    private var monitor: NWPathMonitor?
    private var service: NetService?
    private var browser: NetServiceBrowser?
    private var resolutions: [String:NetService] = [:]
    private var key: Offer?
    private var expires: Date?
    private var retryAfter = Date.distantPast
    private var blocked = false
    private var polling = false
    private let native = NearbyNative()
    private let defaults = UserDefaults.standard

    override init() {
        super.init()
        accepted = defaults.string(forKey: "verifiedPeer")
        if let accepted, accepted.range(of: "^[a-f0-9]{32}$", options: .regularExpression) == nil { self.accepted = nil }
    }
    var label: String {
        guard let accepted else { return "Nearby device" }
        return (defaults.string(forKey: "peerPlatform") ?? "Device") + " · " + accepted.prefix(8)
    }
    var canSend: Bool {
        online && accepted != nil && !operating && !draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty && draft.utf8.count <= NativeLab.limit
    }
    func phase(_ phase: ScenePhase) {
        if phase == .background { active = false; epoch += 1; monitor?.cancel(); monitor = nil; wifi = nil
            stop(); close(); chosen = nil; return }
        guard phase == .active, !active else { return }
        active = true; epoch += 1; let run = epoch; blocked = false
        let verified = accepted
        Task {
            let id = await native.identity()
            let retained = if let verified { await native.history(verified) } else { nil as SessionSnapshot? }
            guard active, epoch == run else { return }
            own = id
            if verified != nil, verified == accepted, let retained { snapshot = retained }
            if own == nil { error = "Couldn’t open this device’s identity."; return }
            #if !targetEnvironment(simulator)
            let current = NWPathMonitor(requiredInterfaceType: .wifi)
            monitor = current
            current.pathUpdateHandler = { [weak self] path in
                Task { @MainActor [weak self] in
                    guard let self = self, self.active, self.epoch == run else { return }
                    self.network(path.status == .satisfied ? WiFiIPv4.current() : nil)
                }
            }
            current.start(queue: DispatchQueue(label:"dev.axon.nearby.wifi"))
            #endif
        }
    }
    private func network(_ new: WiFiIPv4?) {
        guard wifi != new else { return }
        stop(); close(); wifi = new; error = nil; blocked = false; start()
    }
    func tryDiscovery() {
        stop(); close(); error = nil; blocked = false; start()
    }
    private func start() {
        #if !targetEnvironment(simulator)
        guard active, own != nil, wifi != nil, !blocked, browser == nil else { return }
        let record = NetService(domain:"local.", type:nearbyType, name:"Axon-\(own!)", port:nearbyPort)
        record.includesPeerToPeer = false; record.delegate = self
        record.setTXTRecord(NetService.data(fromTXTRecord:["os":Data("iPhone".utf8)]))
        let scan = NetServiceBrowser(); scan.includesPeerToPeer = false; scan.delegate = self
        service = record; browser = scan; searching = true
        record.publish(options:.noAutoRename); scan.searchForServices(ofType:nearbyType, inDomain:"local.")
        #endif
    }
    private func stop() {
        let old = browser; browser = nil; old?.stop()
        let record = service; service = nil; record?.stop()
        let previous = resolutions; resolutions.removeAll()
        for item in previous.values { item.stop() }
        candidates = []; searching = false
    }
    private func close() {
        generation += 1; let current = generation
        key = nil; online = false; polling = false; operating = false
        Task { await native.close(current) }
    }
    private func fail() {
        blocked = true; stop(); close(); error = "Can’t use the local network. Check Axon’s Local Network permission and try again."
    }
    func netService(_ sender: NetService, didNotPublish errorDict: [String:NSNumber]) { if sender === service { fail() } }
    func netServiceBrowser(_ browser: NetServiceBrowser, didNotSearch errorDict: [String:NSNumber]) { if browser === self.browser { fail() } }
    func netServiceBrowser(_ browser: NetServiceBrowser, didFind service: NetService, moreComing: Bool) {
        guard browser === self.browser, service.name != "Axon-\(own ?? "")",
              service.name.range(of:"^Axon-[a-f0-9]{32}$", options:.regularExpression) != nil,
              resolutions[service.name] == nil, resolutions.count < 16 else { return }
        resolutions[service.name] = service; service.delegate = self; service.resolve(withTimeout: 5)
    }
    func netServiceBrowser(_ browser: NetServiceBrowser, didRemove service: NetService, moreComing: Bool) {
        guard browser === self.browser else { return }
        resolutions.removeValue(forKey: service.name)?.stop()
        candidates.removeAll { $0.id == String(service.name.dropFirst(5)) }
    }
    func netService(_ sender: NetService, didNotResolve errorDict: [String:NSNumber]) {
        if resolutions[sender.name] === sender { resolutions.removeValue(forKey: sender.name); error = "Couldn’t resolve a nearby device. Try searching again." }
    }
    func netServiceDidResolveAddress(_ sender: NetService) {
        guard resolutions[sender.name] === sender, sender.port == nearbyPort, let wifi else { return }
        for data in sender.addresses ?? [] where data.count >= MemoryLayout<sockaddr_in>.size {
            let socket = data.withUnsafeBytes { $0.loadUnaligned(as: sockaddr_in.self) }
            guard socket.sin_family == AF_INET else { continue }
            let address = socket.sin_addr.s_addr.bigEndian
            guard wifi.allows(address) else { continue }
            let attrs = sender.txtRecordData().map { NetService.dictionary(fromTXTRecord: $0) }
            let os = attrs?["os"].flatMap { String(data:$0,encoding:.utf8) }
            let candidate = Offer(id:String(sender.name.dropFirst(5)),address:address,platform:os == "iPhone" ? "iPhone" : "Android")
            candidates.removeAll { $0.id == candidate.id }; candidates.append(candidate); return
        }
    }
    func select(_ candidate: Offer) {
        guard accepted == nil, candidates.contains(candidate) else { return }
        close(); chosen = candidate; expires = Date().addingTimeInterval(45); error = nil; retryAfter = .distantPast
    }
    func cancel() { dismissed = chosen?.id; chosen = nil; close() }
    func forget() {
        defaults.removeObject(forKey:"verifiedPeer"); defaults.removeObject(forKey:"peerPlatform")
        close(); accepted = nil; chosen = nil; dismissed = nil; snapshot = nil; draft = ""; page = 0; error = nil
    }
    func tick() async {
        guard active else { return }
        if accepted == nil, chosen != nil, let expires, Date() > expires {
            chosen = nil; close(); error = "Connection not confirmed. Both people must tap Connect."
        }
        let id = accepted ?? chosen?.id
        guard let wifi, let remote = candidates.first(where: { $0.id == id }) else {
            if key != nil { close() }; return
        }
        if key != remote {
            guard Date() >= retryAfter else { return }
            close(); key = remote; let run = generation
            let opened = await native.open(run,remote.id,wifi.address,remote.address,wifi.prefix)
            guard run == generation, active else { return }
            if !opened { close(); retryAfter = Date().addingTimeInterval(2); error = "Couldn’t open the Wi-Fi connection. Retrying…"; return }
        }
        guard !operating, !polling else { return }
        polling = true; let run = generation
        let next = await native.poll(run)
        guard active, run == generation else { return }
        polling = false
        guard let next else { return }
        if next.connected && accepted == nil {
            defaults.set(remote.id, forKey:"verifiedPeer"); defaults.set(remote.platform, forKey:"peerPlatform")
            accepted = remote.id; chosen = nil; error = nil
        }
        online = next.connected
        if accepted != nil && snapshot != next { snapshot = next }
        if online && error?.hasPrefix("Couldn’t open the Wi-Fi") == true { error = nil }
    }
    func send(retry: UInt8? = nil) {
        guard online, accepted != nil, !operating, retry != nil || canSend else { return }
        let text = draft; let run = generation; operating = true
        Task {
            let code = await native.send(run, text, retry:retry)
            guard run == generation, active else { return }
            operating = false
            if retry == nil && code > 0 && draft == text { draft = "" }
            error = code < 0 ? "Couldn’t confirm the action. Check the conversation before trying again." : nil
            await tick()
        }
    }
}

struct NearbyShell: View {
    @Environment(\.scenePhase) private var phase
    @StateObject private var model = NearbyModel()
    @FocusState private var focused: Bool
    private let blue = Color(red:0.13,green:0.30,blue:0.73)
    var body: some View {
        VStack(spacing:0) {
            if model.page == 2 { chat }
            else {
                ScrollView {
                    VStack(alignment:.leading,spacing:16) {
                        Text(model.page == 0 ? "Discover" : "Messages").font(.largeTitle.bold())
                        if let error = model.error { Text(error).font(.subheadline).foregroundStyle(.secondary) }
                        if model.page == 0 { discover } else { messages }
                    }.padding(20).frame(maxWidth:580,alignment:.leading).frame(maxWidth:.infinity)
                }
                Divider()
                HStack {
                    tab("Discover",icon:"safari",index:0)
                    tab("Messages",icon:"bubble.left.and.bubble.right",index:1)
                }.padding(.vertical,8)
            }
        }.tint(blue).preferredColorScheme(.light)
            .onChange(of:phase,initial:true) { _,next in model.phase(next) }
            .task { while !Task.isCancelled { do { try await Task.sleep(for:.milliseconds(500)) } catch { break }; await model.tick() } }
            .confirmationDialog("Forget this connection?", isPresented:$model.confirmForget,titleVisibility:.visible) {
                Button("Forget",role:.destructive) { model.forget() }; Button("Cancel",role:.cancel) { }
            } message: { Text("Axon will stop reconnecting from this device. To reconnect, choose Connect again. History stays on this device.") }
    }
    private func tab(_ text:String,icon:String,index:Int) -> some View {
        Button { model.page = index } label: {
            Label(text,systemImage:icon).frame(maxWidth:.infinity).font(.subheadline.weight(.semibold))
                .foregroundStyle(model.page == index ? blue : Color.secondary)
        }.buttonStyle(.plain).frame(minHeight:44)
    }
    private var discover: some View {
        Group {
            #if targetEnvironment(simulator)
            Text("Local discovery is off in this simulator.").font(.headline)
            Text("This build won’t browse or announce on the Mac’s network.").foregroundStyle(.secondary)
            #else
            if let _ = model.accepted {
                peerRow(model.online ? "Online" : "Offline · reconnecting on Wi-Fi")
                Button("Forget connection",role:.destructive) { model.confirmForget = true }
            } else if model.chosen != nil {
                Text("Waiting for the other person to tap Connect.").font(.headline)
                Text("Messages stay off until both devices verify the connection.").foregroundStyle(.secondary)
                Button("Cancel") { model.cancel() }
            } else {
                Text(model.searching ? "Searching this Wi-Fi…" : "Connect to Wi-Fi to find nearby devices.").font(.headline)
                Text("Compare the short code in person before connecting.").foregroundStyle(.secondary)
                ForEach(model.candidates.filter { $0.id != model.dismissed }) { candidate in
                    VStack(alignment:.leading,spacing:10) {
                        Label(candidate.name,systemImage:"iphone").font(.headline)
                        HStack { Button("Connect") { model.select(candidate) }.buttonStyle(.borderedProminent)
                            Button("Decline") { model.dismissed = candidate.id } }
                        Divider()
                    }
                }
                if model.dismissed != nil { Button("Show declined device") { model.dismissed = nil } }
            }
            if model.error != nil {
                Button("Retry discovery") { model.tryDiscovery() }
                if let url = URL(string:UIApplication.openSettingsURLString) { Link("Open Settings",destination:url) }
            }
            #endif
            if let own = model.own { Text("This device: \(own.prefix(8))").font(.footnote).foregroundStyle(.secondary) }
        }
    }
    private func peerRow(_ detail: String) -> some View {
        Button { model.page=2 } label: {
            HStack(spacing:12) {
                Image(systemName:"iphone").frame(width:40,height:40).foregroundStyle(blue).background(blue.opacity(0.08),in:Circle())
                VStack(alignment:.leading,spacing:4) {
                    Text(model.label).font(.headline).foregroundStyle(.primary)
                    HStack(spacing:5) { if model.online { Circle().fill(blue).frame(width:6,height:6) }
                        Text(detail).font(.subheadline).foregroundStyle(.secondary) }
                }
                Spacer(); Image(systemName:"chevron.right").font(.footnote).foregroundStyle(.secondary)
            }.frame(minHeight:50)
        }.buttonStyle(.plain)
    }
    private var messages: some View {
        Group {
            if model.accepted != nil { peerRow(model.snapshot?.rows.last?.text ?? "No messages yet") }
            else { Text("No conversations yet. Connect to someone in Discover.").foregroundStyle(.secondary) }
        }
    }
    private var chat: some View {
        VStack(spacing:0) {
            HStack { Button { focused=false; model.page=1 } label: { Image(systemName:"chevron.left").frame(width:44,height:44) }
                .accessibilityLabel("Back to Messages"); Spacer()
                VStack { Text(model.label).font(.headline); Text(model.online ? "Online":"Offline · reconnecting").font(.caption).foregroundStyle(.secondary) }
                Spacer(); Color.clear.frame(width:44,height:44)
            }.padding(.vertical,4)
            Divider()
            if let error = model.error { Text(error).font(.footnote).padding(8) }
            GeometryReader { geometry in
                ScrollView {
                    VStack(spacing:12) {
                        if model.accepted != nil {
                            ForEach(model.snapshot?.rows ?? []) { row in
                                let mine = row.side == 0
                                VStack(alignment:mine ? .trailing : .leading,spacing:4) {
                                    Text(row.text).padding(11).foregroundStyle(mine ? .white : .primary)
                                        .background(mine ? blue : Color(white:0.94),in:RoundedRectangle(cornerRadius:16))
                                    if mine && row.status == 2 { Text("Received by peer").font(.caption2).foregroundStyle(.secondary) }
                                    if mine && row.status == 1 { Button("Not confirmed · Retry") { model.send(retry:row.messageID) }.font(.caption).disabled(!model.online || model.operating) }
                                }.frame(maxWidth:.infinity,alignment:mine ? .trailing : .leading)
                            }
                        }
                    }.padding(16).frame(minHeight:geometry.size.height,alignment:.bottom)
                }.defaultScrollAnchor(.bottom).scrollDismissesKeyboard(.interactively)
            }
            Divider()
            HStack(alignment:.bottom,spacing:8) {
                TextField("Message",text:$model.draft,axis:.vertical).lineLimit(1...4).padding(10).focused($focused)
                    .background(Color(white:0.96),in:RoundedRectangle(cornerRadius:18))
                Button { model.send() } label: { Image(systemName:"arrow.up.circle.fill").font(.system(size:32)).frame(width:44,height:44) }
                    .accessibilityLabel("Send").disabled(!model.canSend)
            }.padding(12)
        }
    }
}
#endif
