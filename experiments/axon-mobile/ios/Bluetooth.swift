#if (os(iOS) || os(macOS)) && AXON_BLUETOOTH
import CoreBluetooth
import Foundation
import SwiftUI
#if os(iOS)
import UIKit
#else
import AppKit
#endif

@MainActor private final class BluetoothModel: NSObject, ObservableObject, @preconcurrency CBPeripheralManagerDelegate {
    private let serviceID = CBUUID(string:"7849CB32-E98C-4BC8-B2E2-B7F42A721701")
    private let receiveID = CBUUID(string:"7849CB32-E98C-4BC8-B2E2-B7F42A721702")
    private let sendID = CBUUID(string:"7849CB32-E98C-4BC8-B2E2-B7F42A721703")
    @Published var own: String?
    @Published var remote: String?
    @Published var saved: String?
    @Published var phase = 0
    @Published var error: String?
    @Published var status = "Bluetooth is not active."
    @Published var snapshot: SessionSnapshot?
    @Published var page = 0
    @Published var draft = ""
    @Published var busy = false
    @Published var confirmForget = false
    #if os(macOS)
    let noRadio = ProcessInfo.processInfo.arguments.contains("--bluetooth-no-radio")
    #else
    let noRadio = false
    #endif
    private var visible = false
    private var enabled = false
    private var manager: CBPeripheralManager?
    private var indicate: CBMutableCharacteristic?
    private var central: CBCentral?
    private var port: OpaquePointer?
    private var queued: [UInt8]?
    private var centralWrote = false
    private var sentDraft: String?
    private var started = Date.distantPast
    private var rejected: Date?
    private var lastState = Date.distantPast
    private var lastReceive = Date.distantPast
    private let path: [UInt8]
    private let defaults = UserDefaults.standard

