use prns_runtime::manifold::duty_gate::{DutyPush, DutyQueue, FixedDutyQueue};
use std::collections::VecDeque;

#[derive(Clone, Copy, Debug)]
enum Action {
    PushA,
    PushB,
    Oversize,
    Pop,
}
const ACTIONS: [Action; 4] = [Action::PushA, Action::PushB, Action::Oversize, Action::Pop];

fn replay(trace: &[Action]) {
    let mut actual = FixedDutyQueue::<2, 2>::default();
    let mut model = VecDeque::new();
    for action in trace {
        let frame = match action {
            Action::PushA => Some((&b"a"[..], 10)),
            Action::PushB => Some((&b"bb"[..], 23)),
            Action::Oversize => Some((&b"xxx"[..], 99)),
            Action::Pop => None,
        };
        if let Some((bytes, airtime)) = frame {
            let expected = if model.len() == 2 || bytes.len() > 2 {
                DutyPush::Refused
            } else {
                model.push_back((airtime, bytes.to_vec()));
                DutyPush::Queued
            };
            assert_eq!(actual.push_back(bytes, airtime), expected, "{trace:?}");
        } else {
            assert_eq!(
                actual.pop_front_with(|b| b.to_vec()),
                model.pop_front(),
                "{trace:?}"
            );
        }
        assert_eq!(actual.is_empty(), model.is_empty());
        assert_eq!(actual.is_full(), model.len() == 2);
    }
    while let Some(expected) = model.pop_front() {
        assert_eq!(
            actual.pop_front_with(|b| b.to_vec()),
            Some(expected),
            "{trace:?}"
        );
    }
    assert_eq!(actual.pop_front_with(|_| ()), None);
}

fn enumerate(trace: &mut Vec<Action>, depth: usize) -> usize {
    replay(trace);
    if depth == 0 {
        return 1;
    }
    let mut count = 1;
    for event in ACTIONS {
        trace.push(event);
        count += enumerate(trace, depth - 1);
        trace.pop();
    }
    count
}

#[test]
fn prns_fixed_duty_queue_fifo_capacity_and_refusal() {
    let n = enumerate(&mut Vec::new(), 7);
    assert_eq!(n, 21_845);
    println!("PRNS FixedDutyQueue<2,2>: {n} traces of lengths 0–7, FIFO and non-mutating refusal");
}
