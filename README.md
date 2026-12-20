# Axon

Axon is a two-device messenger built on PRNS, the Rust implementation of Reticulum. **Received by peer** means the other app saved the message. The recipient may still be away.

## Axon Bluetooth · Discover and chat with Wi-Fi off

Keep both apps open. On the iPhone, tap **Make discoverable**. On Android, tap **Find devices** and open the nearby device. Compare each peer code against the other screen’s own code. When both match, tap **Connect** on both screens. Android can also take the discoverable role for a two-Android demo.

| Bluetooth scan | Code check | Android sending | Android replying |
| --- | --- | --- | --- |
| <img src="docs/bluetooth/discovery.png" alt="Axon discovers a nearby Bluetooth service" width="190"> | <img src="docs/bluetooth/confirm.png" alt="Compare device codes before connecting" width="190"> | <img src="docs/bluetooth/central.png" alt="Conversation on the scanning Android device" width="190"> | <img src="docs/bluetooth/peripheral.png" alt="The same conversation on the advertising Android device" width="190"> |

Axon carries PRNS frames directly over Bluetooth LE GATT. The Android package requests only Bluetooth permissions. Discovery and messaging require no Wi-Fi, IP address, relay or prior system pairing. The app remembers one approved peer and pauses when backgrounded.

These images show two Android emulators with virtual Wi-Fi off. The iOS 17+ device app passed development signing. Physical iPhone–Android discovery, reconnect and delivery still need a two-phone test. See the [Bluetooth build and test notes](experiments/axon-mobile/BLUETOOTH.md).

## Axon Nearby · Discover over Wi-Fi

Open **Discover** on two devices on the same private Wi-Fi subnet. Each installation creates its own identity and advertises a service using Bonjour on iOS or Network Service Discovery on Android. Compare the short codes on the two screens and tap **Connect** on each. Once PRNS identifies the selected peer, open the online row to chat. **Forget connection** revokes local approval and hides the conversation until that peer is approved and verified again.

| Found on Wi-Fi | Connected | First device | Second device |
| --- | --- | --- | --- |
| <img src="docs/nearby/discover.png" alt="Nearby Android with a short code and Connect and Decline buttons" width="190"> | <img src="docs/nearby/online.png" alt="Verified device online" width="190"> | <img src="docs/nearby/chat-left.png" alt="Outgoing message and reply" width="190"> | <img src="docs/nearby/chat-right.png" alt="The same conversation on the peer" width="190"> |

These are two independent Android emulators on shared virtual Wi-Fi. They found each other without a seeded peer, host relay or ADB tunnel. Tests covered decline, approval, chat, restart, forgetting and reapproval. The iPhone build passed development signing. Testing Bonjour and end-to-end delivery on physical phones is still pending. Nearby supports one approved peer at a time, foreground use and private IPv4 Wi-Fi. See [phone setup, checks and limits](experiments/axon-mobile/NEARBY.md).

## Axon Lab · Preconfigured iPhone and Android demo

The original demo runs separately under `dev.axon.lab`. Its private loopback setup lets an iPhone Simulator and an Android Emulator talk on one Mac.

| iPhone · Discover | Android · Discover | iPhone · Conversation | Android · Conversation |
| --- | --- | --- | --- |
| <img src="docs/demo/ios-discover.png" alt="Pixel 8 online on iOS" width="190"> | <img src="docs/demo/android-discover.png" alt="iPhone 17 online on Android" width="190"> | <img src="docs/demo/ios-chat.png" alt="iPhone receives the Android reply" width="190"> | <img src="docs/demo/android-chat.png" alt="Android shows the reply receipt" width="190"> |

These captures show the same live conversation from both sides. The demo supports 32 outgoing message IDs per device and 160 UTF-8 bytes per message. Retry reuses the original ID.

An Indie Buildathon prototype built with Codex on Fireworks Nexus Auto. AI assistance contributed code, UI design, tests and documentation; a human should review this prototype before extending or distributing it.

Axon Lab pairs an iPhone Simulator and an ARM64 Android Emulator on one Mac. Discover marks the pinned device online after live PRNS announces and reciprocal link identification. The two apps have independent journals and app receipts, can retry an unconfirmed message with the same ID, and retain mixed conversation order and previews across restart. Local chat remains an on-device notebook.

