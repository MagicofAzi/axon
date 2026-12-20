#!/bin/bash
# Use only clean, dedicated virtual devices. Does not start emulators or download assets.
set -euo pipefail
cd "$(dirname "$0")/../../.."
repo=$(pwd -P)
checks=experiments/axon-mobile/checks
: "${AXON_LAB_CACHE:?Set AXON_LAB_CACHE using setup-offline.sh}"
cache=$(cd "$AXON_LAB_CACHE" && pwd -P)
case "$cache" in "$repo"/scratch/*) ;; *) echo 'Use an isolated cache in scratch.' >&2; exit 2;; esac
if [[ $# != 2 || "$1" != ????????-????-????-????-???????????? || ! "$2" =~ ^emulator-[0-9]+$ ]]; then
    echo 'Usage: demo-virtual.sh <dedicated iOS simulator UDID> <dedicated Android emulator serial>' >&2
    exit 2
fi
ios=$1; serial=$2; bundle=dev.axon.lab; port=tcp:49163
sim=(xcrun simctl)
android=${ANDROID_HOME:-$HOME/Library/Android/sdk}
adb=("$android/platform-tools/adb" -s "$serial")
jdk=${AXON_JDK:-/opt/homebrew/opt/openjdk@17/libexec/openjdk.jdk/Contents/Home}
key="$HOME/.android/debug.keystore"
[[ -f "$key" && -x "$android/build-tools/37.0.0/apksigner" ]] || {
    echo 'Existing Android default debug keystore and apksigner are required.' >&2; exit 2;
}
[[ $("${adb[@]}" get-state) == device && $("${adb[@]}" shell getprop ro.kernel.qemu) == 1 &&
   $("${adb[@]}" shell getprop ro.product.cpu.abi) == arm64-v8a ]] || {
    echo 'Assigned Android target is not a ready ARM64 emulator.' >&2; exit 2;
}
"${sim[@]}" list devices booted | grep -F "$ios" >/dev/null || { echo 'Boot the assigned simulator first.' >&2; exit 2; }
if "${sim[@]}" get_app_container "$ios" "$bundle" data >/dev/null 2>&1 ||
   [[ -n $("${adb[@]}" shell pm path "$bundle") ]]; then
    echo 'A target already contains Axon data. Use fresh targets; this script never replaces it.' >&2; exit 2
fi
if "${adb[@]}" reverse --list | grep -F "$port" >/dev/null || lsof -nP -iTCP:49163 -sTCP:LISTEN >/dev/null; then
    echo 'Port 49163 is already in use. No reverse or device state was changed.' >&2; exit 2
fi
run=$(mktemp -d "$cache/demo.XXXXXXXX")
umask 077
AXON_DEVICE_UI_TEST=1 bash "$checks/build.sh" ios > "$run/ios-build.log" 2>&1
AXON_DEVICE_UI_TEST=1 bash "$checks/build.sh" android > "$run/android-build.log" 2>&1
AXON_LAB_CACHE="$cache" bash "$checks/build.sh" multiproc > "$run/multiproc.log" 2>&1
host="$cache/target/aarch64-apple-darwin/debug/axon-peer-node"
"$host" init-pair "$run/ios" "$run/android"
unsigned=$(sed -n 's/^Unsigned APK: //p' "$run/android-build.log")
apktool="$android/build-tools/37.0.0/apksigner"
JAVA_HOME="$jdk" "$apktool" sign --ks "$key" --ks-pass pass:android --ks-key-alias androiddebugkey \
    --out "$run/axon-debug.apk" "$unsigned"
JAVA_HOME="$jdk" "$apktool" verify "$run/axon-debug.apk"
"${sim[@]}" install "$ios" "$cache/mobile-output/AxonLab.app"
"${adb[@]}" install "$run/axon-debug.apk"
idir=$("${sim[@]}" get_app_container "$ios" "$bundle" data)/Library/"Application Support"/AxonNearbyPeer
mkdir -p "$idir"
(set -C; cat "$run/ios/session.axon" > "$idir/session.axon")
"${adb[@]}" shell run-as "$bundle" mkdir -p no_backup/axon-nearby-peer
"${adb[@]}" shell -T \
    "run-as $bundle sh -c 'umask 077; set -C; cat > no_backup/axon-nearby-peer/session.axon'" \
    < "$run/android/session.axon"
"${adb[@]}" reverse "$port" "$port"
echo "Evidence: $run/evidence"
echo "To remove only this demo tunnel when done: adb -s $serial reverse --remove $port"
python3 "$checks/device-pair.py" "$ios" "$serial" "$run/evidence"