    override init() {
        var dir = FileManager.default.urls(for:.applicationSupportDirectory,in:.userDomainMask)[0].appendingPathComponent("Bluetooth",isDirectory:true)
        #if os(macOS)
        if ProcessInfo.processInfo.arguments.contains("--bluetooth-no-radio"), let qa=ProcessInfo.processInfo.environment["AXON_BLUETOOTH_MAC_QA_ROOT"] {
            dir=URL(fileURLWithPath:qa,isDirectory:true)
        }else{
            dir=FileManager.default.urls(for:.applicationSupportDirectory,in:.userDomainMask)[0].appendingPathComponent("dev.axon.bluetooth.mac",isDirectory:true)
        }
        #endif
        do {
            try FileManager.default.createDirectory(at:dir,withIntermediateDirectories:true)
            var flags = URLResourceValues(); flags.isExcludedFromBackup = true; try dir.setResourceValues(flags)
            path = Array(dir.path.utf8)
        } catch { path = [] }
        super.init()
        var id = [UInt8](repeating:0,count:16)
        let opened = path.withUnsafeBufferPointer { p in id.withUnsafeMutableBufferPointer { axon_nearby_identity(p.baseAddress,p.count,$0.baseAddress) } }
        if opened == 16 { own = hex(id) } else { error = "Couldn’t open this device’s identity." }
        if let saved = defaults.string(forKey:"bluetoothVerified"), let raw = raw(saved) {
            self.saved = saved
            var buf = [UInt8](repeating:0,count:Int(AXON_SESSION_SNAPSHOT_CAP))
            let n = path.withUnsafeBufferPointer { p in raw.withUnsafeBufferPointer { k in buf.withUnsafeMutableBufferPointer { axon_nearby_history(p.baseAddress,p.count,k.baseAddress,$0.baseAddress,$0.count) } } }
            if n > 0 && n <= buf.count { snapshot = SessionSnapshot(Array(buf.prefix(Int(n)))) }
        }
        enabled = !noRadio && defaults.bool(forKey:"bluetoothDiscoverable")
        if noRadio { status="Bluetooth is disabled for this offline build check." }
    }
    private func raw(_ s:String) -> [UInt8]? {
        let c = Array(s.utf8); guard c.count == 32 else { return nil }
        let bytes = stride(from:0,to:32,by:2).compactMap { UInt8(String(decoding:c[$0...$0+1],as:UTF8.self),radix:16) }
        return bytes.count == 16 ? bytes : nil
    }
    private func hex(_ bytes:[UInt8]) -> String { bytes.map { String(format:"%02x",$0) }.joined() }
    var online: Bool { phase == 4 && saved != nil }
    var title: String { "Axon device · \((saved ?? remote ?? "Nearby").prefix(8))" }
    var canSend: Bool { online && !busy && !draft.trimmingCharacters(in:.whitespacesAndNewlines).isEmpty && draft.utf8.count <= NativeLab.limit }
    func scene(_ next: ScenePhase) {
        if next == .background { visible=false; stop(); return }
        guard next == .active, !visible else { return }
        visible=true
        if enabled { start() }
    }
    func discover() { guard !noRadio else { return };enabled=true; defaults.set(true,forKey:"bluetoothDiscoverable"); error=nil; start() }
    func stopDiscoverable() { enabled=false; defaults.set(false,forKey:"bluetoothDiscoverable"); stop(); status="Bluetooth discovery is off." }
    private func start() {
        guard !noRadio else { return }
        #if targetEnvironment(simulator)
        status = "Bluetooth discovery is disabled in this simulator."
        #else
        guard visible, own != nil, manager == nil else { return }
        status = "Opening Bluetooth…"
        manager = CBPeripheralManager(delegate:self,queue:.main,options:[CBPeripheralManagerOptionShowPowerAlertKey:false])
        #endif
    }
    private func stop() {
        dropConnection()
        let prev = manager; manager=nil; indicate=nil
        prev?.stopAdvertising(); prev?.removeAllServices()
    }
    private func dropConnection() {
        if let port { axon_ble_close(port) }
        port=nil; central=nil; remote=nil; queued=nil; centralWrote=false; phase=0; busy=false; sentDraft=nil; rejected=nil
    }
    private func register(_ p:CBPeripheralManager) {
        let rx=CBMutableCharacteristic(type:receiveID,properties:[.write],value:nil,permissions:[.writeable])
        let tx=CBMutableCharacteristic(type:sendID,properties:[.indicate],value:nil,permissions:[])
        let service=CBMutableService(type:serviceID,primary:true); service.characteristics=[rx,tx]; indicate=tx
        p.add(service)
    }
    private func reset(_ p:CBPeripheralManager) {
        dropConnection(); p.stopAdvertising(); p.removeAllServices(); indicate=nil
        if visible && enabled && p.state == .poweredOn { register(p) }
    }
    func peripheralManagerDidUpdateState(_ p:CBPeripheralManager) {
        guard p === manager else { return }
        if p.state == .poweredOn { error=nil; register(p) }
        else {
            dropConnection(); indicate=nil
            switch p.state {
            case .unauthorized: status="Bluetooth permission is off. Allow access in Axon’s settings."
            case .unsupported: status="Bluetooth LE is unavailable on this device."
            case .poweredOff: status="Bluetooth is off. Turn it on to be discoverable."
            case .resetting: status="Bluetooth is restarting…"
            default: status="Opening Bluetooth…"
            }
        }
    }
    func peripheralManager(_ p:CBPeripheralManager,didAdd service:CBService,error failure:Error?) {
        guard p === manager, service.uuid == serviceID else { return }
        if failure != nil { error="Couldn’t register the Bluetooth service."; return }
        p.startAdvertising([CBAdvertisementDataServiceUUIDsKey:[serviceID]])
    }
    func peripheralManagerDidStartAdvertising(_ p:CBPeripheralManager,error failure:Error?) {
        guard p === manager else { return }
        if failure != nil { error="Couldn’t advertise over Bluetooth." }
        else { status="Discoverable · ask the other person to choose Find devices." }
    }
    func peripheralManager(_ p:CBPeripheralManager,central who:CBCentral,didSubscribeTo characteristic:CBCharacteristic) {
        guard p === manager, characteristic.uuid == sendID, port == nil, who.maximumUpdateValueLength >= 20 else { return }
        let pin=saved.flatMap(raw)
        port=path.withUnsafeBufferPointer { file in
            if let pin { return pin.withUnsafeBufferPointer { axon_ble_open(file.baseAddress,file.count,$0.baseAddress) } }
            return axon_ble_open(file.baseAddress,file.count,nil)
        }
        guard port != nil else { error="Couldn’t open the Bluetooth channel."; reset(p); return }
        central=who; started=Date(); lastReceive=started; status="Opening the Bluetooth channel…"; error=nil
        p.stopAdvertising()
    }
    func peripheralManager(_ p:CBPeripheralManager,central who:CBCentral,didUnsubscribeFrom characteristic:CBCharacteristic) {
        if p === manager, central?.identifier == who.identifier, characteristic.uuid == sendID { reset(p) }
    }
    func peripheralManager(_ p:CBPeripheralManager,didReceiveWrite requests:[CBATTRequest]) {
        guard p === manager, let req=requests.first else { return }
        // Android writes one default-MTU chunk per Write Request, no prepared writes.
        guard requests.count == 1, req.offset == 0, req.central.identifier == central?.identifier,
              req.characteristic.uuid == receiveID, let v=req.value, let port, (3...20).contains(v.count) else {
            p.respond(to:req,withResult:.requestNotSupported); return
        }
        let n=v.withUnsafeBytes { axon_ble_ingest(port,$0.bindMemory(to:UInt8.self).baseAddress,$0.count) }
        if n == 0 { centralWrote=true; lastReceive=Date() }
        p.respond(to:req,withResult:n == 0 ? .success : .unlikelyError)
    }
    func peripheralManagerIsReady(toUpdateSubscribers p:CBPeripheralManager) { if p === manager { pump() } }
    private func pump() {
        guard visible, centralWrote, let p=manager, let port, let tx=indicate, let central else { return }
        if queued == nil {
            var data=[UInt8](repeating:0,count:20)
            let n=data.withUnsafeMutableBufferPointer { axon_ble_take(port,$0.baseAddress,$0.count) }
            if n > 0 && n <= 20 { queued=Array(data.prefix(Int(n))) }
        }
        if let queued, p.updateValue(Data(queued),for:tx,onSubscribedCentrals:[central]) { self.queued=nil }
    }
    func tick() {
        pump()
        guard visible, let port, let p=manager, Date().timeIntervalSince(lastState)>0.10 else { return }
        lastState=Date()
        if Date().timeIntervalSince(lastReceive)>8.2 { error=nil; reset(p); return }
        var id=[UInt8](repeating:0,count:16)
        let previous=phase
        phase=Int(id.withUnsafeMutableBufferPointer { axon_ble_phase(port,$0.baseAddress) })
        if phase==4 && previous != 4 { error=nil }
        if id.contains(where:{$0 != 0}) { remote=hex(id) }
        if phase == -1 { error="Bluetooth connection failed. Try again."; reset(p); return }
        if phase == -2 {
            error="Connection declined. Both people must approve."
            if let rejected, Date().timeIntervalSince(rejected)>0.8 { reset(p); return }
            if rejected == nil { rejected=Date() }
        } else if phase < 4 && Date().timeIntervalSince(started)>60 {
            error="Connection timed out. Both people must approve.";reset(p);return
        }
        if phase == 4 {
            if saved == nil, let remote { saved=remote; defaults.set(remote,forKey:"bluetoothVerified"); error=nil }
            var buf=[UInt8](repeating:0,count:Int(AXON_SESSION_SNAPSHOT_CAP))
            let n=buf.withUnsafeMutableBufferPointer { axon_ble_snapshot(port,$0.baseAddress,$0.count) }
            if n>0 && n<=buf.count,let v=SessionSnapshot(Array(buf.prefix(Int(n)))),v != snapshot { snapshot=v }
        }
        let result=axon_ble_result(port)
        if result != 0 {
            busy=false
            if result>0, let sentDraft,draft == sentDraft { draft="" }
            if result<0 { error="Couldn’t confirm the action. Check the conversation before retrying." }
            sentDraft=nil
        }
    }
    func consent(_ accept:Bool) { if let port { _=axon_ble_auth(port,accept ? 1 : 0) } }
    func forget() {
        defaults.removeObject(forKey:"bluetoothVerified"); saved=nil; snapshot=nil; draft=""; page=0;error=nil
        if let p=manager { reset(p) } else { dropConnection() }
    }
    func send(_ retry:UInt8=0) {
        guard let port, online, !busy, retry != 0 || canSend else { return }
        let text=retry==0 ? Array(draft.utf8) : []
        let code=text.withUnsafeBufferPointer { axon_ble_send(port,$0.baseAddress,$0.count,retry) }
        if code == 0 { busy=true;sentDraft=retry==0 ? draft : nil }
        else { error="Couldn’t send the message." }
    }
}

