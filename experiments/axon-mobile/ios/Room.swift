#if AXON_ROOM
import SwiftUI
import Foundation
#if os(macOS)
import AppKit
#endif

private let names = ["Mac", "iPhone", "Pixel", "Android"]
private struct RoomRow: Identifiable, Equatable, Sendable {
    let seq: UInt8, author: UInt8, origin: UInt8, status: UInt8, receipts: UInt8
    let text: String
    var id: Int { Int(author)*256 + Int(origin) }
}
private struct RoomSnapshot: Equatable, Sendable {
    let part: UInt8, connected: UInt8, error: UInt8
    let rows: [RoomRow]
    init?(_ a: [UInt8]) {
        guard a.count >= 4, a[0] < 4, a[3] <= 64 else { return nil }
        part=a[0]; connected=a[1];error=a[2];var i=4;var rows=[RoomRow]()
        for _ in 0..<a[3] {
            guard i+6<=a.count,a[i+1]<4 else{return nil}
            let end=i+6+Int(a[i+5]);guard end<=a.count,let text=String(bytes:a[(i+6)..<end],encoding:.utf8)else{return nil}
            rows.append(RoomRow(seq:a[i],author:a[i+1],origin:a[i+2],status:a[i+3],receipts:a[i+4],text:text));i=end
        }
        guard i==a.count else{return nil};self.rows=rows
    }
}
private actor RoomNative {
    private var handle: OpaquePointer?
    private let participant: UInt8
    init(_ participant:UInt8){self.participant=participant}
    func open()->Bool {
        if handle != nil{return true}
        #if os(macOS)
        let path=ProcessInfo.processInfo.environment["AXON_ROOM_ROOT"] ?? Bundle.main.bundleURL.deletingLastPathComponent().appendingPathComponent("runtime/host").path
        #else
        let path=FileManager.default.urls(for:.applicationSupportDirectory,in:.userDomainMask)[0].appendingPathComponent(ProcessInfo.processInfo.arguments.contains("--room-usb") ? "RoomUSB" : "Room",isDirectory:true).path
        #endif
        handle=Array(path.utf8).withUnsafeBufferPointer{axon_room_open($0.baseAddress,$0.count,participant)};return handle != nil
    }
    func snapshot()->RoomSnapshot? {
        guard let handle else{return nil};var bytes=[UInt8](repeating:0,count:9000)
        let n=bytes.withUnsafeMutableBufferPointer{axon_room_view(handle,$0.baseAddress,$0.count)}
        return n>0&&n<=bytes.count ? RoomSnapshot(Array(bytes.prefix(Int(n)))) : nil
    }
    func send(_ text:String)->Int32 {
        guard let handle else{return -4};return Array(text.utf8).withUnsafeBufferPointer{axon_room_send(handle,$0.baseAddress,$0.count)}
    }
    deinit {if let handle{axon_room_close(handle)}}
}
@MainActor private final class RoomModel:ObservableObject {
    #if os(macOS)
    let part:UInt8=0
    #else
    let part:UInt8=1
    #endif
    private lazy var native=RoomNative(part)
    @Published var snapshot:RoomSnapshot?
    @Published var draft=""
    @Published var error:String?
    @Published var sending=false
    var canSend:Bool{snapshot != nil && !sending && !draft.trimmingCharacters(in:.whitespacesAndNewlines).isEmpty && draft.utf8.count<=125 && (part==0 || snapshot!.connected&1 != 0)}
    func start()async{if !(await native.open()){error="Room setup is missing or its port is busy. Use the room kit launcher."}}
    func poll()async {
        if let state=await native.snapshot(),state != snapshot{snapshot=state}
        #if AXON_ROOM_QA
        qa()
        #endif
    }
    func send(){
        guard canSend else{return};let text=draft;sending=true
        Task {let code=await native.send(text);sending=false
            if code==0{if draft==text{draft=""};error=nil}else{error="Couldn’t queue this message."}
        }
    }
    #if AXON_ROOM_QA
    private let args=ProcessInfo.processInfo.arguments
    private var last="",fixture=false,captured=false
    private func qa(){
        guard args.contains("--room-check"),let snapshot else{return}
        let rows=snapshot.rows.map{"\($0.seq),\($0.author),\($0.status),\($0.receipts),\($0.text)"}.joined(separator:"|")
        let line="AXON_ROOM member=\(part) mask=\(snapshot.connected) rows=\(rows)"
        if last != line {last=line;FileHandle.standardOutput.write(Data((line+"\n").utf8))}
        if !fixture,(part != 0 ? snapshot.connected&1 != 0 : snapshot.connected==15),let text=args.first(where:{$0.hasPrefix("--room-send=")}){
            fixture=true;draft=String(text.dropFirst(12));send()
        }
        #if os(macOS)
        if !captured,let path=args.first(where:{$0.hasPrefix("--room-capture=")}),snapshot.rows.count>=4,snapshot.rows.allSatisfy({$0.receipts==14}){
            captured=true;Task {try? await Task.sleep(for:.milliseconds(350));if let view=NSApp.windows.first(where:{$0.isVisible})?.contentView,
                let rep=view.bitmapImageRepForCachingDisplay(in:view.bounds){view.cacheDisplay(in:view.bounds,to:rep);try? rep.representation(using:.png,properties:[:])?.write(to:URL(fileURLWithPath:String(path.dropFirst(15))))}}
        }
        #endif
    }
    #endif
}
struct RoomShell:View {
    @StateObject private var model=RoomModel()
    private let blue=Color(red:0.13,green:0.30,blue:0.73)
    var body:some View {
        VStack(alignment:.leading,spacing:0){
            HStack(alignment:.top){VStack(alignment:.leading,spacing:4){Text("Axon Room").font(.title.bold());Text("You’re \(names[Int(model.part)])").font(.subheadline).foregroundStyle(.secondary)};Spacer();Text("4 participants").font(.footnote.weight(.semibold)).foregroundStyle(.secondary)}.padding(16)
            VStack(alignment:.leading,spacing:9){
                if model.part==0{
                    HStack(spacing:12){ForEach(0..<4){n in Label(names[n],systemImage:(model.snapshot?.connected ?? 1)&(1<<n) != 0 ? "circle.fill":"circle").font(.caption).foregroundStyle((model.snapshot?.connected ?? 1)&(1<<n) != 0 ? blue : .secondary)}}
                }else{
                    Label((model.snapshot?.connected ?? 0)&1 != 0 ? "Connected to Mac host":"Offline · reconnecting to Mac",systemImage:(model.snapshot?.connected ?? 0)&1 != 0 ? "circle.fill":"circle").font(.caption.weight(.semibold)).foregroundStyle(.secondary)
                }
                if let error=model.error{Text(error).font(.footnote).foregroundStyle(.orange)}
                if model.snapshot?.error != 0 && model.snapshot != nil{Text("Room limit reached or a message could not be saved.").font(.footnote).foregroundStyle(.orange)}
            }.padding(.horizontal,16).padding(.bottom,12)
            Divider()
            if model.snapshot?.rows.isEmpty != false {VStack(spacing:8){Text("Start the conversation").font(.headline);Text("Messages go through the Mac host over local PRNS links.").font(.subheadline).foregroundStyle(.secondary)}.padding(22).frame(maxWidth:.infinity,maxHeight:.infinity)}
            else{ScrollView{VStack(spacing:12){ForEach(model.snapshot?.rows ?? []) { row in
                let mine=row.author==model.part
                VStack(alignment:mine ? .trailing:.leading,spacing:3){
                    Text(mine ? "You":names[Int(row.author)]).font(.caption.weight(.semibold)).foregroundStyle(.secondary)
                    Text(row.text).padding(.horizontal,13).padding(.vertical,9).foregroundStyle(mine ? .white:.primary).background(mine ? blue:Color.gray.opacity(0.13),in:RoundedRectangle(cornerRadius:15))
                    if model.part==0{Text("Saved by \(row.receipts.nonzeroBitCount)/3 guests").font(.caption2).foregroundStyle(.secondary)}
                    else if mine{Text(row.seq==0 ? "Waiting for host":"Accepted by Mac host").font(.caption2).foregroundStyle(.secondary)}
                }.frame(maxWidth:.infinity,alignment:mine ? .trailing:.leading)
            }}.padding(16)}.defaultScrollAnchor(.bottom)}
            Divider();HStack(alignment:.bottom,spacing:9){
                TextField("Message the room",text:$model.draft,axis:.vertical).lineLimit(1...4).textFieldStyle(.plain).padding(11).background(Color.gray.opacity(0.10),in:RoundedRectangle(cornerRadius:17)).accessibilityIdentifier("room.composer")
                Button{model.send()}label:{Image(systemName:"arrow.up.circle.fill").font(.system(size:32)).frame(width:42,height:42)}.buttonStyle(.plain).foregroundStyle(model.canSend ? blue : .secondary).disabled(!model.canSend).accessibilityLabel("Send")
            }.padding(12)
            if model.draft.utf8.count>105{Text("\(model.draft.utf8.count) / 125 UTF-8 bytes").font(.caption).padding(.horizontal,16).padding(.bottom,6)}
        }.frame(maxWidth:.infinity,maxHeight:.infinity).tint(blue).preferredColorScheme(.light)
            .task {await model.start();while !Task.isCancelled{do{try await Task.sleep(for:.milliseconds(120))}catch{break};await model.poll()}}
    }
}
#endif
