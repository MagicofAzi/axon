#!/bin/bash
# Run from checkout root with the previously audited, complete isolated cache.
# This script never runs rustup, uses a package manager, signs an APK, or deploys.
set -euo pipefail
repo=$(pwd -P)
src="$repo/experiments/axon-mobile"
default_cache="$repo/scratch/axon-peer-store-cache-path"
if [[ -f "$repo/scratch/axon-multiproc-cache-path" ]]; then
    default_cache="$repo/scratch/axon-multiproc-cache-path"
fi
cache=${AXON_LAB_CACHE:-$(cat "$default_cache")}
cache=$(cd "$cache" && pwd -P)
case "$cache" in "$repo"/scratch/*) ;; *) echo 'Cache must be inside this checkout’s scratch directory.' >&2; exit 2;; esac
case "$cache" in *\"*|*\\*) echo 'Unsupported cache path.' >&2; exit 2;; esac
rustup_home=${RUSTUP_HOME:-$HOME/.rustup}
apple="$rustup_home/toolchains/1.97.1-aarch64-apple-darwin/bin"
android_rust="$rustup_home/toolchains/stable-aarch64-apple-darwin/bin"
xcode=${AXON_XCODE:-/Applications/Xcode.app/Contents/Developer}
xt="$xcode/Toolchains/XcodeDefault.xctoolchain/usr/bin"
mac_sdk="$xcode/Platforms/MacOSX.platform/Developer/SDKs/MacOSX.sdk"
ios_sdk="$xcode/Platforms/iPhoneSimulator.platform/Developer/SDKs/iPhoneSimulator.sdk"
android=${ANDROID_HOME:-$HOME/Library/Android/sdk}
ndk="$android/ndk/27.1.12297006/toolchains/llvm/prebuilt/darwin-x86_64"
bt="$android/build-tools/37.0.0"
android_jar="$android/platforms/android-37.0/android.jar"
jdk=${AXON_JDK:-/opt/homebrew/opt/openjdk@17/libexec/openjdk.jdk/Contents/Home}
manifest="$src/native/Cargo.toml"
mkdir -p "$cache/home" "$cache/tmp" "$cache/mobile-output" "$cache/journal-tests"
build_profile="$cache/build.sb"
run_profile="$cache/runtime.sb"
cat > "$build_profile" <<SB
(version 1)
(allow default)
(deny network*)
(deny file-write*)
(allow file-write* (subpath "$cache") (literal "/dev/null"))
SB
cat > "$run_profile" <<SB
(version 1)
(allow default)
(deny network*)
(allow network-bind (local ip "localhost:*"))
(allow network-inbound (local ip "localhost:*"))
(allow network-outbound (remote ip "localhost:*"))
(deny file-write*)
(allow file-write* (subpath "$cache/journal-tests") (literal "/dev/null"))
SB

cargo_apple() {
    local sdk=$1
    shift
    /usr/bin/env -i HOME="$cache/home" PATH="$apple:$xt:/usr/bin:/bin" TMPDIR="$cache/tmp" \
        SDKROOT="$sdk" RUSTC="$apple/rustc" RUSTUP_TOOLCHAIN=1.97.1 CARGO_HOME="$cache/cargo" \
        CARGO_TARGET_DIR="$cache/target" CARGO_NET_OFFLINE=true \
        CARGO_TARGET_AARCH64_APPLE_DARWIN_LINKER="$xt/clang" \
        CARGO_TARGET_AARCH64_APPLE_IOS_SIM_LINKER="$xt/clang" CARGO_TARGET_AARCH64_APPLE_IOS_LINKER="$xt/clang" \
        /usr/bin/sandbox-exec -f "$build_profile" "$apple/cargo" "$@"
}

cargo_android() {
    /usr/bin/env -i HOME="$cache/home" PATH="$android_rust:$ndk/bin:/usr/bin:/bin" TMPDIR="$cache/tmp" \
        RUSTC="$android_rust/rustc" RUSTUP_TOOLCHAIN=stable CARGO_HOME="$cache/cargo" \
        CARGO_TARGET_DIR="$cache/target-android" CARGO_NET_OFFLINE=true \
        CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$ndk/bin/aarch64-linux-android24-clang" \
        /usr/bin/sandbox-exec -f "$build_profile" "$android_rust/cargo" "$@"
}

bounded_run() {
    /usr/bin/python3 - "$cache" "$@" <<'PY'
import os, pathlib, subprocess, sys, time
cache = pathlib.Path(sys.argv[1]); program = sys.argv[2:]; start = time.monotonic()
env = dict(PATH='/usr/bin:/bin', HOME=str(cache/'home'), AXON_TEST_JOURNAL_ROOT=str(cache/'journal-tests'))
if stack := os.environ.get('AXON_TEST_STACK'):
    env['RUST_MIN_STACK'] = stack
if peer_bin := os.environ.get('AXON_PEER_BIN'):
    env['AXON_PEER_BIN'] = peer_bin
timeout = int(os.environ.get('AXON_TEST_TIMEOUT', '15'))
result = subprocess.run(['/usr/bin/sandbox-exec', '-f', str(cache/'runtime.sb'), *program],
                        env=env,
                        cwd=cache, timeout=timeout)
print(f'exit={result.returncode}; wall={time.monotonic()-start:.3f}s')
sys.exit(result.returncode)
PY
}

case "${1:-}" in
smoke)
    cargo_apple "$mac_sdk" build --locked --offline --target aarch64-apple-darwin \
        --manifest-path "$repo/experiments/prns-smoke/Cargo.toml" --bin prns-loopback-smoke
    AXON_TEST_STACK=268435456 bounded_run "$cache/target/aarch64-apple-darwin/debug/prns-loopback-smoke"
    ;;
host)
    json="$cache/mobile-host-build.jsonl"
    cargo_apple "$mac_sdk" test --locked --offline --target aarch64-apple-darwin \
        --manifest-path "$manifest" --lib --no-run --message-format=json > "$json"
    exe=$(/usr/bin/python3 - "$json" <<'PY'
import json, sys
for line in open(sys.argv[1]):
    m = json.loads(line)
    if m.get('executable') and m['profile']['test']:
        print(m['executable'])
        break
else:
    sys.exit('No test executable reported')
PY
)
    AXON_TEST_TIMEOUT=32 bounded_run "$exe" --test-threads=1 --nocapture
    cargo_apple "$mac_sdk" build --locked --offline --target aarch64-apple-darwin \
        --manifest-path "$manifest" --lib
    out="$cache/mobile-output/host-checks"
    mkdir -p "$out/classes"
    lib="$cache/target/aarch64-apple-darwin/debug/libaxon_mobile_lab.a"
    run_apple() {
        /usr/bin/env -i HOME="$cache/home" PATH="$xt:$jdk/bin:/usr/bin:/bin" TMPDIR="$cache/tmp" \
            SDKROOT="$mac_sdk" /usr/bin/sandbox-exec -f "$build_profile" "$@"
    }
    run_apple "$xt/swiftc" -sdk "$mac_sdk" -module-cache-path "$cache/mac-module-cache" \
        -import-objc-header "$src/native/axon_lab.h" "$src/ios/NativeLab.swift" \
        "$src/checks/SwiftBridgeCheck.swift" "$lib" -o "$out/swift-bridge-check"
    bounded_run "$out/swift-bridge-check"
    run_apple "$xt/clang" -std=c11 -Wall -Wextra -Werror -dynamiclib -I"$src/native" \
        -I"$jdk/include" -I"$jdk/include/darwin" "$src/android/jni.c" "$lib" -o "$out/libaxon_lab.dylib"
    run_apple "$jdk/bin/javac" --release 8 -d "$out/classes" \
        "$src/android/src/dev/axon/lab/NativeLab.java" "$src/checks/JavaBridgeCheck.java"
    bounded_run "$jdk/bin/java" -XX:-UsePerfData "-Djava.io.tmpdir=$cache/tmp" \
        "-Djava.library.path=$out" -cp "$out/classes" dev.axon.lab.JavaBridgeCheck
    ;;
model)
    json="$cache/model-build.jsonl"
    cargo_apple "$mac_sdk" test --locked --offline --target aarch64-apple-darwin \
        --manifest-path "$manifest" --lib --test prns_queue --no-run --message-format=json > "$json"
    for test in axon_mobile_lab prns_queue; do
        exe=$(/usr/bin/python3 - "$json" "$test" <<'PYTHON'
import json, sys
for line in open(sys.argv[1]):
    m = json.loads(line)
    if m.get('executable') and m['profile']['test'] and m['target']['name'] == sys.argv[2]:
        print(m['executable'])
        break
else:
    sys.exit('No matching test executable reported')
PYTHON
)
        if [[ "$test" == axon_mobile_lab ]]; then
            # The filter uses the complete nested test path to ensure one test actually ran.
            bounded_run "$exe" journal::receipt_model::explores_all_reachable_receipt_states_and_rejects_mutants --exact --nocapture
        else
            bounded_run "$exe" --nocapture
        fi
    done
    ;;
multiproc)
    cargo_apple "$mac_sdk" build --locked --offline --target aarch64-apple-darwin \
        --manifest-path "$manifest" --bin axon-peer-node
    json="$cache/multiproc-build.jsonl"
    cargo_apple "$mac_sdk" test --locked --offline --target aarch64-apple-darwin \
        --manifest-path "$manifest" --test separate_processes --no-run --message-format=json > "$json"
    exe=$(/usr/bin/python3 - "$json" <<'PY'
import json, sys
for line in open(sys.argv[1]):
    m = json.loads(line)
    if m.get('executable') and m['profile']['test']:
        print(m['executable'])
        break
else:
    sys.exit('No test executable reported')
PY
)
    AXON_PEER_BIN="$cache/target/aarch64-apple-darwin/debug/axon-peer-node" AXON_TEST_TIMEOUT=60 \
        bounded_run "$exe" --test-threads=1 --nocapture
    ;;
ios|ios-device)
    target=aarch64-apple-ios-sim
    swift_target=arm64-apple-ios17.0-simulator
    app=AxonLab
    if [[ "$1" == ios-device ]]; then
        target=aarch64-apple-ios
        swift_target=arm64-apple-ios17.0
        ios_sdk="$xcode/Platforms/iPhoneOS.platform/Developer/SDKs/iPhoneOS.sdk"
    fi
    if [[ ! -d "$ios_sdk" ]]; then echo 'Installed iOS simulator SDK is required.' >&2; exit 2; fi
    cargo_apple "$ios_sdk" tree --locked --offline --target "$target" \
        --manifest-path "$manifest" -e normal,build > "$cache/ios-tree.txt"
    out="$cache/mobile-output/AxonLab.app"
    swift_flags=()
    if [[ "${AXON_ROOM:-0}" == 1 ]]; then
        if [[ "$1" == ios-device ]]; then echo 'Room demo uses the simulator only.' >&2; exit 2; fi
        app=AxonRoom; out="$cache/mobile-output/room-simulator/$app.app"
        swift_flags+=(-D AXON_ROOM -D AXON_ROOM_QA)
    elif [[ "${AXON_BLUETOOTH:-0}" == 1 ]]; then
        app=AxonBluetooth
        platform=simulator; if [[ "$1" == ios-device ]]; then platform=iphoneos; fi
        out="$cache/mobile-output/bluetooth-$platform/$app.app"
        swift_flags+=(-D AXON_BLUETOOTH)
    elif [[ "$1" == ios-device || "${AXON_NEARBY:-0}" == 1 ]]; then
        app=AxonNearby
        platform=simulator; if [[ "$1" == ios-device ]]; then platform=iphoneos; fi
        out="$cache/mobile-output/nearby-$platform/$app.app"
        swift_flags+=(-D AXON_NEARBY)
    elif [[ "${AXON_DEVICE_UI_TEST:-0}" == 1 ]]; then swift_flags+=(-D AXON_DEVICE_SMOKE); fi
    cargo_flags=()
    if [[ "$app" == AxonLab && "${AXON_SIM_UI_SMOKE:-0}" == 1 ]]; then
        out="$cache/mobile-output/ui-smoke/AxonLab.app"
        swift_flags+=(-D AXON_SIM_SMOKE)
        cargo_flags+=(--features sim-interrupt)
    fi
    cargo_apple "$ios_sdk" build --locked --offline --target "$target" \
        --manifest-path "$manifest" --lib ${cargo_flags[@]+"${cargo_flags[@]}"}
    mkdir -p "$out"
    if [[ "$app" != AxonLab ]]; then
        info=NearbyInfo.plist; if [[ "$app" == AxonBluetooth ]]; then info=BluetoothInfo.plist; elif [[ "$app" == AxonRoom ]]; then info=RoomInfo.plist; fi
        cp "$src/ios/$info" "$out/Info.plist"
        /usr/libexec/PlistBuddy -c 'Add :UIDeviceFamily array' -c 'Add :UIDeviceFamily:0 integer 1' \
            -c 'Add :UIDeviceFamily:1 integer 2' "$out/Info.plist"
        /usr/libexec/PlistBuddy -c 'Add :CFBundleSupportedPlatforms array' "$out/Info.plist"
        bundle_platform=iPhoneSimulator
        if [[ "$1" == ios-device ]]; then bundle_platform=iPhoneOS; fi
        /usr/libexec/PlistBuddy -c "Add :CFBundleSupportedPlatforms:0 string $bundle_platform" "$out/Info.plist"
    else cp "$src/ios/Info.plist" "$out/Info.plist"; fi
    /usr/bin/env -i HOME="$cache/home" PATH="$xt:/usr/bin:/bin" TMPDIR="$cache/tmp" SDKROOT="$ios_sdk" \
        /usr/bin/sandbox-exec -f "$build_profile" "$xt/swiftc" -target "$swift_target" \
        -sdk "$ios_sdk" ${swift_flags[@]+"${swift_flags[@]}"} -module-cache-path "$cache/ios-module-cache" -module-name AxonLab \
        -import-objc-header "$src/native/axon_lab.h" "$src/ios/NativeLab.swift" "$src/ios/AxonLabApp.swift" "$src/ios/MessengerViews.swift" "$src/ios/Nearby.swift" "$src/ios/Bluetooth.swift" "$src/ios/Room.swift" \
        "$cache/target/$target/debug/libaxon_mobile_lab.a" -o "$out/$app"
    /usr/bin/plutil -lint "$out/Info.plist"
    /usr/bin/file "$out/$app"
    "$xt/vtool" -show-build "$out/$app"
    ;;
room-mac|bluetooth-mac)
    app=AxonRoom; flags=(-D AXON_ROOM -D AXON_ROOM_QA); ident=dev.axon.room
    if [[ "$1" == bluetooth-mac ]]; then app=AxonBluetoothMac; flags=(-D AXON_BLUETOOTH); ident=dev.axon.bluetooth.mac; fi
    cargo_apple "$mac_sdk" build --locked --offline --target aarch64-apple-darwin --manifest-path "$manifest" --lib --bin axon-room-node
    out="$cache/mobile-output/$app.app/Contents"; mkdir -p "$out/MacOS"
    info="$src/ios/RoomInfo.plist"; if [[ "$1" == bluetooth-mac ]]; then info="$src/ios/BluetoothInfo.plist"; fi
    cp "$info" "$out/Info.plist"
    /usr/libexec/PlistBuddy -c "Set :CFBundleExecutable $app" -c "Set :CFBundleIdentifier $ident" \
        -c 'Delete :MinimumOSVersion' -c 'Add :LSMinimumSystemVersion string 15.0' "$out/Info.plist"
    /usr/bin/env -i HOME="$cache/home" PATH="$xt:/usr/bin:/bin" TMPDIR="$cache/tmp" SDKROOT="$mac_sdk" \
        /usr/bin/sandbox-exec -f "$build_profile" "$xt/swiftc" -target arm64-apple-macos15.0 \
        -sdk "$mac_sdk" "${flags[@]}" -module-cache-path "$cache/mac-module-cache" -module-name "$app" \
        -import-objc-header "$src/native/axon_lab.h" "$src/ios/NativeLab.swift" "$src/ios/AxonLabApp.swift" \
        "$src/ios/MessengerViews.swift" "$src/ios/Room.swift" "$src/ios/Bluetooth.swift" \
        "$cache/target/aarch64-apple-darwin/debug/libaxon_mobile_lab.a" -o "$out/MacOS/$app"
    plutil -lint "$out/Info.plist"
    if [[ "$1" == bluetooth-mac ]]; then
        /usr/bin/codesign --force --sign - "$out/.."
        /usr/bin/codesign --verify --strict "$out/.."
    fi
    printf 'Mac app: %s\n' "$cache/mobile-output/$app.app"
    ;;

android)
    for prerequisite in "$android_rust/rustc" "$ndk/bin/aarch64-linux-android24-clang" "$jdk/bin/javac" \
        "$bt/aapt2" "$bt/d8" "$android_jar"; do
        if [[ ! -f "$prerequisite" ]]; then echo "Installed prerequisite missing: $prerequisite" >&2; exit 2; fi
    done
    cargo_android tree --locked --offline --target aarch64-linux-android \
        --manifest-path "$manifest" -e normal,build > "$cache/android-tree.txt"
    android_features=()
    if [[ "${AXON_DEVICE_UI_TEST:-0}" == 1 ]]; then android_features+=(--features device-smoke); fi
    cargo_android build --locked --offline --target aarch64-linux-android --manifest-path "$manifest" --lib ${android_features[@]+"${android_features[@]}"}
    out=$(mktemp -d "$cache/mobile-output/android.XXXXXXXX")
    mkdir -p "$out/classes" "$out/apk/lib/arm64-v8a"
    run_build() {
        /usr/bin/env -i HOME="$cache/home" PATH="$jdk/bin:$ndk/bin:/usr/bin:/bin" \
            JAVA_HOME="$jdk" TMPDIR="$cache/tmp" /usr/bin/sandbox-exec -f "$build_profile" "$@"
    }
    run_build "$ndk/bin/aarch64-linux-android24-clang" -std=c11 -Wall -Wextra -Werror -shared \
        -Wl,--no-undefined -Wl,-z,max-page-size=16384 -I"$src/native" "$src/android/jni.c" \
        "$cache/target-android/aarch64-linux-android/debug/libaxon_mobile_lab.a" -ldl -llog -lm \
        -o "$out/apk/lib/arm64-v8a/libaxon_lab.so"
    run_build "$ndk/bin/llvm-strip" --strip-debug "$out/apk/lib/arm64-v8a/libaxon_lab.so"
    run_build "$ndk/bin/llvm-nm" -D --defined-only "$out/apk/lib/arm64-v8a/libaxon_lab.so" \
        | /usr/bin/grep Java_dev_axon_lab_NativeLab_snapshotSession
    run_build "$jdk/bin/javac" --release 8 -classpath "$android_jar" -d "$out/classes" \
        "$src/android/src/dev/axon/lab/NativeLab.java" "$src/android/src/dev/axon/lab/AxonArt.java" "$src/android/src/dev/axon/lab/MainActivity.java" "$src/android/src/dev/axon/lab/NearbyActivity.java" "$src/android/src/dev/axon/lab/BleNative.java" "$src/android/src/dev/axon/lab/BluetoothActivity.java" "$src/android/src/dev/axon/lab/RoomActivity.java"
    run_build "$bt/d8" --min-api 24 --lib "$android_jar" --output "$out/apk" \
        "$out/classes/dev/axon/lab/"*.class
    manifest_file="$src/android/AndroidManifest.xml"
    if [[ "${AXON_NEARBY:-0}" == 1 ]]; then manifest_file="$src/android/NearbyManifest.xml"; fi
    if [[ "${AXON_BLUETOOTH:-0}" == 1 ]]; then manifest_file="$src/android/BluetoothManifest.xml"; fi
    if [[ "${AXON_ROOM:-0}" == 1 ]]; then manifest_file="$src/android/RoomManifest.xml"; fi
    if [[ "${AXON_DEVICE_UI_TEST:-0}" == 1 ]]; then
        /usr/bin/sed 's/<application /<application android:debuggable="true" /' "$manifest_file" > "$out/debug-AndroidManifest.xml"
        manifest_file="$out/debug-AndroidManifest.xml"
    fi
    run_build "$bt/aapt2" link -I "$android_jar" --manifest "$manifest_file" \
        -o "$out/AxonLab-unsigned.apk"
    (cd "$out/apk" && run_build /usr/bin/zip -q -0 "$out/AxonLab-unsigned.apk" classes.dex lib/arm64-v8a/libaxon_lab.so)
    run_build "$bt/zipalign" -P 16 -f 4 "$out/AxonLab-unsigned.apk" "$out/AxonLab-aligned-unsigned.apk"
    "$bt/zipalign" -P 16 -c 4 "$out/AxonLab-aligned-unsigned.apk"
    /usr/bin/unzip -l "$out/AxonLab-aligned-unsigned.apk"
    /usr/bin/file "$out/apk/lib/arm64-v8a/libaxon_lab.so"
    printf 'Unsigned APK: %s\n' "$out/AxonLab-aligned-unsigned.apk"
    ;;
*) echo "usage: bash $0 {smoke|host|model|multiproc|ios|ios-device|room-mac|bluetooth-mac|android}" >&2; exit 2;;
esac
