//! Native bridge for consented, DNS-SD-resolved IPv4 neighbors. Discovery and local consent
//! belong to the foreground platform controller. The candidate is not trusted until PeerHandle
//! validates its expected PRNS identity on identified links in both directions.
use crate::{
    journal::Journal,
    peer_node::{PeerHandle, PeerRole},
};
use personal_rns::identity::IdentityHash;
use std::{
    net::{Ipv4Addr, SocketAddr},
    path::Path,
    sync::Arc,
};

const PORT: u16 = 49164;

fn endpoint(local: Ipv4Addr, peer: Ipv4Addr, prefix: u8) -> bool {
    if !(8..=30).contains(&prefix) || local == peer {
        return false;
    }
    if ![local, peer]
        .into_iter()
        .all(|i| i.is_private() || i.is_link_local())
    {
        return false;
    }
    let host = u32::MAX >> prefix;
    let (a, b) = (u32::from(local), u32::from(peer));
    a & !host == b & !host
        && [a, b]
            .into_iter()
            .all(|n| n & host != 0 && n & host != host)
}

fn role(own: [u8; 16], peer: [u8; 16], local: Ipv4Addr, remote: Ipv4Addr) -> PeerRole {
    if own < peer {
        PeerRole::Server(SocketAddr::from((local, PORT)))
    } else {
        PeerRole::Client(SocketAddr::from((remote, PORT)))
    }
}

// SAFETY: caller supplies the exact readable length; no pointer is retained.
unsafe fn stored_path<'a>(buf: *const u8, len: usize) -> Option<&'a Path> {
    if buf.is_null() || !(1..=4096).contains(&len) {
        return None;
    }
    let bytes = unsafe { std::slice::from_raw_parts(buf, len) };
    let path = Path::new(std::str::from_utf8(bytes).ok()?);
    path.is_absolute().then_some(path)
}

/// # Safety
/// Path must be readable; `out` must be writable for 16 bytes.
#[no_mangle]
pub unsafe extern "C" fn axon_nearby_identity(buf: *const u8, len: usize, out: *mut u8) -> i32 {
    let Some(root) = (unsafe { stored_path(buf, len) }) else {
        return -1;
    };
    if out.is_null() {
        return -1;
    }
    let Ok(id) = Journal::nearby_identity(root) else {
        return -6;
    };
    unsafe { std::ptr::copy_nonoverlapping(id.as_bytes().as_ptr(), out, 16) };
    16
}

/// # Safety
/// Path must be readable; `peer` must be readable for 16 bytes. Addresses are numeric network
/// order. Call only after user consent to this candidate or to resume the persisted pin.
#[no_mangle]
pub unsafe extern "C" fn axon_nearby_open(
    buf: *const u8,
    len: usize,
    peer: *const u8,
    local: u32,
    remote: u32,
    prefix: u8,
) -> *mut PeerHandle {
    let Some(root) = (unsafe { stored_path(buf, len) }) else {
        return std::ptr::null_mut();
    };
    let (local, remote) = (Ipv4Addr::from(local), Ipv4Addr::from(remote));
    if peer.is_null() || !endpoint(local, remote, prefix) {
        return std::ptr::null_mut();
    }
    let pin = unsafe { *peer.cast::<[u8; 16]>() };
    if pin == [0; 16] {
        return std::ptr::null_mut();
    }
    let Ok(journal) = Journal::nearby_peer(root, IdentityHash::new(pin)) else {
        return std::ptr::null_mut();
    };
    let role = role(*journal.identity_hash().as_bytes(), pin, local, remote);
    PeerHandle::spawn_journal(journal, role, Arc::new(|_, _, _| {}))
        .map(|(peer, _)| Box::into_raw(Box::new(peer)))
        .unwrap_or(std::ptr::null_mut())
}

