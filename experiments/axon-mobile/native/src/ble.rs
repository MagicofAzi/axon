//! GATT carries PRNS datagrams directly. There is no socket, IP address, or discovery fallback.
//! All `BlePort` methods are called serially by the platform radio owner.
use crate::{
    journal::Journal,
    mobile_peer::snapshot,
    peer_node::{PeerCommand, PeerError, PeerHandle, PeerReply},
};
use personal_rns::{
    identity::IdentityHash,
    interfaces::*,
    manifold::interface_seam::{Interface, InterfaceSeam},
    wire::BROADCAST_MTU,
};
use std::{
    path::{Path, PathBuf},
    sync::mpsc::{Receiver, TryRecvError},
};
use tokio::sync::mpsc;

const GATT: usize = 20; // ATT MTU 23 minus ATT header. Do not depend on larger MTU.
const PAYLOAD: usize = GATT - 2;
const MAX: usize = BROADCAST_MTU + 1;
const HELLO: u8 = 1;
const CONSENT: u8 = 2;
const FRAME: u8 = 3;
const DECLINE: u8 = 4;
const KEEPALIVE: u8 = 5;
const START: u8 = 1;
const END: u8 = 2;
const QUEUE: usize = 16;

struct Split {
    record: Vec<u8>,
    offset: usize,
}
impl Split {
    fn next(&mut self) -> Option<Vec<u8>> {
        if self.offset == self.record.len() {
            return None;
        }
        let stop = (self.offset + PAYLOAD).min(self.record.len());
        let mut bytes = vec![
            (if self.offset == 0 { START } else { 0 })
                | if stop == self.record.len() { END } else { 0 },
            (self.offset / PAYLOAD) as u8,
        ];
        bytes.extend_from_slice(&self.record[self.offset..stop]);
        self.offset = stop;
        Some(bytes)
    }
}
#[derive(Default)]
struct Join {
    data: Vec<u8>,
    index: u8,
}
impl Join {
    fn ingest(&mut self, bytes: &[u8]) -> Result<Option<Vec<u8>>, ()> {
        if !(3..=GATT).contains(&bytes.len()) || bytes[0] & !(START | END) != 0 {
            return Err(());
        }
        let start = bytes[0] & START != 0;
        let end = bytes[0] & END != 0;
        if start != (self.index == 0)
            || bytes[1] != self.index
            || (!end && bytes.len() != GATT)
            || self.data.len() + bytes.len() - 2 > MAX
        {
            return Err(());
        }
        self.data.extend_from_slice(&bytes[2..]);
        if end {
            self.index = 0;
            Ok(Some(std::mem::take(&mut self.data)))
        } else {
            self.index += 1;
            Ok(None)
        }
    }
}

pub(crate) struct BleInterface {
    tag: [u8; 16],
    from_radio: mpsc::Receiver<Vec<u8>>,
    to_radio: mpsc::Sender<Vec<u8>>,
}
impl Interface for BleInterface {
    const HW_MTU: usize = BROADCAST_MTU;
    const KIND: InterfaceKind = InterfaceKind::BluetoothPeer;
    fn channel_tag(&self) -> &[u8] {
        &self.tag
    }
    fn descriptor(&self) -> InterfaceDescriptor {
        InterfaceDescriptor {
            id: InterfaceId::from_channel_tag(Self::KIND, &self.tag),
            capabilities: InterfaceCapabilities {
                ingress: IngressCapability::Enabled,
                egress: EgressCapability::Enabled(TransportCapability::CrossInterfaceOnly),
            },
            mode: InterfaceMode::Full,
            gravity: InterfaceGravity::ZERO,
            bitrate: BitrateBps::guess(16_000),
            hardware_mtu: None,
            announce_rate_limit: None,
            announce_bandwidth_cap: AnnounceBandwidthCap::Unlimited,
            airtime_duty_cycle: None,
            common: InterfaceCommonPolicy::RNS_DEFAULT,
        }
    }
    async fn run<S: InterfaceSeam>(mut self, mut seam: S) {
        loop {
            tokio::select! {
                frame = self.from_radio.recv() => match frame {
                    Some(frame) => seam.next_inbound(&frame).await, None => return,
                },
                bytes = seam.next_outbound() => {
                    // Bounded buffering, and a failed/overloaded radio connection is closed by the host.
                    if bytes.len() > BROADCAST_MTU || self.to_radio.send(bytes.to_vec()).await.is_err() { return; }
                }
            }
        }
    }
}
impl ReportsStatus for BleInterface {}