**Upstream:** [PRNS](https://github.com/KenAKAFrosty/Prns), base `04ecaef60a90e9a12aea252a76ba329935828c6c`. The export includes a selected, unchanged upstream source subset and its license notices. The reduced workspace manifest is for this standalone demo, not a PRNS fork or a claim of upstream endorsement.

## Offline smoke

Use an Apple Silicon Mac, installed Xcode simulator toolchain, Rust 1.97.1, JDK 17, macOS Python 3 and a populated Cargo registry containing the pinned crates. Tools are not installed by the scripts. The registry argument is only an input; scripts copy indexes and archives into ignored scratch and build locked/offline there.

```sh
export AXON_LAB_CACHE="$(bash experiments/axon-mobile/checks/setup-offline.sh "$HOME/.cargo")"
bash experiments/axon-mobile/checks/clean-smoke.sh
```

The standalone PRNS announce test is separate from the chat, lost receipt,
deduplication and process-restart tests. The explicit-state model and actual
upstream queue harness can also be run alone with
`bash experiments/axon-mobile/checks/build.sh model`.
See [model assumptions and counts](experiments/axon-mobile/RECEIPT-MODEL.md).

### Starting with an empty Cargo cache

The export contains no registry cache. With network access explicitly
approved, the following optional setup downloads the registry packages in the
two standalone lockfiles into **a new isolated Cargo home**. Both lockfiles
use crates.io as their only registry source. Use the already installed Rust
binary directly; don't run unoverridden rustup from this checkout. Skip this
fetch if you have a populated cache: use the offline copy command above.

```sh
mkdir -p scratch
export AXON_LAB_CACHE="$(mktemp -d "$(pwd -P)/scratch/cargo-fresh.XXXXXXXX")"
rust="${RUSTUP_HOME:-$HOME/.rustup}/toolchains/1.97.1-aarch64-apple-darwin/bin"
for manifest in experiments/prns-smoke/Cargo.toml experiments/axon-mobile/native/Cargo.toml; do
  CARGO_HOME="$AXON_LAB_CACHE/cargo" RUSTC="$rust/rustc" \
    "$rust/cargo" fetch --locked --manifest-path "$manifest"
done
bash experiments/axon-mobile/checks/clean-smoke.sh
```

Only the two `fetch` calls may use the network; build/test commands run locked
and offline. The fetch is not run by the demo or test scripts.

## Axon Lab virtual devices

Also have an installed iOS simulator runtime, an ARM64 Android emulator/runtime, the Rust stable `aarch64-linux-android` target, NDK `27.1.12297006`, Build Tools `37.0.0`, Android platform `android-37.0`, and an existing default Android debug keystore. Boot fresh dedicated targets and supply their exact IDs. Do not use a physical device. The script builds debug apps, installs only on those virtual targets, provisions a synthetic pair, adds a single `adb reverse` loopback port, and runs two-way messaging, restart, reconnect, and withheld-receipt retry checks. It never resets target data. The test drives normal app actions with debug launch flags; it does not simulate gestures.

```sh
bash experiments/axon-mobile/checks/demo-virtual.sh '<iOS simulator UDID>' 'emulator-<port>'
```

The tunnel is for this demo only. The script prints how to remove it; do not share the generated journals, APKs, cache or evidence.

## Status and limits

A clean copy passed the offline PRNS announce smoke, Rust unit/model tests,
Swift/C and Java/JNI host checks, three separate-process integration tests,
and the independent PRNS queue harness. Both mobile targets built offline.

On a dedicated iPhone Simulator and AxonPixel Android Emulator, both native
apps discovered one another over the Mac-local tunnel, exchanged messages in
both directions and retained mixed rows and previews after restart. Stopping
either app made the other show offline; relaunch restored the session. A
withheld Android app receipt left iOS message ID 2 unconfirmed. After iOS
restart, retry confirmed that same ID without a second Android inbox row.
The Android composer also sent a real message to iOS via touch and typing.

The Lab device names are configured labels. Nearby and Bluetooth show short public identity codes to distinguish devices. These prototypes have yet to be validated for background delivery, production security, power-loss durability or interoperability with an independent Reticulum client. The receipt model is exhaustive only within its finite assumptions.
