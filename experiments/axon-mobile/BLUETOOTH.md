# Axon Bluetooth (`dev.axon.bluetooth`)

A separate foreground app with its own identities, approvals and journals. It
has no LAN fallback, relay, or Bluetooth OS pairing step. Android does not
request `INTERNET`; the Bluetooth runtime attaches a PRNS interface directly
to bounded in-process queues, not a TCP listener. The Lab and Nearby app IDs
and data remain separate.

## Using the two roles

On an iPhone, choose **Make discoverable**. On Android, choose **Find devices**
and open the candidate. For two Android devices pick one of each role. The
central scans for the Axon service UUID; the peripheral advertises it and
exposes a GATT service. Cross-check the two code labels on both screens and
tap **Connect** on both. The code is a short human comparison aid, not proof of
a person's identity. Wait for **Online** before opening chat. **Stop
Bluetooth** stops foreground scanning/advertising and closes the bearer;
**Forget connection** also clears this device's approval and visible history.
The peer's local decision and archived per-peer journal are unchanged.

## Protocol and bounds

- UUID base `7849cb32-e98c-4bc8-b2e2-b7f42a72170x`: service `x=1`, central
  write-with-response RX `x=2`, peripheral indication TX `x=3`. The peripheral
  waits for the first central write after CCCD subscription; sending earlier
  raced the central's subscription callback in the first emulator run.
- Each characteristic value is at most 20 bytes: default ATT MTU 23 minus
  three-byte ATT overhead. Start/end flags and an ordinal consume two bytes;
  up to 18 record bytes remain. A bounded single reassembly buffer accepts
  strictly ordered fragments. Records carry hello (public PRNS identity),
  consent/decline, a liveness signal, or one PRNS datagram (at most 500 bytes).
  Android waits for each write response or indication callback;
  CoreBluetooth honors its `updateValue` backpressure and readiness callback.
- Both local decisions are needed before the PRNS journal/peer runtime starts.
  The discovered public identity and GATT consent records are not themselves
  authentication. Actual PRNS announce and both identified links must match
  the expected identity before the UI enables chat. The adapter adds no
  cryptographic primitives or handshake of its own.
- A native receive-side save precedes its application receipt. That receipt is
  separate from a GATT write response or indication acknowledgement. Retry
  reuses an app message ID and the inbox deduplicates it. Conversation text is
  limited to 160 UTF-8 bytes; the composer warns from 132 bytes.
- Loss of GATT or about eight seconds without incoming fragments closes the
  bearer. Foreground mode resumes automatically. The Android central retries
  rediscovered advertisers with bounded identity probes, favoring its last
  address; a rotated address can reconnect only to the saved full PRNS identity.
  iPhone runs the peripheral role only. App restart restores accepted history
  from its own journal, not from the other device.

## Offline builds

Use a fresh isolated `AXON_LAB_CACHE` as in the export README. No SDK or crate
installation is performed by the build script.

```sh
AXON_BLUETOOTH=1 bash experiments/axon-mobile/checks/build.sh android
AXON_BLUETOOTH=1 bash experiments/axon-mobile/checks/build.sh ios-device
AXON_BLUETOOTH=1 bash experiments/axon-mobile/checks/build.sh ios  # radio disabled in Simulator
bash experiments/axon-mobile/checks/build.sh host
```

For Android 14+ on ARM64, sign the aligned APK with your local development key.
The app asks for Bluetooth Scan, Connect and Advertise permissions. If access
is denied, the app stays idle and offers retry and settings.

For iOS 17+, use XcodeGen with `ios/bluetooth-project.yml` and point
`AXON_RUST_LIB` at the offline-built iPhoneOS archive. Select a development
team in Xcode. The app declares Bluetooth usage and requests no local network
access. The arm64 device build passed Apple development signing and strict
signature verification on the Mac. Signing profiles and binaries stay local.

## Two-phone check

1. Install both development apps, disconnect USB and turn off Wi-Fi on both
   phones. Leave Bluetooth enabled. Keep the apps in the foreground.
2. Follow the role instructions above. Check that the advertised device
   disappears from Android when discovery stops and returns when it resumes.
3. Decline the first request. Try again, compare both codes and approve on
   just one phone. Confirm chat stays unavailable until both approve.
4. Send a line containing Unicode in each direction and check the text and
   receipt. Background one app, check the other reports offline, then reopen.
   Send fresh text in both directions. Verify old rows appear only once.

## Evidence and limits

Two ARM64 Android API 35 emulators used native netsim BLE with Wi-Fi
explicitly disabled on both. Native GATT discovery, subscription, two-sided
approval, and text in both directions were exercised. The 60-byte Unicode
fixture with `π€` was composed with the emulator keyboard and received exactly
on the other app. Logs record GATT state and aggregate fragment/byte counts,
not identity material or message contents. The prior Lab reverse mapping was
left in place and not used by the Bluetooth app. Emulator Wi-Fi is restored to
its original state after QA.

The final Android build removed stale scan listings after advertising stopped,
required both approvals, detected the peripheral going offline, reconnected
after restart and exchanged fresh messages with receipts in both directions.
The [scanner](../../docs/bluetooth/central.png) and
[advertiser](../../docs/bluetooth/peripheral.png) show the same four rows.
The first two were retained from the earlier test.

The host test feeds default-MTU GATT fragments between two independent real
PRNS endpoints without sockets, exercising denial, Unicode, withheld receipt,
same-ID dedup, and journal reopen. Physical CoreBluetooth behavior and
iPhone–Android exchange still need a two-phone test. No background delivery,
long-range/repeated-disconnect stress, older platform support, radio-level
conformance, secure key storage, production security/durability or formal
proof is claimed. The iOS Simulator branch does not touch Mac Bluetooth.
