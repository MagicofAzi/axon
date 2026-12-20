//! Explicit-state bounded safety check, not a PRNS or filesystem model.
use super::State as JournalState;
use crate::peer_chat::{Admission, Status};
use std::collections::{HashMap, VecDeque};

const TEXT: [&str; 2] = ["first", "second"];
const NONE: u8 = 0;
const PENDING: u8 = 1;
const UNCONFIRMED: u8 = 2;
const CONFIRMED: u8 = 3;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
struct State {
    up: bool,
    sender: [u8; 2],
    saved: [u8; 2],
    data: [u8; 2],  // at most two indistinguishable copies per ID
    ack: [bool; 2], // one delayed receipt slot per ID
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Correct,
    EarlyReceipt,
    DuplicateSave,
}

#[derive(Clone, Copy, Debug)]
enum Event {
    Queue(usize),
    Data(usize),
    SaveReceiptLost(usize),
    DuplicateInFlight(usize),
    DropData(usize),
    DropReceipt(usize),
    Receipt(usize, usize), // (request ID, receipt ID); wrong IDs must be rejected
    Timeout(usize),
    Retry(usize),
    Disconnect,
    Reconnect,
    RestartSender,
    RestartReceiver,
}

impl State {
    fn sender_journal(self) -> JournalState {
        let mut journal = JournalState::default();
        for (i, &status) in self.sender.iter().enumerate() {
            if status == NONE {
                break;
            }
            let (id, frame) = journal.outbox.queue(TEXT[i]).unwrap();
            journal.order.push(id);
            journal.timeline.push((0, id));
            match status {
                UNCONFIRMED => journal.outbox.unconfirmed(id),
                CONFIRMED => journal.outbox.accept(id, &frame[..2]).unwrap(),
                _ => (),
            }
        }
        journal
    }

    fn receiver_journal(self) -> JournalState {
        let mut journal = JournalState::default();
        for (i, &count) in self.saved.iter().enumerate() {
            if count > 0 {
                let id = (i + 1) as u8;
                journal.inbox.restore(id, TEXT[i].as_bytes()).unwrap();
                journal.timeline.push((1, id));
            }
        }
        journal
    }

    fn read_sender(&mut self, journal: &JournalState) {
        self.sender = [1, 2].map(|id| match journal.outbox.status(id) {
            None => NONE,
            Some(Status::Pending) => PENDING,
            Some(Status::Unconfirmed) => UNCONFIRMED,
            Some(Status::Accepted) => CONFIRMED,
        });
    }

    fn step(self, event: Event, mode: Mode) -> Option<Self> {
        use Event::*;
        let mut n = self;
        match event {
            Queue(i) if self.up && self.sender[i] == NONE && (i == 0 || self.sender[0] != NONE) => {
                let mut j = self.sender_journal();
                let (id, _) = j.outbox.queue(TEXT[i]).unwrap();
                assert_eq!(usize::from(id), i + 1);
                n.read_sender(&j);
                n.data[i] = 1;
            }
            Data(i) | SaveReceiptLost(i) if self.up && self.data[i] > 0 => {
                n.data[i] -= 1;
                let lost = matches!(event, SaveReceiptLost(_));
                if mode == Mode::EarlyReceipt && self.saved[i] == 0 && !lost {
                    // Mutant: release the app acknowledgement without committing inbox state.
                    n.ack[i] = true;
                } else {
                    let mut j = self.receiver_journal();
                    let mut frame = vec![1, (i + 1) as u8];
                    frame.extend(TEXT[i].as_bytes());
                    let before = j.inbox.count();
                    match j.inbox.admit(&frame).unwrap() {
                        Admission::Added(receipt) => {
                            assert_eq!(receipt, [1, (i + 1) as u8]);
                            assert_eq!(j.inbox.count(), before + 1);
                            n.saved[i] += 1;
                        }
                        Admission::Duplicate(receipt) => {
                            assert_eq!(receipt, [1, (i + 1) as u8]);
                            assert_eq!(j.inbox.count(), before);
                            if mode == Mode::DuplicateSave {
                                n.saved[i] += 1;
                            }
                        }
                    }
                    assert_eq!(j.inbox.text((i + 1) as u8), Some(TEXT[i].as_bytes()));
                    if !lost {
                        n.ack[i] = true;
                    }
                }
            }
            DuplicateInFlight(i) if self.up && self.data[i] == 1 => n.data[i] = 2,
            DropData(i) if self.data[i] > 0 => n.data[i] -= 1,
            DropReceipt(i) if self.ack[i] => n.ack[i] = false,
            Receipt(request, id) if self.up && self.ack[id] && self.sender[request] == PENDING => {
                let mut j = self.sender_journal();
                let result = j.outbox.accept((request + 1) as u8, &[1, (id + 1) as u8]);
                assert_eq!(result.is_ok(), request == id);
                n.read_sender(&j);
                n.ack[id] = false;
            }
            Timeout(i) if self.sender[i] == PENDING => {
                let mut j = self.sender_journal();
                j.outbox.unconfirmed((i + 1) as u8);
                n.read_sender(&j);
            }
            Retry(i) if self.up && self.sender[i] == UNCONFIRMED && self.data[i] < 2 => {
                let mut j = self.sender_journal();
                let frame = j.outbox.retry((i + 1) as u8).unwrap();
                assert_eq!(&frame[..2], &[1, (i + 1) as u8]);
                assert_eq!(&frame[2..], TEXT[i].as_bytes());
                n.read_sender(&j);
                n.data[i] += 1;
            }
            Disconnect if self.up => {
                n.up = false;
                n.data = [0; 2];
                n.ack = [false; 2];
                let mut j = self.sender_journal();
                for id in [1, 2] {
                    j.outbox.unconfirmed(id);
                }
                n.read_sender(&j);
            }
            Reconnect if !self.up => n.up = true,
            RestartSender | RestartReceiver => {
                let mut bytes = Vec::new();
                if matches!(event, RestartSender) {
                    self.sender_journal().encode(&mut bytes);
                    n.read_sender(&JournalState::decode(&bytes).unwrap());
                } else {
                    self.receiver_journal().encode(&mut bytes);
                    let j = JournalState::decode(&bytes).unwrap();
                    n.saved = [1, 2].map(|id| u8::from(j.inbox.text(id).is_some()));
                }
                n.up = false;
                n.data = [0; 2];
                n.ack = [false; 2];
            }
            _ => return None,
        }
        Some(n)
    }