type Reply = Receiver<Result<PeerReply, PeerError>>;
struct Link {
    peer: PeerHandle,
    input: mpsc::Sender<Vec<u8>>,
    output: mpsc::Receiver<Vec<u8>>,
    query: Option<Reply>,
    action: Option<Reply>,
    snap: Vec<u8>,
}

pub struct BlePort {
    root: PathBuf,
    own: [u8; 16],
    remote: Option<[u8; 16]>,
    pin: Option<[u8; 16]>,
    local_yes: bool,
    remote_yes: bool,
    denied: bool,
    failed: bool,
    control: std::collections::VecDeque<Vec<u8>>,
    split: Option<Split>,
    join: Join,
    link: Option<Link>,
    result: i32,
    keepalive: std::time::Instant,
}
impl BlePort {
    fn new(path: PathBuf, pin: Option<[u8; 16]>) -> Option<Self> {
        let own = *Journal::nearby_identity(&path).ok()?.as_bytes();
        let mut hello = vec![HELLO];
        hello.extend(own);
        Some(Self {
            root: path,
            own,
            remote: None,
            pin,
            local_yes: false,
            remote_yes: false,
            denied: false,
            failed: false,
            control: [hello].into(),
            split: None,
            join: Join::default(),
            link: None,
            result: 0,
            keepalive: std::time::Instant::now(),
        })
    }
    fn begin(&mut self) -> Result<(), ()> {
        if !self.local_yes || !self.remote_yes || self.link.is_some() || self.denied {
            return Ok(());
        }
        let tag = self.remote.ok_or(())?;
        let store = Journal::nearby_peer(&self.root, IdentityHash::new(tag)).map_err(|_| ())?;
        let (input, from_radio) = mpsc::channel(QUEUE);
        let (to_radio, output) = mpsc::channel(QUEUE);
        let peer = PeerHandle::spawn_bluetooth(
            store,
            BleInterface {
                tag,
                from_radio,
                to_radio,
            },
        )
        .map_err(|_| ())?;
        self.link = Some(Link {
            peer,
            input,
            output,
            query: None,
            action: None,
            snap: Vec::new(),
        });
        Ok(())
    }
    fn approve(&mut self, accept: bool) -> Result<(), ()> {
        if self.remote.is_none() || self.local_yes || self.denied || self.failed {
            return Err(());
        }
        self.local_yes = accept;
        self.denied = !accept;
        self.control
            .push_back(vec![if accept { CONSENT } else { DECLINE }]);
        self.begin()
    }
    fn ingest(&mut self, fragment: &[u8]) -> Result<(), ()> {
        if self.failed {
            return Err(());
        }
        let Some(record) = self.join.ingest(fragment)? else {
            return Ok(());
        };
        match record.as_slice() {
            [HELLO, id @ ..]
                if id.len() == 16 && self.remote.is_none() && id != self.own && id != [0; 16] =>
            {
                self.remote = Some(id.try_into().map_err(|_| ())?);
                if self.pin == self.remote {
                    self.approve(true)?;
                } else if self.pin.is_some() {
                    self.approve(false)?;
                }
            }
            [CONSENT] if self.remote.is_some() && !self.remote_yes && !self.denied => {
                self.remote_yes = true;
                self.begin()?;
            }
            [KEEPALIVE] if self.remote.is_some() => (),
            [DECLINE] if self.remote.is_some() && self.link.is_none() => self.denied = true,
            [FRAME, raw @ ..] if !raw.is_empty() && self.link.is_some() => {
                self.link
                    .as_ref()
                    .ok_or(())?
                    .input
                    .try_send(raw.to_vec())
                    .map_err(|_| ())?;
            }
            _ => return Err(()),
        }
        Ok(())
    }
    fn take(&mut self) -> Option<Vec<u8>> {
        if self.failed {
            return None;
        }
        if let Some(chunk) = self.split.as_mut().and_then(Split::next) {
            return Some(chunk);
        }
        let record = if let Some(control) = self.control.pop_front() {
            control
        } else {
            let raw = self.link.as_mut()?.output.try_recv().ok()?;
            let mut record = vec![FRAME];
            record.extend(raw);
            record
        };
        let mut splitter = Split { record, offset: 0 };
        let next = splitter.next();
        self.split = Some(splitter);
        next
    }
    fn poll(&mut self) {
        if self.remote.is_some()
            && !self.denied
            && !self.failed
            && self.keepalive.elapsed().as_millis() >= 1500
            && !self.control.iter().any(|x| x.as_slice() == [KEEPALIVE])
        {
            self.control.push_back(vec![KEEPALIVE]);
            self.keepalive = std::time::Instant::now();
        }
        let Some(link) = self.link.as_mut() else {
            return;
        };
        if let Some(action) = &link.action {
            match action.try_recv() {
                Ok(Ok(PeerReply::Send { id, .. } | PeerReply::Retry { id, .. })) => {
                    self.result = i32::from(id);
                    link.action = None;
                }
                Ok(_) | Err(TryRecvError::Disconnected) => {
                    self.result = -3;
                    link.action = None;
                }
                Err(TryRecvError::Empty) => (),
            }
        }
        if let Some(query) = &link.query {
            match query.try_recv() {
                Ok(Ok(PeerReply::Status(st))) => {
                    link.snap = snapshot(st).unwrap_or_default();
                    link.query = None;
                }
                Ok(_) | Err(TryRecvError::Disconnected) => {
                    self.failed = true;
                    link.query = None;
                }
                Err(TryRecvError::Empty) => (),
            }
        }
        if link.query.is_none() {
            link.query = link.peer.submit(PeerCommand::Status).ok();
        }
    }
    fn phase(&self) -> i32 {
        if self.failed {
            -1
        } else if self.denied {
            -2
        } else if self
            .link
            .as_ref()
            .is_some_and(|l| l.snap.first() == Some(&1))
        {
            4
        } else if self.link.is_some() {
            3
        } else if self.local_yes {
            2
        } else if self.remote.is_some() {
            1
        } else {
            0
        }
    }
    fn send(&mut self, text: &str, retry: u8) -> i32 {
        if self.phase() != 4 {
            return -3;
        }
        let Some(link) = self.link.as_mut() else {
            return -3;
        };
        if link.action.is_some() || self.result != 0 {
            return -3;
        }
        let cmd = if retry != 0 {
            PeerCommand::Retry(retry)
        } else if crate::valid_text(text.as_bytes()) {
            PeerCommand::Send(text.into())
        } else {
            return -1;
        };
        link.action = link.peer.submit(cmd).ok();
        if link.action.is_some() {
            0
        } else {
            -4
        }
    }
}

