package dev.axon.lab;

final class BleNative {
    static { System.loadLibrary("axon_lab"); }
    static native long open(byte[] path, byte[] verified);
    static native void close(long p);
    static native int ingest(long p, byte[] chunk);
    static native int take(long p, byte[] chunk);
    static native int auth(long p, boolean accept);
    static native int phase(long p, byte[] remote);
    static native int snapshot(long p, byte[] out);
    static native int send(long p, byte[] text, int retry);
    static native int result(long p);
}
