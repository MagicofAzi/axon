package dev.axon.lab;

import java.io.File;
import java.nio.file.Files;
import java.nio.file.Paths;

public final class JavaBridgeCheck {
    private static void require(boolean question, String message) {
        if (!question) throw new AssertionError(message);
    }
    public static void main(String[] args) throws Exception {
        try (NativeLab.Session session = new NativeLab.Session()) {
            NativeLab.Outcome initial = session.connect();
            require(initial.code == 0 && initial.view.connected && initial.view.rows.isEmpty(), "fresh");
            NativeLab.Outcome first = session.send(0, "Java A \ud83d\udc4b", true);
            NativeLab.Outcome second = session.send(1, "Java B", false);
            require(first.code == 1 && first.view.rows.get(0).status == 1 && first.view.rows.get(0).admitted, "receipt loss");
            require(second.code == 1 && second.view.rows.get(1).status == 2 && second.view.inboxA == 1, "independent B");
            NativeLab.Outcome paused = session.disconnect();
            require(paused.code == 0 && !paused.view.connected && paused.view.rows.size() == 2, "pause retains state");
            require(session.retry(0, 1).code < 0, "reject paused retry");
            require(session.connect().view.connected, "reconnect");
            NativeLab.Outcome retry = session.retry(0, 1);
            require(retry.code == 1 && retry.view.rows.get(0).status == 2 && retry.view.inboxB == 1 && retry.view.rows.size() == 2, "dedup");
        }
        try (NativeLab.Session fresh = new NativeLab.Session()) {
            require(fresh.connect().view.rows.isEmpty(), "fresh owner empty");
        }
        System.out.println("Java/JNI live session: two directions, lost receipt, pause/reconnect, same-ID dedup, fresh owner empty");
        String root = System.getenv("AXON_TEST_JOURNAL_ROOT");
        if (root != null) {
            File journal = Files.createTempDirectory(Paths.get(root), "jni-").toFile();
            try (NativeLab.Session first = new NativeLab.Session(journal)) {
                require(first.connect().view.connected, "persistent connect");
                NativeLab.Outcome lost = first.send(1, "Persisted JNI", true);
                require(lost.view.inboxA == 1 && lost.view.rows.get(0).status == 1, "persistent loss");
            }
            try (NativeLab.Session reopened = new NativeLab.Session(journal)) {
                NativeLab.Snapshot restored = reopened.connect().view;
                require(restored.inboxA == 1 && restored.rows.get(0).text.equals("Persisted JNI"), "persistent restore");
                NativeLab.Snapshot confirmed = reopened.retry(1, 1).view;
                require(confirmed.inboxA == 1 && confirmed.rows.get(0).status == 2, "persistent dedup");
            }
            System.out.println("Java/JNI journal: persisted a withheld receipt and reopened with same-ID dedup");
        }
    }
}