    fn invariant(self) -> Result<(), &'static str> {
        for i in 0..2 {
            if self.saved[i] > 1 {
                return Err("more than one inbox row for an ID");
            }
            if self.sender[i] == CONFIRMED && self.saved[i] != 1 {
                return Err("sender confirmed before receiver saved");
            }
        }
        Ok(())
    }
}

struct Report {
    count: usize,
    transitions: usize,
    error: Option<(&'static str, Vec<Event>)>,
}

fn explore(mode: Mode) -> Report {
    use Event::*;
    let mut events = vec![Disconnect, Reconnect, RestartSender, RestartReceiver];
    for i in 0..2 {
        events.extend([
            Queue(i),
            Data(i),
            SaveReceiptLost(i),
            DuplicateInFlight(i),
            DropData(i),
            DropReceipt(i),
            Receipt(i, i),
            Receipt(i, 1 - i),
            Timeout(i),
            Retry(i),
        ]);
    }
    let start = State {
        up: true,
        sender: [0; 2],
        saved: [0; 2],
        data: [0; 2],
        ack: [false; 2],
    };
    let mut visited = HashMap::from([(start, None)]);
    let mut queue = VecDeque::from([start]);
    let mut transitions = 0;
    while let Some(current) = queue.pop_front() {
        for &event in &events {
            let Some(next) = current.step(event, mode) else {
                continue;
            };
            transitions += 1;
            if let Err(reason) = next.invariant() {
                let mut trace = vec![event];
                let mut cursor = current;
                while let Some((before, action)) = visited[&cursor] {
                    trace.push(action);
                    cursor = before;
                }
                trace.reverse();
                return Report {
                    count: visited.len(),
                    transitions,
                    error: Some((reason, trace)),
                };
            }
            if let std::collections::hash_map::Entry::Vacant(v) = visited.entry(next) {
                v.insert(Some((current, event)));
                queue.push_back(next);
            }
        }
    }
    Report {
        count: visited.len(),
        transitions,
        error: None,
    }
}

#[test]
fn explores_all_reachable_receipt_states_and_rejects_mutants() {
    let healthy = explore(Mode::Correct);
    println!(
        "receipt model: {} reachable states, {} enabled edges",
        healthy.count, healthy.transitions
    );
    assert!(healthy.error.is_none());
    assert_eq!((healthy.count, healthy.transitions), (632, 6172));
    for (mode, expected) in [
        (Mode::EarlyReceipt, "sender confirmed before receiver saved"),
        (Mode::DuplicateSave, "more than one inbox row for an ID"),
    ] {
        let rejected = explore(mode);
        let (reason, trace) = rejected.error.expect("mutant survived");
        assert_eq!(reason, expected);
        println!(
            "{mode:?} rejected: {reason}; {trace:?} ({} discovered states, {} tried edges)",
            rejected.count, rejected.transitions
        );
    }
}
