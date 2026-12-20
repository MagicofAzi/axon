# Bounded receipt/retry model

Run from the checkout root after exporting `AXON_LAB_CACHE` as described in the [setup guide](../../README.md#offline-smoke).

```sh
bash experiments/axon-mobile/checks/build.sh model
```

The Rust test in `native/src/receipt_model.rs` uses breadth-first search from
one connected, empty pair to a fixed point. There is one direction of
messaging, two sender IDs allocated in order, one fixed payload per ID, at most
two in-flight copies of a data frame and one delayed application receipt per
ID. When a transition is scheduled, no real sockets or storage are involved.
Enabled actions cover queue, normal delivery, receiver save with receipt loss,
duplicate in-flight data, frame drop, dropped or delayed receipts, receipt
for the wrong pending ID, timeout, same-ID retry, disconnect/reconnect, and
restart of either peer. A disconnect or restart clears in-flight traffic;
reconnect does not itself create a message. Delay is arbitrary interleaving,
not wall time. The model conservatively permits a delayed matching receipt to
arrive while a retry for that ID is pending; it does not model PRNS request
correlation. A dropped frame can represent a receive that failed before save.

Queue, timeout, retry, receipt and inbox admission execute actual `Outbox` and
`Inbox` code. The abstraction reconstructs those structures from each state,
checks stable retry bytes and directional-ID matches, and counts each actual
`Added` admission. Restart uses the real journal state encoder/decoder
(including pending-to-unconfirmed recovery). A modeled save is atomic before
an acknowledgement becomes eligible; there is no model of OS/filesystem flush,
concurrent commit interleavings, real outages or the transport. Existing
separate-process tests cover specific local interruption points independently.

Safety checks: at most one saved inbox row per ID and no confirmed sender row
before its corresponding receiver save. Results: **632 reachable states,
6,172 enabled edges**, both invariants held. Two negative controls ran through
the same explorer and produced shortest counterexamples (indices are
zero-based; `0` denotes message ID 1):

- Ack before save: `Queue(0) → Data(0) → Receipt(0, 0)`; failed “sender confirmed
  before receiver saved.” 12 states discovered and 28 edges tried before failure.
- Admit duplicate: `Queue(0) → DuplicateInFlight(0) → Data(0) → Data(0)`;
  failed “more than one inbox row for an ID.” 49 states and 122 edges before failure.

This is exhaustive only for this finite model. It does not establish liveness
(traffic can be lost forever), unbounded correctness, multi-peer behavior,
power-loss durability, production security, or cryptographic properties.

## Separate check of actual upstream PRNS queue

`native/tests/prns_queue.rs` directly calls the unchanged upstream
`prns_runtime::manifold::duty_gate::FixedDutyQueue<2, 2>`. It replays all
**21,845** traces of length 0–7 over valid A push, valid B push, oversized push
and pop, comparing bytes, airtime, FIFO order, fullness and emptiness against
an independent `VecDeque` specification. It drains the remaining queue after
each trace to detect modifications by rejected pushes. All passed. This only
checks that bounded, non-crypto queue API; it is not an Axon transport invariant
or a proof of PRNS scheduling.
