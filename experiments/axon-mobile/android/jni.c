#include <jni.h>
#include "axon_lab.h"

JNIEXPORT jint JNICALL Java_dev_axon_lab_NativeLab_exchangeBytes(
        JNIEnv *env, jclass unused, jbyteArray input, jbyteArray output) {
    (void)unused;
    if (input == NULL || output == NULL) return -1;
    const jsize size = (*env)->GetArrayLength(env, input);
    if (size < 1 || size > AXON_LAB_MAX_TEXT_BYTES ||
        (*env)->GetArrayLength(env, output) < AXON_LAB_MAX_TEXT_BYTES) return -1;
    uint8_t request[AXON_LAB_MAX_TEXT_BYTES];
    uint8_t reply[AXON_LAB_MAX_TEXT_BYTES];
    (*env)->GetByteArrayRegion(env, input, 0, size, (jbyte *)request);
    if ((*env)->ExceptionCheck(env)) return -4;
    const int32_t count = axon_lab_exchange(request, (size_t)size, reply, sizeof reply);
    if (count > AXON_LAB_MAX_TEXT_BYTES) return -4;
    if (count > 0) (*env)->SetByteArrayRegion(env, output, 0, (jsize)count, (const jbyte *)reply);
    return (jint)count;
}

JNIEXPORT jlong JNICALL Java_dev_axon_lab_NativeLab_openSession(JNIEnv *env, jclass unused) {
    (void)env; (void)unused;
    return (jlong)(intptr_t)axon_session_open();
}

JNIEXPORT void JNICALL Java_dev_axon_lab_NativeLab_closeSession(JNIEnv *env, jclass unused, jlong handle) {
    (void)env; (void)unused;
    axon_session_close((AxonLabSession *)(intptr_t)handle);
}

JNIEXPORT jint JNICALL Java_dev_axon_lab_NativeLab_commandSession(
        JNIEnv *env, jclass unused, jlong handle, jint op, jint side, jint arg, jbyteArray input) {
    (void)unused;
    if (op < 1 || op > 4 || side < 0 || side > 1 || arg < 0 || arg > 255) return -1;
    uint8_t text[AXON_LAB_MAX_TEXT_BYTES];
    jsize size = 0;
    if (input != NULL) {
        size = (*env)->GetArrayLength(env, input);
        if (size < 1 || size > AXON_LAB_MAX_TEXT_BYTES) return -1;
        (*env)->GetByteArrayRegion(env, input, 0, size, (jbyte *)text);
        if ((*env)->ExceptionCheck(env)) return -4;
    }
    return axon_session_command((const AxonLabSession *)(intptr_t)handle,
            (uint8_t)op, (uint8_t)side, (uint8_t)arg, size > 0 ? text : NULL, (size_t)size);
}

JNIEXPORT jint JNICALL Java_dev_axon_lab_NativeLab_snapshotSession(
        JNIEnv *env, jclass unused, jlong handle, jbyteArray output) {
    (void)unused;
    if (output == NULL || (*env)->GetArrayLength(env, output) < AXON_SESSION_SNAPSHOT_CAP) return -1;
    uint8_t packet[AXON_SESSION_SNAPSHOT_CAP];
    int32_t count = axon_session_snapshot((const AxonLabSession *)(intptr_t)handle, packet, sizeof packet);
    if (count > AXON_SESSION_SNAPSHOT_CAP) return -4;
    if (count > 0) (*env)->SetByteArrayRegion(env, output, 0, (jsize)count, (const jbyte *)packet);
    return count;
}

JNIEXPORT jlong JNICALL Java_dev_axon_lab_NativeLab_openLocalSession(
        JNIEnv *env, jclass unused, jbyteArray directory) {
    (void)unused;
    if (directory == NULL) return 0;
    const jsize size = (*env)->GetArrayLength(env, directory);
    uint8_t path[4096];
    if (size < 1 || size > (jsize)sizeof path) return 0;
    (*env)->GetByteArrayRegion(env, directory, 0, size, (jbyte *)path);
    if ((*env)->ExceptionCheck(env)) return 0;
    return (jlong)(intptr_t)axon_session_open_local(path, (size_t)size);
}

JNIEXPORT jlong JNICALL Java_dev_axon_lab_NativeLab_openPeer(JNIEnv *env, jclass unused, jbyteArray directory) {
    (void)unused;
    if (directory == NULL) return 0;
    jsize size = (*env)->GetArrayLength(env, directory);
    uint8_t path[4096];
    if (size < 1 || size > (jsize)sizeof path) return 0;
    (*env)->GetByteArrayRegion(env, directory, 0, size, (jbyte *)path);
    if ((*env)->ExceptionCheck(env)) return 0;
    return (jlong)(intptr_t)axon_peer_open(path, (size_t)size, 0, AXON_DEMO_PEER_PORT);
}
JNIEXPORT void JNICALL Java_dev_axon_lab_NativeLab_closePeer(JNIEnv *env, jclass unused, jlong handle) {
    (void)env; (void)unused;
    axon_peer_close((AxonPeerHandle *)(intptr_t)handle);
}
JNIEXPORT jint JNICALL Java_dev_axon_lab_NativeLab_commandPeer(
        JNIEnv *env, jclass unused, jlong handle, jint op, jint id, jbyteArray input) {
    (void)unused;
    if ((op != 3 && op != 4 && op != 5) || id < 0 || id > 255) return -1;
    uint8_t text[AXON_LAB_MAX_TEXT_BYTES];
    jsize size = 0;
    if (input != NULL) {
        size = (*env)->GetArrayLength(env, input);
        if (size < 1 || size > AXON_LAB_MAX_TEXT_BYTES) return -1;
        (*env)->GetByteArrayRegion(env, input, 0, size, (jbyte *)text);
        if ((*env)->ExceptionCheck(env)) return -4;
    }
    return axon_peer_command((const AxonPeerHandle *)(intptr_t)handle, (uint8_t)op,
                             (uint8_t)id, size > 0 ? text : NULL, (size_t)size);
}
JNIEXPORT jint JNICALL Java_dev_axon_lab_NativeLab_snapshotPeer(
        JNIEnv *env, jclass unused, jlong handle, jbyteArray output) {
    (void)unused;
    if (output == NULL || (*env)->GetArrayLength(env, output) < AXON_SESSION_SNAPSHOT_CAP) return -1;
    uint8_t packet[AXON_SESSION_SNAPSHOT_CAP];
    int32_t count = axon_peer_snapshot((const AxonPeerHandle *)(intptr_t)handle, packet, sizeof packet);
    if (count > AXON_SESSION_SNAPSHOT_CAP) return -4;
    if (count > 0) (*env)->SetByteArrayRegion(env, output, 0, (jsize)count, (const jbyte *)packet);
    return count;
}
