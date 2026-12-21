# Axon Room (`dev.axon.room`)

One Mac host and three separately provisioned guests. The host has a native
composer and is the fourth author. The guests are an iPhone Simulator, one
Android emulator, and a second Android emulator. The last is labeled **Android**
in the product; the recorded QA is entirely virtual, not a USB handset test.

## What the room does

- The Mac process owns three independent PRNS sessions bound to IPv4 loopback
  only: iPhone `49165`, Pixel `49166`, Android `49167`. The two Android targets
  each use their own targeted `adb reverse` rule. No shared Wi-Fi, external
  listener, Internet relay, name discovery, public identity, or physical device
  is needed for these virtual routes. `49168–49169` are unused.
- There are four separate private identities. The host uses its own identity
  across its links, and each link pins its intended guest. A guest owns only its
  key and the host pin. The sequencer derives the author from the verified PRNS
  channel, not message text; the host is a separate local author.
- The host stores one ordered event per `(author, origin ID)` and relays that
  event to each guest, including the original sender. An authoritative room
  sequence number and origin ID survive journal reopen. Duplicate frames
  acknowledge without creating a second guest inbox row. The Mac counts save
  receipts independently for each guest. A guest label “Accepted by Mac host”
  means the host echoed that canonical event, **not** that all guests have it.
- A reconnect can catch up the absent guest in sequence. The host stores its
  own copy of every message and must be trusted; this is not group encryption
  that hides content from the relay. Limits: fixed roster, 32 total room
  rows and 125 UTF-8 bytes per message, no background mobile guarantee. A send
  just accepted by the local UI can still be queued in memory before a PRNS
  journal commit; this is not a durability guarantee. The local journals are
  not encrypted at rest; keep private synthetic seeds out of the export.

## Offline reproduction

Prepare the isolated cache using the export README, then run:

```sh
bash experiments/axon-mobile/checks/build.sh host
bash experiments/axon-mobile/checks/build.sh room-mac
AXON_ROOM=1 bash experiments/axon-mobile/checks/build.sh ios
AXON_ROOM=1 AXON_DEVICE_UI_TEST=1 bash experiments/axon-mobile/checks/build.sh android
```

The host build also builds `axon-room-node`. Generate a **new** private seed
outside the source export with `axon-room-node init <nonexistent-directory>`.
It creates `mac`, `ios`, `pixel`, and `usb` subdirectories. Move or copy **only**
the intended participant's directory to each app sandbox. The `usb` folder
names slot 4 even when its runtime is virtual. The Mac app takes
`AXON_ROOM_ROOT` pointing at `mac`. The simulator reads
`Library/Application Support/Room` by default (or `RoomUSB` with `--room-usb`).
Android reads `no_backup/room` by default (or `no_backup/room-usb` with
`--es room-profile usb-run`). Android signing uses the operator's existing
local debug key; never distribute that key or seed directories.

Run the Mac app with `--room-check` for synthetic snapshot logging, and/or
`--room-send=<text>` on Mac or iOS to drive the existing composer action in a
QA build. Android QA uses actual taps and typing; `--ez room-check true` enables
snapshot logs only in the debug APK. Apply `adb reverse` to port 49166 for slot
3 and port 49167 for slot 4, using **explicit** device serials. Do not remove
unrelated mappings; confirm each dedicated target and port before using it.

## Verified and not verified

The virtual test showed four distinct senders and the same four ordered rows
on all four apps; the Mac recorded 12 guest save receipts. Slot 4 was stopped,
the other participants got a fifth message, and slot 4 caught up on restart
without repeating rows. The Mac observed 2/3 receipts before slot 4 came back
and 3/3 after reconnect (15 total). Tests also exercise wrong/inconsistent
ledger rows, repeated admissions, convergence of four real PRNS instances,
and a local offline rejoin. Mac/iOS test text was injected into the normal
composer action by opt-in launch flags, not by UI gestures. All link addresses
in this test were Mac loopback. Physical Android USB and physical iOS were not
exercised by this run. This is demo evidence, not production security,
interoperability, power-loss durability, or formal proof.
