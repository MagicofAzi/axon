# Axon Nearby — foreground Wi-Fi prototype

`dev.axon.nearby` is a separate iOS/Android app. The existing `dev.axon.lab`
loopback demo, its journals and its reverse mapping are not inputs to Nearby.

## Discovery, consent and transport

- Foreground devices advertise and resolve `_axon-chat._tcp` using iOS Bonjour
  (`NetService` with peer-to-peer disabled) or Android NSD scoped to the Wi-Fi
  network. A private IPv4 address in the selected Wi-Fi subnet is required.
  Service names carry a public PRNS identity hash and the TXT record carries an
  untrusted platform label, not messages. DNS-SD results are only candidates.
- Each installation generates its own identity in a private no-backup store.
  Compare codes in person. An unknown peer does not get a chat session until
  the local user selects Connect. Both fresh peers must independently opt in.
  Decline hides the offer locally; it does not send an authenticated denial.
- The lower full identity hash hosts TCP port 49164 on its Wi-Fi address; the
  other peer dials the DNS-SD-resolved address. Both platforms use the same rule
  and can be either role. PRNS must observe the expected live announce and
  identify the pinned peer on both links before chat becomes usable. Once
  verified, the local app remembers that ID and can reconnect in the foreground.
- Journals are keyed by full peer ID. An accepted conversation can be read
  offline; a candidate cannot expose old messages before verification. Confirmed
  Forget clears the local approval, visible history and draft, and stops that
  app from reconnecting. The other app's local decision is unchanged. The
  retained journal only becomes visible again after approving and verifying
  that same ID. This is not secure deletion.
- Android declares `ACCESS_LOCAL_NETWORK` and requests it at runtime on API 37
  or higher. Denial leaves discovery off; there are retry/settings actions.
  iOS includes `NSBonjourServices` and `NSLocalNetworkUsageDescription` and
  surfaces local network discovery failures. The iOS Simulator compiles with
  all Nearby browse and registration calls excluded: no Mac Bonjour advertising.

## Build with installed tools

The phone targets require ARM64 Android 14 or newer and iOS 17 or newer. Keep both apps open during the test. Use a network that allows multicast DNS and direct connections between clients on TCP 49164.

From the export root, prepare `AXON_LAB_CACHE` as described in its README. Then:

```sh
AXON_NEARBY=1 bash experiments/axon-mobile/checks/build.sh android
AXON_NEARBY=1 bash experiments/axon-mobile/checks/build.sh ios      # LAN disabled
bash experiments/axon-mobile/checks/build.sh ios-device            # unsigned arm64
bash experiments/axon-mobile/checks/build.sh host                  # local-only tests
```

Use only dedicated virtual targets for emulator QA. Android output is unsigned;
use the existing Android SDK `apksigner` and an existing local debug keystore if
installation is authorized. The offline Android-to-Android test uses shared
virtual Wi-Fi, not a host relay, configured IP/identity, or reverse tunnel.
No Apple account or signing action is part of these tests.

For a later physical iOS build, generate the project from `ios/project.yml`
with installed XcodeGen. Set `AXON_RUST_LIB` to the installed-toolchain archive
`$AXON_LAB_CACHE/target/aarch64-apple-ios/debug/libaxon_mobile_lab.a`. The
pre-build phase checks it without contacting the network. For unsigned QA use
`xcodebuild -project AxonNearby.xcodeproj -scheme AxonNearby -sdk iphoneos
-destination 'generic/platform=iOS' CODE_SIGNING_ALLOWED=NO` with external
DerivedData. Device installation will later require a development team and
provisioning. Neither is included or used in this export.

## Evidence and limits

- Two fresh Android app installations on the dedicated API 35 ARM64 virtual
  Wi-Fi network found each other by NSD. The apps had no stored peer or journal
  before starting. One-sided Connect plus Decline did not open chat. After both
  accepted, each sent text via the native composer and received an app receipt.
  Restart recovered stored conversations and mixed order, and the remaining
  app showed Offline then reconnected. Android Forget removed visible history
  and required fresh local approval; the old journal for the same ID reopened
  only after reconnection and verification.
- Host tests use independent generated identities and a strictly loopback
  harness to exercise wrong-pin rejection, no-peer refusal, real PRNS two-way
  messaging and journal recovery. Existing finite receipt-model and queue
  results apply within their separately documented assumptions.
- iOS Simulator install/launch was tested with LAN disabled. Both the offline
  iPhoneOS arm64 build and generated Xcode project built unsigned. A separate
  local Xcode build also passed development signing and signature verification.
  iPhone Bonjour, physical iOS↔Android interoperability and on-device permission
  UI remain unverified. API 35 emulators do not exercise the Android
  API 37 permission prompt; the in-app Decline path is a different test.

This is one approved neighbor at a time on private, same-subnet IPv4, not an
Internet messenger. No NAT traversal, background delivery, multiple accounts,
OS-backed key storage, proof of real-world identity, power-loss durability,
production-security claim or protocol proof. DNS-SD names and the short code
are not a trusted directory or a substitute for comparing identities. Router
client isolation, VPN routing and multicast policy can prevent discovery or
connection; those configurations were not tested.
