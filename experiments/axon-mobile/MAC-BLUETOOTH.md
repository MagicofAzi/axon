# Axon Bluetooth for macOS

The native SwiftUI companion is `dev.axon.bluetooth.mac`, a separate bundle
and data store. It uses the same CoreBluetooth peripheral code, service
UUIDs, 20-byte ATT fragmentation, two-sided code consent and PRNS interfaces
as the iOS Bluetooth app. The established Android `dev.axon.bluetooth` APK
is the central: on Mac choose **Make discoverable**, on Android choose
**Find devices**, cross-check both codes, and approve on both screens.
No network fallback, OS pairing or group relay is involved in this app.

With installed tools and the isolated cache:

```sh
bash experiments/axon-mobile/checks/build.sh bluetooth-mac
```

The builder adds the Bluetooth privacy usage description, signs locally ad hoc
without an Apple account, and verifies the bundle. The app defaults to idle
on a fresh install until you choose to be discoverable. The macOS-specific
private store is under `Library/Application Support/dev.axon.bluetooth.mac`.
For the hardware test, allow the Mac's Bluetooth privacy prompt when you
start discovery. Stop discovery when you are done.

Offline QA used `--bluetooth-no-radio`, which prevents creation of a
CoreBluetooth manager even if a prior discovery preference exists. The native
window rendered and the bundle verified as ad hoc with no Team ID. The shared
Rust harness ran actual PRNS frames through in-process ATT-size fragments,
including Unicode, lost receipt retry, and dedup. This checks build and local
behavior, not physical Android↔Mac discovery or chat. See `BLUETOOTH.md` for
the separate virtual Android radio evidence and overall limits.
