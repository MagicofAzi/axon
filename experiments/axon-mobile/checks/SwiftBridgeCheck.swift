import Foundation

@main
struct SwiftBridgeCheck {
    static func main() async {
        let session = NativeSession()
        let start = await session.execute(.connect)
        precondition(start.code == 0 && start.snapshot?.rows.isEmpty == true)
        let first = await session.execute(.send(0, "Swift A 👋", withhold: false))
        let second = await session.execute(.send(1, "Swift B → A", withhold: true))
        precondition(first.snapshot?.rows.first?.status == 2)
        precondition(second.code == 1 && second.snapshot?.rows.last?.text == "Swift B → A"
                     && second.snapshot?.rows.last?.status == 1 && second.snapshot?.rows.last?.admitted == true)
        let paused = await session.execute(.disconnect)
        precondition(paused.snapshot?.connected == false && paused.snapshot?.rows.count == 2)
        let offline = await session.execute(.send(0, "should not allocate", withhold: false))
        precondition(offline.code < 0 && offline.snapshot?.rows.count == 2)
        let resumed = await session.execute(.connect)
        precondition(resumed.snapshot?.connected == true)
        let retried = await session.execute(.retry(1, 1))
        precondition(retried.snapshot?.rows.last?.status == 2 && retried.snapshot?.inboxA == 1 && retried.snapshot?.rows.count == 2)
        await session.close()
        let reset = await session.execute(.connect)
        precondition(reset.snapshot?.rows.isEmpty == true)
        await session.close()
        print("Swift/C live session: two directions, lost receipt, pause/reconnect, same-ID dedup, fresh owner empty")
        if let root = ProcessInfo.processInfo.environment["AXON_TEST_JOURNAL_ROOT"] {
            let directory = URL(fileURLWithPath: root).appendingPathComponent("swift-" + UUID().uuidString)
            let one = NativeSession(testDirectory: directory)
            let opened = await one.execute(.connect)
            precondition(opened.snapshot?.connected == true)
            let lost = await one.execute(.send(0, "Swift journal 👋", withhold: true))
            precondition(lost.snapshot?.rows.first?.status == 1 && lost.snapshot?.inboxB == 1)
            await one.close()
            let two = NativeSession(testDirectory: directory)
            let restored = await two.execute(.connect)
            precondition(restored.snapshot?.rows.first?.text == "Swift journal 👋" && restored.snapshot?.inboxB == 1)
            let confirmed = await two.execute(.retry(0, 1))
            precondition(confirmed.snapshot?.rows.first?.status == 2 && confirmed.snapshot?.inboxB == 1)
            await two.close()
            print("Swift/C journal: persisted a withheld receipt and reopened with same-ID dedup")
        }
    }
}
