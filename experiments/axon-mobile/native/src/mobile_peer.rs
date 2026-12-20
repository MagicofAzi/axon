//! Thin mobile ABI for a provisioned, single-peer PRNS session.
use crate::{
    journal::SNAPSHOT_CAP,
    peer_node::{PeerCommand, PeerError, PeerHandle, PeerReply, PeerRole, PeerStatus},
    LIMIT,
};
use std::{
    net::{Ipv4Addr, SocketAddr},
    path::Path,
    sync::Arc,
    time::Duration,
};

const TIMEOUT: Duration = Duration::from_secs(5);

fn code(error: PeerError) -> i32 {
    match error {
        PeerError::Invalid => -1,
        PeerError::Deadline => -2,
        PeerError::Unconfirmed => -3,
        PeerError::Internal => -4,
        PeerError::Full => -5,
        PeerError::Storage => -6,
    }
}

// Identical row encoding to Local chat. Outgoing "admitted" means a validated application receipt.
pub(crate) fn snapshot(status: PeerStatus) -> Option<Vec<u8>> {
    let mut out = vec![
        u8::from(status.online),
        status.inbox.len() as u8,
        status.outbox.len() as u8,
    ];
    for (side, id) in status.timeline {
        let (state, text) = match side {
            0 => {
                let row = status.outbox.iter().find(|r| r.id == id)?;
                (row.status, &row.text)
            }
            1 => {
                let row = status.inbox.iter().find(|r| r.id == id)?;
                (2, &row.text)
            }
            _ => return None,
        };
        out.extend([side, id, state, u8::from(state == 2), text.len() as u8]);
        out.extend_from_slice(text);
    }
    (out.len() <= SNAPSHOT_CAP).then_some(out)
}

/// # Safety
/// `path` must identify `len` readable bytes. Only use a provisioned app-private path.
#[no_mangle]
pub unsafe extern "C" fn axon_peer_open(
    path: *const u8,
    len: usize,
    server: u8,
    port: u16,
) -> *mut PeerHandle {
    if path.is_null() || !(1..=4096).contains(&len) || server > 1 || port == 0 {
        return std::ptr::null_mut();
    }
    // SAFETY: caller guarantees path length, with size checked above.
    let Ok(path) = std::str::from_utf8(unsafe { std::slice::from_raw_parts(path, len) }) else {
        return std::ptr::null_mut();
    };
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let role = if server == 1 {
        PeerRole::Server(addr)
    } else {
        PeerRole::Client(addr)
    };
    PeerHandle::spawn(Path::new(path), role, Arc::new(|_, _, _| {}))
        .map(|(handle, _)| Box::into_raw(Box::new(handle)))
        .unwrap_or(std::ptr::null_mut())
}

/// # Safety
/// Provide a live, uniquely owned handle or null. Serialize against all calls.
#[no_mangle]
pub unsafe extern "C" fn axon_peer_close(handle: *mut PeerHandle) {
    // SAFETY: caller supplies the unique handle.
    if !handle.is_null() {
        unsafe {
            drop(Box::from_raw(handle));
        }
    }
}

/// # Safety
/// Non-null handle must be live. Send requires `len` readable bytes.
#[no_mangle]
pub unsafe extern "C" fn axon_peer_command(
    handle: *const PeerHandle,
    op: u8,
    id: u8,
    text: *const u8,
    len: usize,
) -> i32 {
    // SAFETY: caller supplies a live reference or null.
    let Some(handle) = (unsafe { handle.as_ref() }) else {
        return -4;
    };
    let command = match op {
        3 if !text.is_null() && (1..=LIMIT).contains(&len) => {
            // SAFETY: caller guarantees readable input of validated length.
            let Ok(text) = std::str::from_utf8(unsafe { std::slice::from_raw_parts(text, len) })
            else {
                return -1;
            };
            PeerCommand::Send(text.into())
        }
        4 if id != 0 => PeerCommand::Retry(id),
        #[cfg(feature = "device-smoke")]
        5 if id != 0 && text.is_null() && len == 0 => {
            PeerCommand::ArmRecvFault(id, crate::peer_node::RecvFault::WithholdReceipt)
        }
        _ => return -1,
    };
    match handle.call(command, TIMEOUT) {
        Ok(PeerReply::Send { id, .. } | PeerReply::Retry { id, .. }) => i32::from(id),
        #[cfg(feature = "device-smoke")]
        Ok(PeerReply::Ack) if op == 5 => 0,
        Ok(_) => -4,
        Err(error) => code(error),
    }
}

