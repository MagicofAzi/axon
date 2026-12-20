package dev.axon.lab;

import java.nio.charset.StandardCharsets;
import java.io.File;
import java.util.ArrayList;
import java.util.HashSet;
import java.util.List;
import java.util.Set;

final class NativeLab {
    static final int LIMIT = 160;

    static { System.loadLibrary("axon_lab"); }

    private NativeLab() { }
    private static native int exchangeBytes(byte[] request, byte[] reply);

    static String exchange(String text) {
        byte[] reply = new byte[LIMIT];
        int code = exchangeBytes(text.getBytes(StandardCharsets.UTF_8), reply);
        if (code <= 0 || code > reply.length) return null;
        return new String(reply, 0, code, StandardCharsets.UTF_8);
    }

    private static native long openSession();
    private static native long openLocalSession(byte[] path);
    private static native void closeSession(long handle);
    private static native int commandSession(long handle, int op, int side, int arg, byte[] text);
    private static native int snapshotSession(long handle, byte[] output);

    private static native long openPeer(byte[] path);
    private static native void closePeer(long handle);
    private static native int commandPeer(long handle, int op, int id, byte[] input);
    private static native int snapshotPeer(long handle, byte[] output);

    static native byte[] nearbyIdentity(byte[] path);
    private static native int nearbyHistory(byte[] path, byte[] peer, byte[] out);
    static Snapshot nearbyRead(byte[] path, byte[] peer) {
        byte[] out = new byte[10563];
        return parse(out, nearbyHistory(path, peer, out));
    }
    private static native long nearbyOpen(byte[] path, byte[] peer, int local, int remote, int prefix);

    // Confined to the Nearby activity's worker. No static identity or fallback address.
    static final class LanPeer implements AutoCloseable {
        private long handle;
        boolean open(byte[] path, byte[] pin, int local, int remote, int prefix) {
            close();
            handle = nearbyOpen(path, pin, local, remote, prefix);
            return handle != 0;
        }
        Snapshot poll() {
            if (handle == 0) return null;
            byte[] bytes = new byte[10563];
            return parse(bytes, snapshotPeer(handle, bytes));
        }
        int send(String text) { return handle == 0 ? -3 : commandPeer(handle, 3, 0, text.getBytes(StandardCharsets.UTF_8)); }
        int retry(int id) { return handle == 0 ? -3 : commandPeer(handle, 4, id, null); }
        @Override public void close() { if (handle != 0) closePeer(handle); handle = 0; }
    }

    // One remote peer, separate from Local chat. Confined to the same owning worker.
    static final class Peer implements AutoCloseable {
        private final File directory;
        private long handle;
        Peer(File directory) { this.directory = directory; }
        boolean provisioned() { return new File(directory, "session.axon").isFile(); }
        Outcome connect() {
            if (handle == 0 && provisioned()) handle = openPeer(directory.getAbsolutePath().getBytes(StandardCharsets.UTF_8));
            return result(handle == 0 ? -6 : 0);
        }
        Outcome poll() { return result(0); }
        Outcome send(String text) { return result(handle == 0 ? -3 : commandPeer(handle, 3, 0, text.getBytes(StandardCharsets.UTF_8))); }
        Outcome retry(int id) { return result(handle == 0 ? -3 : commandPeer(handle, 4, id, null)); }
        int withholdReceipt(int id) { return handle == 0 ? -3 : commandPeer(handle, 5, id, null); }
        private Outcome result(int code) {
            if (handle == 0) return new Outcome(code, null);
            byte[] bytes = new byte[10563];
            return new Outcome(code, parse(bytes, snapshotPeer(handle, bytes)));
        }
        @Override public void close() { if (handle != 0) closePeer(handle); handle = 0; }
    }

    static final class Row {
        final int side, id, status;
        final boolean admitted;
        final String text;
        Row(int side, int id, int status, boolean admitted, String text) {
            this.side = side; this.id = id; this.status = status; this.admitted = admitted; this.text = text;
        }
    }

    static final class Snapshot {
        final boolean connected;
        final int inboxA, inboxB;
        final List<Row> rows;
        Snapshot(boolean connected, int inboxA, int inboxB, List<Row> rows) {
            this.connected = connected; this.inboxA = inboxA; this.inboxB = inboxB; this.rows = rows;
        }
    }

    static final class Outcome {
        final int code;
        final Snapshot view;
        Outcome(int code, Snapshot view) { this.code = code; this.view = view; }
    }

    // Confined to the owning worker, including close.
    static final class Session implements AutoCloseable {
        private long handle;
        private final File directory;
        Session() { this(null); }
        Session(File directory) { this.directory = directory; }
        Outcome connect() {
            if (handle == 0) {
                if (directory == null) handle = openSession();
                else {
                    if (!directory.isDirectory() && !directory.mkdirs()) return new Outcome(-6, null);
                    handle = openLocalSession(directory.getAbsolutePath().getBytes(StandardCharsets.UTF_8));
                    if (handle == 0) return new Outcome(-6, null);
                }
            }
            return command(1, 0, 0, null);
        }
        Outcome poll() { return new Outcome(0, read()); }
        Outcome disconnect() { return command(2, 0, 0, null); }
        Outcome send(int side, String text, boolean withhold) {
            return command(3, side, withhold ? 1 : 0, text.getBytes(StandardCharsets.UTF_8));
        }
        Outcome retry(int side, int id) { return command(4, side, id, null); }
        private Outcome command(int op, int side, int arg, byte[] text) {
            if (handle == 0) return new Outcome(-4, null);
            return new Outcome(commandSession(handle, op, side, arg, text), read());
        }
        private Snapshot read() {
            if (handle == 0) return null;
            byte[] data = new byte[10563];
            return parse(data, snapshotSession(handle, data));
        }
        @Override public void close() {
            if (handle != 0) closeSession(handle);
            handle = 0;
        }
    }

    private static Snapshot parse(byte[] bytes, int size) {
        if (size < 3 || size > bytes.length || u(bytes[0]) > 1 || u(bytes[1]) > 32 || u(bytes[2]) > 32) return null;
        List<Row> rows = new ArrayList<>();
        Set<Integer> ids = new HashSet<>();
        for (int i = 3; i < size; ) {
            if (size - i < 5) return null;
            int side = u(bytes[i]), id = u(bytes[i+1]), status = u(bytes[i+2]);
            int admitted = u(bytes[i+3]), length = u(bytes[i+4]);
            if (side > 1 || id < 1 || id > 32 || status > 2 || admitted > 1 || length < 1 || length > LIMIT
                    || size - i - 5 < length || !ids.add(side * 256 + id)) return null;
            rows.add(new Row(side, id, status, admitted == 1, new String(bytes, i+5, length, StandardCharsets.UTF_8)));
            i += length+5;
        }
        return new Snapshot(bytes[0] == 1, u(bytes[1]), u(bytes[2]), rows);
    }

    private static int u(byte value) { return value & 255; }
}