// FFI pointers are scoped to the call. The platforms serialize all access on their radio owner.
unsafe fn input<'a>(ptr: *const u8, n: usize, max: usize) -> Option<&'a [u8]> {
    if ptr.is_null() || n == 0 || n > max {
        None
    } else {
        Some(unsafe { std::slice::from_raw_parts(ptr, n) })
    }
}
unsafe fn output(bytes: &[u8], ptr: *mut u8, cap: usize) -> i32 {
    if ptr.is_null() || cap < bytes.len() {
        return -1;
    }
    unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len()) };
    bytes.len() as i32
}
#[no_mangle]
pub unsafe extern "C" fn axon_ble_open(path: *const u8, n: usize, pin: *const u8) -> *mut BlePort {
    let Some(path) = (unsafe { input(path, n, 4096) })
        .and_then(|b| std::str::from_utf8(b).ok())
        .map(Path::new)
        .filter(|p| p.is_absolute())
    else {
        return std::ptr::null_mut();
    };
    let saved = if pin.is_null() {
        None
    } else {
        Some(unsafe { *pin.cast::<[u8; 16]>() })
    };
    BlePort::new(path.to_owned(), saved)
        .map(|v| Box::into_raw(Box::new(v)))
        .unwrap_or(std::ptr::null_mut())
}
#[no_mangle]
pub unsafe extern "C" fn axon_ble_close(ptr: *mut BlePort) {
    if ptr.is_null() {
        return;
    }
    let mut port = unsafe { Box::from_raw(ptr) };
    if let Some(link) = port.link.take() {
        // Releasing GATT does not wait for PRNS deadlines on the UI thread.
        std::thread::spawn(move || {
            drop(link.input);
            drop(link.output);
            drop(link.peer);
        });
    }
}
#[no_mangle]
pub unsafe extern "C" fn axon_ble_ingest(ptr: *mut BlePort, bytes: *const u8, n: usize) -> i32 {
    let (Some(port), Some(chunk)) = (unsafe { ptr.as_mut() }, unsafe { input(bytes, n, GATT) })
    else {
        return -1;
    };
    if port.ingest(chunk).is_err() {
        port.failed = true;
        -1
    } else {
        0
    }
}
#[no_mangle]
pub unsafe extern "C" fn axon_ble_take(ptr: *mut BlePort, out: *mut u8, cap: usize) -> i32 {
    let Some(port) = (unsafe { ptr.as_mut() }) else {
        return -1;
    };
    if cap < GATT || out.is_null() {
        return -1;
    }
    port.take()
        .map_or(0, |bytes| unsafe { output(&bytes, out, cap) })
}
#[no_mangle]
pub unsafe extern "C" fn axon_ble_auth(ptr: *mut BlePort, accept: u8) -> i32 {
    let Some(port) = (unsafe { ptr.as_mut() }) else {
        return -1;
    };
    if accept > 1 || port.approve(accept == 1).is_err() {
        port.failed = true;
        -1
    } else {
        0
    }
}
#[no_mangle]
pub unsafe extern "C" fn axon_ble_phase(ptr: *mut BlePort, remote: *mut u8) -> i32 {
    let Some(port) = (unsafe { ptr.as_mut() }) else {
        return -1;
    };
    port.poll();
    if !remote.is_null() {
        unsafe { output(&port.remote.unwrap_or([0; 16]), remote, 16) };
    }
    port.phase()
}
#[no_mangle]
pub unsafe extern "C" fn axon_ble_snapshot(ptr: *mut BlePort, out: *mut u8, cap: usize) -> i32 {
    let Some(port) = (unsafe { ptr.as_mut() }) else {
        return -1;
    };
    if port.phase() != 4 {
        return 0;
    }
    let Some(link) = &port.link else {
        return 0;
    };
    unsafe { output(&link.snap, out, cap) }
}
#[no_mangle]
pub unsafe extern "C" fn axon_ble_send(
    ptr: *mut BlePort,
    text: *const u8,
    n: usize,
    retry: u8,
) -> i32 {
    let Some(port) = (unsafe { ptr.as_mut() }) else {
        return -1;
    };
    let text = if retry != 0 {
        ""
    } else {
        let Some(s) =
            (unsafe { input(text, n, crate::LIMIT) }).and_then(|v| std::str::from_utf8(v).ok())
        else {
            return -1;
        };
        s
    };
    port.send(text, retry)
}
#[no_mangle]
pub unsafe extern "C" fn axon_ble_result(ptr: *mut BlePort) -> i32 {
    unsafe { ptr.as_mut() }.map_or(-1, |port| std::mem::take(&mut port.result))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};
    #[test]
    fn default_mtu_reassembly_rejects_bad_order_and_covers_every_length() {
        for length in 1..=MAX {
            let bytes = (0..length).map(|n| n as u8).collect::<Vec<_>>();
            let mut split = Split {
                record: bytes.clone(),
                offset: 0,
            };
            let mut join = Join::default();
            while let Some(ch) = split.next() {
                assert!(ch.len() <= 20);
                if let Some(got) = join.ingest(&ch).unwrap() {
                    assert_eq!(got, bytes);
                }
            }
            assert_eq!(join.index, 0);
        }
        assert!(Join::default().ingest(&[END, 1, 9]).is_err());
        assert!(Join::default().ingest(&[START, 0, 9]).is_err());
        assert!(Join::default().ingest(&[START | END | 4, 0, 9]).is_err());
    }
    fn pump(a: &mut BlePort, b: &mut BlePort) {
        for _ in 0..2 {
            if let Some(ch) = a.take() {
                b.ingest(&ch).unwrap();
            }
            if let Some(ch) = b.take() {
                a.ingest(&ch).unwrap();
            }
        }
        a.poll();
        b.poll();
        std::thread::sleep(Duration::from_millis(4));
    }
    fn until(a: &mut BlePort, b: &mut BlePort, condition: impl Fn(&BlePort, &BlePort) -> bool) {
        let end = Instant::now() + Duration::from_secs(13);
        while !condition(a, b) && Instant::now() < end {
            pump(a, b);
        }
        assert!(
            condition(a, b),
            "BLE model stalled at phases {} / {}",
            a.phase(),
            b.phase()
        );
    }
    #[test]
    fn actual_prns_datagrams_over_gatt_fragments_consent_unicode_receipts_reopen() {
        let root = crate::journal::test_dir("ble-frames");
        let left = root.join("left");
        let right = root.join("right");
        let mut a = BlePort::new(left.clone(), None).unwrap();
        let mut b = BlePort::new(right.clone(), None).unwrap();
        until(&mut a, &mut b, |a, b| a.phase() == 1 && b.phase() == 1);
        assert_eq!(a.send("before consent", 0), -3);
        a.approve(true).unwrap();
        until(&mut a, &mut b, |_, b| b.remote_yes);
        assert!(b.link.is_none());
        b.approve(false).unwrap();
        until(&mut a, &mut b, |a, _| a.phase() == -2);
        drop(a);
        drop(b);
        let mut a = BlePort::new(left.clone(), None).unwrap();
        let mut b = BlePort::new(right.clone(), None).unwrap();
        until(&mut a, &mut b, |a, b| a.phase() == 1 && b.phase() == 1);
        a.approve(true).unwrap();
        b.approve(true).unwrap();
        until(&mut a, &mut b, |a, b| a.phase() == 4 && b.phase() == 4);
        let text =
            "Bluetooth only — παράδειγμα · 東京 · 🧪 repeated, with default ATT fragmentation";
        assert_eq!(a.send(text, 0), 0);
        until(&mut a, &mut b, |a, b| {
            a.link
                .as_ref()
                .unwrap()
                .snap
                .windows(text.len())
                .any(|s| s == text.as_bytes())
                && b.link
                    .as_ref()
                    .unwrap()
                    .snap
                    .windows(text.len())
                    .any(|s| s == text.as_bytes())
                && a.result > 0
        });
        assert_eq!(b.send("Return receipt", 0), 0);
        until(&mut a, &mut b, |a, b| {
            a.link
                .as_ref()
                .unwrap()
                .snap
                .windows(14)
                .any(|s| s == b"Return receipt")
                && b.result > 0
        });
        // Withhold the receiver's application receipt for one admitted frame; this is not a BLE indication ACK.
        b.link
            .as_ref()
            .unwrap()
            .peer
            .call(
                PeerCommand::ArmRecvFault(2, crate::peer_node::RecvFault::WithholdReceipt),
                Duration::from_secs(2),
            )
            .unwrap();
        a.result = 0;
        assert_eq!(a.send("Withheld over GATT", 0), 0);
        until(&mut a, &mut b, |a, b| {
            a.result == 2 && b.link.as_ref().unwrap().snap.get(1) == Some(&2)
        });
        let pending = &a.link.as_ref().unwrap().snap;
        assert!(pending.windows(4).any(|row| row == [0, 2, 1, 0]));
        a.result = 0;
        assert_eq!(a.send("", 2), 0);
        until(&mut a, &mut b, |a, b| {
            a.result == 2
                && a.link
                    .as_ref()
                    .unwrap()
                    .snap
                    .windows(4)
                    .any(|row| row == [0, 2, 2, 1])
                && b.link.as_ref().unwrap().snap.get(1) == Some(&2)
        });
        let (aid, bid) = (a.own, b.own);
        drop(a);
        drop(b);
        let mut a = BlePort::new(left, Some(bid)).unwrap();
        let mut b = BlePort::new(right, Some(aid)).unwrap();
        until(&mut a, &mut b, |a, b| a.phase() == 4 && b.phase() == 4);
        let snap = &b.link.as_ref().unwrap().snap;
        assert_eq!(&snap[..3], &[1, 2, 1]);
        assert!(snap.windows(text.len()).any(|s| s == text.as_bytes()));
    }
}