/// # Safety
/// Non-null handle must be live and `out` writable for `cap` bytes; serialize against close.
#[no_mangle]
pub unsafe extern "C" fn axon_peer_snapshot(
    handle: *const PeerHandle,
    out: *mut u8,
    cap: usize,
) -> i32 {
    // SAFETY: caller supplies a live reference or null.
    let Some(handle) = (unsafe { handle.as_ref() }) else {
        return -4;
    };
    if out.is_null() || cap < SNAPSHOT_CAP {
        return -1;
    }
    match handle.call(PeerCommand::Status, TIMEOUT) {
        Ok(PeerReply::Status(status)) => {
            let Some(bytes) = snapshot(status) else {
                return -4;
            };
            // SAFETY: checked capacity and caller guarantees writable output.
            unsafe {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len());
            }
            bytes.len() as i32
        }
        Ok(_) => -4,
        Err(error) => code(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::peer_node::{provision_pair, RecvFault, SendOutcome};

    fn status(handle: &PeerHandle) -> PeerStatus {
        match handle.call(PeerCommand::Status, TIMEOUT).unwrap() {
            PeerReply::Status(status) => status,
            other => panic!("no status: {other:?}"),
        }
    }
    fn wait(handle: &PeerHandle) {
        assert!(matches!(
            handle
                .call(
                    PeerCommand::WaitConnected(Duration::from_secs(6)),
                    Duration::from_secs(7)
                )
                .unwrap(),
            PeerReply::Connected { .. }
        ));
    }
    fn rows(handle: &PeerHandle) -> Vec<(u8, u8, u8, String)> {
        let bytes = snapshot(status(handle)).unwrap();
        let mut tail = &bytes[3..];
        let mut out = Vec::new();
        while let [side, id, state, _, len, content @ ..] = tail {
            let (message, rest) = content.split_at(usize::from(*len));
            out.push((
                *side,
                *id,
                *state,
                String::from_utf8(message.to_vec()).unwrap(),
            ));
            tail = rest;
        }
        assert!(tail.is_empty());
        out
    }

    #[test]
    fn mobile_snapshot_keeps_mixed_local_order_after_lost_receipt_retry_and_reopen() {
        let root = crate::journal::test_dir("mobile-peer-order");
        let a = root.join("a");
        let b = root.join("b");
        provision_pair(&a, &b).unwrap();
        let hook: crate::peer_node::CommitHook = Arc::new(|_, _, _| {});
        let (left, started) = PeerHandle::spawn(
            &a,
            PeerRole::Server(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))),
            hook.clone(),
        )
        .unwrap();
        let (right, _) =
            PeerHandle::spawn(&b, PeerRole::Client(started.bound_addr), hook.clone()).unwrap();
        wait(&left);
        wait(&right);
        assert_eq!(
            left.call(PeerCommand::Send("First from iOS".into()), TIMEOUT),
            Ok(PeerReply::Send {
                id: 1,
                outcome: SendOutcome::Accepted
            })
        );
        assert_eq!(
            right.call(PeerCommand::Send("Then from Android".into()), TIMEOUT),
            Ok(PeerReply::Send {
                id: 1,
                outcome: SendOutcome::Accepted
            })
        );
        right
            .call(
                PeerCommand::ArmRecvFault(2, RecvFault::WithholdReceipt),
                TIMEOUT,
            )
            .unwrap();
        assert_eq!(
            left.call(
                PeerCommand::Send("Third, with receipt withheld".into()),
                TIMEOUT
            ),
            Ok(PeerReply::Send {
                id: 2,
                outcome: SendOutcome::Unconfirmed
            })
        );
        let pending = rows(&left);
        assert_eq!(
            pending.iter().map(|r| (r.0, r.1, r.2)).collect::<Vec<_>>(),
            [(0, 1, 2), (1, 1, 2), (0, 2, 1)]
        );
        let received = rows(&right);
        assert_eq!(
            received.iter().map(|r| (r.0, r.1, r.2)).collect::<Vec<_>>(),
            [(1, 1, 2), (0, 1, 2), (1, 2, 2)]
        );
        assert_eq!(
            left.call(PeerCommand::Retry(2), TIMEOUT),
            Ok(PeerReply::Retry {
                id: 2,
                outcome: SendOutcome::Accepted
            })
        );
        assert_eq!(rows(&right), received);
        let acknowledged = rows(&left);
        right.shutdown();
        left.shutdown();
        let (left, started) = PeerHandle::spawn(
            &a,
            PeerRole::Server(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))),
            hook.clone(),
        )
        .unwrap();
        let (right, _) = PeerHandle::spawn(&b, PeerRole::Client(started.bound_addr), hook).unwrap();
        wait(&right);
        assert_eq!(rows(&left), acknowledged);
        assert_eq!(rows(&right), received);
    }
}