struct BluetoothShell: View {
    @Environment(\.scenePhase) private var scene
    @StateObject private var model=BluetoothModel()
    @FocusState private var focused:Bool
    private let blue=Color(red:0.13,green:0.30,blue:0.73)
    var body:some View {
        VStack(spacing:0) {
            if model.page == 2 && model.saved != nil { chat }
            else {
                ScrollView {
                    VStack(alignment:.leading,spacing:15) {
                        Text(model.page == 0 ? "Discover" : "Messages").font(.largeTitle.bold())
                        Text("Bluetooth only · no Wi-Fi required").font(.subheadline).foregroundStyle(.secondary)
                        if let error=model.error { Text(error).foregroundStyle(.secondary) }
                        if model.page == 0 { discover } else { messages }
                    }.padding(20).frame(maxWidth:580,alignment:.leading).frame(maxWidth:.infinity)
                }
                Divider(); HStack { tab("Discover","safari",0);tab("Messages","bubble.left.and.bubble.right",1) }.padding(.vertical,7)
            }
        }.preferredColorScheme(.light).tint(blue)
        .onChange(of:scene,initial:true){_,phase in model.scene(phase)}
        .task { while !Task.isCancelled { do { try await Task.sleep(for:.milliseconds(22)) } catch { break };model.tick() } }
        #if os(macOS)
        .task { await macOfflineCapture() }
        #endif
        .confirmationDialog("Forget this connection?",isPresented:$model.confirmForget,titleVisibility:.visible) {
            Button("Forget",role:.destructive){model.forget()};Button("Cancel",role:.cancel){}
        } message:{Text("Axon will stop reconnecting. To reconnect, approve the device again. History stays on this device.")}
    }
    #if os(macOS)
    private func macOfflineCapture() async {
        guard model.noRadio,let arg=ProcessInfo.processInfo.arguments.first(where:{$0.hasPrefix("--capture=")}) else{return}
        try? await Task.sleep(for:.milliseconds(500))
        if let view=NSApp.windows.first(where:{$0.isVisible})?.contentView,let rep=view.bitmapImageRepForCachingDisplay(in:view.bounds){
            view.cacheDisplay(in:view.bounds,to:rep)
            try? rep.representation(using:.png,properties:[:])?.write(to:URL(fileURLWithPath:String(arg.dropFirst(10))))
            print("AXON_BLUETOOTH_MAC radio-disabled native view captured")
            fflush(stdout)
        }
    }
    #endif
    private func tab(_ title:String,_ icon:String,_ page:Int)->some View {
        Button { model.page=page } label: { Label(title,systemImage:icon).frame(maxWidth:.infinity,minHeight:44).foregroundStyle(model.page==page ? blue : .secondary) }.buttonStyle(.plain)
    }
    private func peerRow(_ detail:String) -> some View {
        Button { model.page=2 } label: {
            HStack(spacing:12) {
                Image(systemName:"iphone").frame(width:42,height:42).foregroundStyle(blue).background(blue.opacity(0.1),in:Circle())
                VStack(alignment:.leading){Text(model.title).font(.headline).foregroundStyle(.primary);Text(detail).font(.subheadline).foregroundStyle(.secondary)}
                Spacer();Image(systemName:"chevron.right").font(.footnote).foregroundStyle(.secondary)
            }
        }.buttonStyle(.plain)
    }
    private var codes:some View {
        VStack(alignment:.leading,spacing:12) {
            Text("Check both codes").font(.headline)
            HStack {
                code("Your code",model.own); code("Their code",model.remote)
            }.padding(12).background(blue.opacity(0.06),in:RoundedRectangle(cornerRadius:14))
            Text("Match Your code to Their code on the other phone, and vice versa. Then both tap Connect.").font(.subheadline).foregroundStyle(.secondary)
        }
    }
    private func code(_ label:String,_ value:String?) -> some View {
        VStack(alignment:.leading,spacing:5) {
            Text(label).font(.caption.weight(.semibold)).foregroundStyle(.secondary)
            Text(value.map{String($0.prefix(8))} ?? "—").font(.system(.body,design:.monospaced).bold())
        }.frame(maxWidth:.infinity,alignment:.leading)
    }
    private var discover:some View {
        Group {
            #if targetEnvironment(simulator)
            Text("Bluetooth discovery is disabled in this simulator.").font(.headline)
            Text("Use the unsigned device build with your own development signing for physical BLE testing.").foregroundStyle(.secondary)
            #else
            if model.saved != nil {
                peerRow(model.online ? "●  Online · Bluetooth" : "Offline · Bluetooth reconnect")
                Button("Open chat"){model.page=2}.buttonStyle(.borderedProminent)
            }
            if (model.phase==1 || model.phase==2) && model.saved == nil {
                codes
                if model.phase==1 {
                    HStack { Button("Connect"){model.consent(true)}.buttonStyle(.borderedProminent);Button("Decline"){model.consent(false)} }
                } else { Text("Waiting for the other person to approve…").foregroundStyle(.secondary) }
            } else if model.phase==3 { Text("Verifying the selected peer with PRNS…") }
            else if !model.online { Text(model.status).foregroundStyle(.secondary) }
            if model.phase==0 && !model.noRadio {
                #if os(macOS)
                Text("Make this Mac discoverable. On Android, choose Find devices.").font(.subheadline).foregroundStyle(.secondary)
                #else
                Text("Make this iPhone discoverable. On Android, choose Find devices.").font(.subheadline).foregroundStyle(.secondary)
                #endif
                Button("Make discoverable"){model.discover()}.buttonStyle(.borderedProminent)
            }
            if model.saved != nil { Button("Forget connection",role:.destructive){model.confirmForget=true}.font(.footnote) }
            if !model.noRadio { Button("Stop Bluetooth discovery"){model.stopDiscoverable()}.font(.footnote) }
            #if os(iOS)
            if model.status.contains("permission"),let url=URL(string:UIApplication.openSettingsURLString) { Link("Open Settings",destination:url) }
            #endif
            #endif
            if let own=model.own {Text("This device: \(own.prefix(8))").font(.footnote).foregroundStyle(.secondary)}
        }
    }
    private var messages:some View {
        Group { if model.saved != nil { peerRow(model.snapshot?.rows.last?.text ?? "No messages yet") }
            else { Text("No conversations yet. Approve a device from Discover.").foregroundStyle(.secondary) } }
    }
    private var chat:some View {
        VStack(spacing:0) {
            HStack { Button { focused=false;model.page=1 } label:{Image(systemName:"chevron.left").frame(width:44,height:44)};Spacer()
                VStack{Text(model.title).font(.headline);Text(model.online ? "Online · Bluetooth" : "Offline · Bluetooth reconnect").font(.caption).foregroundStyle(.secondary)}
                Spacer();Color.clear.frame(width:44,height:44) }
            Divider();if let error=model.error {Text(error).font(.footnote).padding(6)}
            GeometryReader { geo in
                if model.snapshot?.rows.isEmpty != false {
                    VStack(spacing:8) {
                        Text("Say hello").font(.headline)
                        Text("Your first message goes directly to this device over Bluetooth.").font(.subheadline).foregroundStyle(.secondary).multilineTextAlignment(.center)
                    }.padding(24).frame(maxWidth:.infinity,maxHeight:.infinity)
                } else { ScrollView {
                VStack(spacing:12) {
                    ForEach(model.snapshot?.rows ?? []) { row in
                        let mine=row.side==0
                        VStack(alignment:mine ? .trailing : .leading,spacing:4) {
                            Text(row.text).padding(11).foregroundStyle(mine ? .white : .primary).background(mine ? blue : Color(white:0.94),in:RoundedRectangle(cornerRadius:16))
                            if mine && row.status==2 { Text("Received by peer").font(.caption2).foregroundStyle(.secondary) }
                            if mine && row.status==1 { Button("Not confirmed · Retry"){model.send(row.messageID)}.font(.caption).disabled(!model.online || model.busy) }
                        }.frame(maxWidth:.infinity,alignment:mine ? .trailing : .leading)
                    }
                }.padding(16).frame(minHeight:geo.size.height,alignment:.bottom)
            }.defaultScrollAnchor(.bottom).scrollDismissesKeyboard(.interactively) } }
            Divider();VStack(alignment:.leading,spacing:4) { HStack(spacing:8) {
                TextField("Message",text:$model.draft,axis:.vertical).lineLimit(1...4).focused($focused).padding(10).background(Color(white:0.96),in:RoundedRectangle(cornerRadius:18))
                Button { model.send() } label:{ Image(systemName:"arrow.up.circle.fill").font(.system(size:32)).frame(width:44,height:44) }.accessibilityLabel("Send").disabled(!model.canSend)
            }
            let n=model.draft.utf8.count
            if n>=132 { Text(n>NativeLab.limit ? "Message too long · \(n) / 160 UTF-8 bytes" : "\(n) / 160 UTF-8 bytes").font(.caption).foregroundStyle(n>NativeLab.limit ? .orange : .secondary) }
            }.padding(12)
        }
    }
}
#endif