/// Load one already verified conversation without starting a listener or dialing.
/// # Safety
/// `buf` and `peer` are readable for `len` and 16 bytes; `out` is writable for `cap` bytes.
#[no_mangle]
pub unsafe extern "C" fn axon_nearby_history(
    buf: *const u8,
    len: usize,
    peer: *const u8,
    out: *mut u8,
    cap: usize,
) -> i32 {
    let Some(root) = (unsafe { stored_path(buf, len) }) else {
        return -1;
    };
    if out.is_null() || peer.is_null() || cap < crate::journal::SNAPSHOT_CAP {
        return -1;
    }
    let pin = unsafe { *peer.cast::<[u8; 16]>() };
    let dir = root.join(crate::peer_node::hex_encode(&pin));
    let Ok(mut journal) = Journal::open_single(&dir) else {
        return -6;
    };
    if journal.pin().as_bytes() != &pin {
        return -6;
    }
    journal.state.ensure_timeline();
    let Ok(status) = crate::peer_node::journal_status(&journal, false, None, None) else {
        return -4;
    };
    let Some(bytes) = crate::mobile_peer::snapshot(status) else {
        return -4;
    };
    unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len()) };
    bytes.len() as i32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::peer_node::{PeerCommand, PeerReply, SendOutcome};
    use std::time::Duration;

    #[test]
    fn nearby_endpoint_and_deterministic_role() {
        let p = |s: &str| s.parse::<Ipv4Addr>().unwrap();
        assert!(endpoint(p("192.168.2.5"), p("192.168.2.22"), 24));
        for remote in [
            "192.168.3.22",
            "192.168.2.5",
            "192.168.2.0",
            "192.168.2.255",
            "127.0.0.1",
            "8.8.8.8",
            "224.0.0.1",
        ] {
            assert!(!endpoint(p("192.168.2.5"), p(remote), 24));
        }
        let local = p("192.168.2.5");
        let remote = p("192.168.2.22");
        assert_eq!(
            role([1; 16], [2; 16], local, remote),
            PeerRole::Server(SocketAddr::from((local, PORT)))
        );
        assert_eq!(
            role([2; 16], [1; 16], remote, local),
            PeerRole::Client(SocketAddr::from((local, PORT)))
        );
    }

    #[test]
    fn nearby_independent_identity_consent_pin_and_restart_loopback() {
        let root = crate::journal::test_dir("nearby");
        let a = root.join("a");
        let b = root.join("b");
        let c = root.join("wrong");
        let ida = Journal::nearby_identity(&a).unwrap();
        let idb = Journal::nearby_identity(&b).unwrap();
        let idc = Journal::nearby_identity(&c).unwrap();
        assert_ne!(ida, idb);
        assert_eq!(Journal::nearby_identity(&a).unwrap(), ida);
        assert!(Journal::nearby_peer(&a, ida).is_err());
        let hook: crate::peer_node::CommitHook = Arc::new(|_, _, _| {});
        let start = |root: &Path, pin, role| {
            PeerHandle::spawn_journal(Journal::nearby_peer(root, pin).unwrap(), role, hook.clone())
                .unwrap()
        };
        let (left, bound) = start(
            &a,
            idb,
            PeerRole::Server(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))),
        );
        let time = Duration::from_secs(4);
        // No opted-in right peer, and a mismatching third peer never creates a usable chat.
        assert!(left.call(PeerCommand::Send("Denied".into()), time).is_err());
        let (wrong, _) = start(&c, ida, PeerRole::Client(bound.bound_addr));
        assert!(left
            .call(PeerCommand::WaitConnected(Duration::from_millis(550)), time)
            .is_err());
        assert_ne!(idb, idc);
        drop(wrong);
        let (right, _) = start(&b, ida, PeerRole::Client(bound.bound_addr));
        let connected = |h: &PeerHandle| {
            assert!(matches!(
                h.call(
                    PeerCommand::WaitConnected(time),
                    time + Duration::from_secs(1)
                ),
                Ok(PeerReply::Connected { .. })
            ))
        };
        connected(&left);
        connected(&right);
        for (h, text) in [(&left, "From iOS"), (&right, "From Android")] {
            assert!(matches!(
                h.call(PeerCommand::Send(text.into()), time),
                Ok(PeerReply::Send {
                    id: 1,
                    outcome: SendOutcome::Accepted
                })
            ));
        }
        drop(right);
        drop(left);
        let restored = Journal::nearby_peer(&b, ida).unwrap();
        assert_eq!(restored.identity_hash(), idb);
        assert_eq!(restored.state.timeline, [(1, 1), (0, 1)]);
        assert_eq!(restored.state.inbox.text(1), Some(&b"From iOS"[..]));
        drop(restored);
        let path = b.to_str().unwrap().as_bytes();
        let mut history = vec![0; crate::journal::SNAPSHOT_CAP];
        let count = unsafe {
            axon_nearby_history(
                path.as_ptr(),
                path.len(),
                ida.as_bytes().as_ptr(),
                history.as_mut_ptr(),
                history.len(),
            )
        };
        assert!(count > 3);
        assert_eq!(&history[..3], &[0, 1, 1]); // no live presence in a disk snapshot
        assert!(history[..count as usize]
            .windows(8)
            .any(|window| window == b"From iOS"));
        let unknown = unsafe {
            axon_nearby_history(
                path.as_ptr(),
                path.len(),
                idc.as_bytes().as_ptr(),
                history.as_mut_ptr(),
                history.len(),
            )
        };
        assert_eq!(unknown, -6);
        assert!(!b
            .join(crate::peer_node::hex_encode(idc.as_bytes()))
            .exists());
    }
}
