//! Four fixed demo members, one authoritative host, three independent loopback PRNS links.
use crate::{
    journal::Journal,
    peer_node::{hex_encode, PeerCommand, PeerError, PeerHandle, PeerReply, PeerRole},
};
use personal_rns::identity::IdentityHash;
use std::{
    fs::{self, OpenOptions},
    io::Write,
    net::{Ipv4Addr, SocketAddr},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::{
        mpsc::{self, Receiver, SyncSender, TryRecvError},
        Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};

const LIMIT: usize = 125;
const MAX: usize = 32;
const PORTS: [u16; 3] = [49165, 49166, 49167];
const RETRY: Duration = Duration::from_millis(650);
const NAMES: [&str; 4] = ["mac", "ios", "pixel", "usb"];

fn address(member: u8) -> SocketAddr {
    SocketAddr::from((Ipv4Addr::LOCALHOST, PORTS[usize::from(member - 1)]))
}
fn id(text: &str) -> Option<[u8; 16]> {
    if text.len() != 32 || !text.bytes().all(|x| x.is_ascii_hexdigit()) {
        return None;
    }
    let mut bytes = [0; 16];
    for (i, v) in bytes.iter_mut().enumerate() {
        *v = u8::from_str_radix(&text[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(bytes)
}
fn config(root: &Path, part: u8) -> Option<Vec<IdentityHash>> {
    let raw = fs::read_to_string(root.join("room.cfg")).ok()?;
    let mut lines = raw.lines();
    if lines.next()? != format!("AXONROOM1 {part}") {
        return None;
    }
    let keys = lines
        .map(|s| id(s).map(IdentityHash::new))
        .collect::<Option<Vec<_>>>()?;
    (keys.len() == if part == 0 { 3 } else { 1 }).then_some(keys)
}
pub fn seed(root: &Path) -> Result<(), &'static str> {
    fs::create_dir(root).map_err(|_| "seed root must be new")?;
    let dirs = NAMES.map(|x| root.join(x));
    let ids = dirs
        .iter()
        .map(|dir| Journal::nearby_identity(dir).map_err(|_| "identity"))
        .collect::<Result<Vec<_>, _>>()?;
    for (i, dir) in dirs.iter().enumerate() {
        let pins: Vec<_> = if i == 0 {
            ids[1..].to_vec()
        } else {
            vec![ids[0]]
        };
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(dir.join("room.cfg"))
            .map_err(|_| "config")?;
        writeln!(file, "AXONROOM1 {i}").map_err(|_| "write")?;
        for pin in pins {
            drop(Journal::nearby_peer(dir, pin).map_err(|_| "journal")?);
            writeln!(file, "{}", hex_encode(pin.as_bytes())).map_err(|_| "write")?;
        }
        file.sync_all().map_err(|_| "sync")?;
    }
    Ok(())
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Event {
    seq: u8,
    author: u8,
    origin: u8,
    text: String,
}
impl Event {
    fn wire(&self) -> String {
        format!(
            "R1:{:02x}:{}:{:02x}:{}",
            self.seq, self.author, self.origin, self.text
        )
    }
    fn parse(s: &str) -> Option<Self> {
        let mut fields = s.splitn(5, ':');
        if fields.next()? != "R1" {
            return None;
        }
        let seq = u8::from_str_radix(fields.next()?, 16).ok()?;
        let author = fields.next()?.parse::<u8>().ok()?;
        let origin = u8::from_str_radix(fields.next()?, 16).ok()?;
        let text = fields.next()?.to_owned();
        if seq == 0
            || usize::from(seq) > MAX
            || author > 3
            || origin == 0
            || usize::from(origin) > MAX
            || !valid(&text)
        {
            return None;
        }
        let result = Self {
            seq,
            author,
            origin,
            text,
        };
        (result.wire() == s).then_some(result)
    }
}
fn valid(text: &str) -> bool {
    text.len() <= LIMIT && crate::valid_text(text.as_bytes())
}
fn decode_ledger(raw: &[u8]) -> Option<Vec<Event>> {
    let mut tail = raw.strip_prefix(b"AXONROOM1\n")?;
    let mut rows: Vec<Event> = Vec::new();
    while !tail.is_empty() {
        let (&n, rest) = tail.split_first()?;
        let (frame, left) = rest.split_at_checked(usize::from(n))?;
        tail = left;
        let event = Event::parse(std::str::from_utf8(frame).ok()?)?;
        if usize::from(event.seq) != rows.len() + 1
            || rows
                .iter()
                .any(|e| e.author == event.author && e.origin == event.origin)
        {
            return None;
        }
        rows.push(event);
    }
    Some(rows)
}
struct Ledger {
    root: PathBuf,
    rows: Vec<Event>,
}
impl Ledger {
    fn open(root: &Path) -> Option<Self> {
        let rows = match fs::read(root.join("room.events")) {
            Ok(raw) if raw.len() <= MAX * 160 + 10 => decode_ledger(&raw)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            _ => return None,
        };
        Some(Self {
            root: root.to_owned(),
            rows,
        })
    }
    fn admit(&mut self, author: u8, origin: u8, text: &str) -> Result<bool, ()> {
        if let Some(existing) = self
            .rows
            .iter()
            .find(|e| e.author == author && e.origin == origin)
        {
            return if existing.text == text {
                Ok(false)
            } else {
                Err(())
            };
        }
        if self.rows.len() >= MAX || origin == 0 || !valid(text) {
            return Err(());
        }
        let row = Event {
            seq: (self.rows.len() + 1) as u8,
            author,
            origin,
            text: text.into(),
        };
        let mut bytes = b"AXONROOM1\n".to_vec();
        for e in self.rows.iter().chain(std::iter::once(&row)) {
            let line = e.wire();
            bytes.push(line.len() as u8);
            bytes.extend(line.as_bytes());
        }
        let tmp = self.root.join("room.next");
        let mut f = OpenOptions::new()
            .write(true)
            .truncate(true)
            .create(true)
            .mode(0o600)
            .open(&tmp)
            .map_err(|_| ())?;
        f.write_all(&bytes)
            .and_then(|_| f.sync_all())
            .map_err(|_| ())?;
        fs::rename(tmp, self.root.join("room.events")).map_err(|_| ())?;
        self.rows.push(row);
        Ok(true)
    }
}

type Reply = Receiver<Result<PeerReply, PeerError>>;
struct Link {
    h: PeerHandle,
    q: Option<Reply>,
    action: Option<Reply>,
    status: Option<crate::peer_node::PeerStatus>,
    seen: bool,
    next: Instant,
}
impl Link {
    fn open(
        root: &Path,
        pin: IdentityHash,
        member: u8,
        host: bool,
        addr: SocketAddr,
    ) -> Option<Self> {
        let journal = Journal::open_single(&root.join(hex_encode(pin.as_bytes()))).ok()?;
        if journal.pin() != pin || addr.ip() != Ipv4Addr::LOCALHOST {
            return None;
        }
        let _ = member;
        let (h, _) = PeerHandle::spawn_journal(
            journal,
            if host {
                PeerRole::Server(addr)
            } else {
                PeerRole::Client(addr)
            },
            Arc::new(|_, _, _| {}),
        )
        .ok()?;
        Some(Self {
            h,
            q: None,
            action: None,
            status: None,
            seen: false,
            next: Instant::now(),
        })
    }
    fn online(&self) -> bool {
        self.status.as_ref().is_some_and(|s| s.online)
    }
    fn poll(&mut self) {
        if let Some(rx) = &self.action {
            if !matches!(rx.try_recv(), Err(TryRecvError::Empty)) {
                self.action = None;
                self.next = Instant::now() + RETRY;
            }
        }
        if let Some(rx) = &self.q {
            match rx.try_recv() {
                Ok(Ok(PeerReply::Status(s))) => {
                    self.status = Some(s);
                    self.seen = true;
                    self.q = None;
                }
                Err(TryRecvError::Empty) => {}
                _ => {
                    self.q = None;
                    self.status = None;
                }
            }
        }
        if self.q.is_none() {
            self.q = self.h.submit(PeerCommand::Status).ok();
        }
    }
    fn available(&self) -> bool {
        self.online() && self.action.is_none() && Instant::now() >= self.next
    }
    fn act(&mut self, cmd: PeerCommand) -> bool {
        self.action = self.h.submit(cmd).ok();
        self.action.is_some()
    }
}

fn encode_snapshot(part: u8, mask: u8, error: u8, rows: &[(Event, u8, u8)]) -> Vec<u8> {
    let mut out = vec![part, mask, error, rows.len() as u8];
    for (e, status, receipts) in rows {
        out.extend([
            e.seq,
            e.author,
            e.origin,
            *status,
            *receipts,
            e.text.len() as u8,
        ]);
        out.extend(e.text.as_bytes());
    }
    out
}
fn host_tick(ledger: &mut Ledger, links: &mut [Link], error: &mut u8) {
    for (i, link) in links.iter().enumerate() {
        if let Some(status) = &link.status {
            for row in &status.inbox {
                let Ok(incoming) = std::str::from_utf8(&row.text) else {
                    continue;
                };
                if ledger.admit((i + 1) as u8, row.id, incoming).is_err() {
                    *error = 2;
                }
            }
        }
    }
    for link in links {
        if !link.available() {
            continue;
        }
        let Some(status) = &link.status else {
            continue;
        };
        for row in &ledger.rows {
            let wire = row.wire();
            match status.outbox.iter().find(|old| old.text == wire.as_bytes()) {
                Some(known) if known.status == 2 => continue,
                Some(known) if known.status == 1 => {
                    link.act(PeerCommand::Retry(known.id));
                }
                None => {
                    link.act(PeerCommand::Send(wire));
                }
                _ => (),
            }
            break;
        }
    }
}
fn host_rows(ledger: &Ledger, links: &[Link]) -> Vec<(Event, u8, u8)> {
    ledger
        .rows
        .iter()
        .map(|e| {
            let wire = e.wire();
            let mut mask = 0;
            for (i, l) in links.iter().enumerate() {
                if l.status.as_ref().is_some_and(|s| {
                    s.outbox
                        .iter()
                        .any(|r| r.status == 2 && r.text == wire.as_bytes())
                }) {
                    mask |= 1 << (i + 1);
                }
            }
            (e.clone(), 2, mask)
        })
        .collect()
}
fn guest_rows(part: u8, link: &Link) -> Vec<(Event, u8, u8)> {
    let mut out = Vec::new();
    if let Some(status) = &link.status {
        for r in &status.inbox {
            if let Some(event) = std::str::from_utf8(&r.text).ok().and_then(Event::parse) {
                if !out
                    .iter()
                    .any(|(e, _, _): &(Event, u8, u8)| e.seq == event.seq)
                {
                    out.push((event, 2, 0));
                }
            }
        }
        out.sort_by_key(|(e, _, _)| e.seq);
        for r in &status.outbox {
            if !out
                .iter()
                .any(|(e, _, _)| e.author == part && e.origin == r.id)
            {
                if let Ok(text) = std::str::from_utf8(&r.text) {
                    out.push((
                        Event {
                            seq: 0,
                            author: part,
                            origin: r.id,
                            text: text.into(),
                        },
                        r.status.min(1),
                        0,
                    ));
                }
            }
        }
    }
    out
}

pub struct Room {
    tx: Option<SyncSender<String>>,
    view: Arc<Mutex<Vec<u8>>>,
}
impl Room {
    fn open(root: PathBuf, part: u8, ports: [SocketAddr; 3]) -> Option<Self> {
        let keys = config(&root, part)?;
        let mut links = Vec::new();
        for (i, pin) in keys.into_iter().enumerate() {
            let member = if part == 0 { (i + 1) as u8 } else { part };
            links.push(Link::open(
                &root,
                pin,
                member,
                part == 0,
                ports[usize::from(member - 1)],
            )?);
        }
        let mut ledger = if part == 0 {
            Some(Ledger::open(&root)?)
        } else {
            None
        };
        let (tx, rx) = mpsc::sync_channel::<String>(8);
        let view = Arc::new(Mutex::new(vec![part, 0, 0, 0]));
        let state = view.clone();
        thread::Builder::new()
            .name("axon-room".into())
            .spawn(move || {
                let mut queue = std::collections::VecDeque::new();
                let mut error = 0;
                loop {
                    for l in &mut links {
                        l.poll();
                    }
                    if queue.len() < 8 {
                        match rx.try_recv() {
                            Ok(t) => queue.push_back(t),
                            Err(TryRecvError::Disconnected) => break,
                            _ => {}
                        }
                    }
                    let (mask, rows) = if let Some(ledger) = ledger.as_mut() {
                        if let Some(text) = queue.pop_front() {
                            let origin =
                                ledger.rows.iter().filter(|e| e.author == 0).count() as u8 + 1;
                            if ledger.admit(0, origin, &text).is_err() {
                                error = 2;
                            } else {
                                error = 0;
                            }
                        }
                        host_tick(ledger, &mut links, &mut error);
                        let mask = links.iter().enumerate().fold(1, |mask, (i, l)| {
                            if l.online() {
                                mask | (1 << (i + 1))
                            } else {
                                mask
                            }
                        });
                        (mask, host_rows(ledger, &links))
                    } else {
                        let link = &mut links[0];
                        if link.available() {
                            let old = link
                                .status
                                .as_ref()
                                .and_then(|s| s.outbox.iter().find(|r| r.status == 1))
                                .map(|r| r.id);
                            if let Some(old) = old {
                                link.act(PeerCommand::Retry(old));
                            } else if let Some(text) = queue.pop_front() {
                                error = 0;
                                if link.status.as_ref().is_some_and(|s| s.outbox.len() >= MAX) {
                                    error = 2;
                                } else {
                                    link.act(PeerCommand::Send(text));
                                }
                            }
                        }
                        (
                            if link.online() {
                                1 | (1 << part)
                            } else {
                                1 << part
                            },
                            guest_rows(part, link),
                        )
                    };
                    if let Ok(mut r) = state.lock() {
                        *r = encode_snapshot(part, mask, error, &rows);
                    }
                    thread::sleep(Duration::from_millis(70));
                }
            })
            .ok()?;
        Some(Self { tx: Some(tx), view })
    }
    fn send(&self, text: String) -> i32 {
        if !valid(&text) {
            return -1;
        }
        match &self.tx {
            Some(tx) if tx.try_send(text).is_ok() => 0,
            _ => -4,
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn axon_room_open(path: *const u8, len: usize, part: u8) -> *mut Room {
    if path.is_null() || len == 0 || len > 4096 || part > 3 {
        return std::ptr::null_mut();
    }
    let Ok(p) = std::str::from_utf8(unsafe { std::slice::from_raw_parts(path, len) }) else {
        return std::ptr::null_mut();
    };
    let path = PathBuf::from(p);
    if !path.is_absolute() {
        return std::ptr::null_mut();
    }
    Room::open(path, part, [address(1), address(2), address(3)])
        .map(|r| Box::into_raw(Box::new(r)))
        .unwrap_or(std::ptr::null_mut())
}
#[no_mangle]
pub unsafe extern "C" fn axon_room_close(room: *mut Room) {
    if !room.is_null() {
        drop(unsafe { Box::from_raw(room) });
    }
}
#[no_mangle]
pub unsafe extern "C" fn axon_room_send(room: *const Room, text: *const u8, len: usize) -> i32 {
    let Some(room) = (unsafe { room.as_ref() }) else {
        return -4;
    };
    if text.is_null() || len == 0 || len > LIMIT {
        return -1;
    }
    let Ok(text) = std::str::from_utf8(unsafe { std::slice::from_raw_parts(text, len) }) else {
        return -1;
    };
    room.send(text.into())
}
#[no_mangle]
pub unsafe extern "C" fn axon_room_view(room: *const Room, out: *mut u8, cap: usize) -> i32 {
    let Some(room) = (unsafe { room.as_ref() }) else {
        return -4;
    };
    let Ok(view) = room.view.lock() else {
        return -4;
    };
    if out.is_null() || cap < view.len() {
        return -1;
    }
    unsafe { std::ptr::copy_nonoverlapping(view.as_ptr(), out, view.len()) };
    view.len() as i32
}

#[cfg(test)]
mod tests {
    use super::*;
    fn view(r: &Room) -> Vec<u8> {
        r.view.lock().unwrap().clone()
    }
    fn wait(check: impl Fn() -> bool) {
        let end = Instant::now() + Duration::from_secs(10);
        while Instant::now() < end {
            if check() {
                return;
            }
            thread::sleep(Duration::from_millis(80));
        }
        assert!(check(), "room convergence timed out");
    }
    #[test]
    fn room_frames_and_ledger_deduplicate_reopen_and_conflict() {
        let root = crate::journal::test_dir("room-ledger");
        let mut ledger = Ledger::open(&root).unwrap();
        assert_eq!(ledger.admit(2, 1, "once: •\nwith newline"), Ok(true));
        assert_eq!(ledger.admit(2, 1, "once: •\nwith newline"), Ok(false));
        assert_eq!(ledger.admit(2, 1, "conflict"), Err(()));
        assert_eq!(ledger.admit(3, 1, "different sender"), Ok(true));
        assert_eq!(Ledger::open(&root).unwrap().rows, ledger.rows);
        assert!(decode_ledger(b"AXONROOM1\n\xfftruncated").is_none());
    }
    #[test]
    fn four_real_prns_participants_converge_with_offline_rejoin_and_receipts() {
        let root = crate::journal::test_dir("room-native").join("members");
        seed(&root).unwrap();
        let temp = [0; 3].map(|_| std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap());
        let ports = temp.each_ref().map(|s| s.local_addr().unwrap());
        drop(temp);
        let build = |i: usize| Room::open(root.join(NAMES[i]), i as u8, ports).unwrap();
        let host = build(0);
        let a = build(1);
        let b = build(2);
        let c = build(3);
        wait(|| view(&host)[1] == 15);
        for (i, p) in [&host, &a, &b, &c].into_iter().enumerate() {
            assert_eq!(p.send(format!("hello from member {i}")), 0);
        }
        wait(|| {
            let v = view(&host);
            if v[3] != 4 {
                return false;
            }
            let mut i = 4;
            for _ in 0..4 {
                if v[i + 4] != 14 {
                    return false;
                }
                i += 6 + usize::from(v[i + 5]);
            }
            true
        });
        wait(|| [&a, &b, &c].iter().all(|p| view(p)[3] == 4));
        drop(c);
        wait(|| view(&host)[1] == 7);
        assert_eq!(host.send("queued while fourth away".into()), 0);
        wait(|| view(&a)[3] == 5 && view(&b)[3] == 5);
        let c = build(3);
        wait(|| view(&host)[1] == 15 && view(&c)[3] == 5);
        wait(|| {
            let v = view(&host);
            let mut i = 4;
            for _ in 0..5 {
                if v[i + 4] != 14 {
                    return false;
                }
                i += 6 + usize::from(v[i + 5]);
            }
            true
        });
        assert_eq!(view(&c)[3], 5);
        println!("room: 4 independent PRNS owners, 4 origins, offline catch-up, 5 rows × 3 guest receipts");
    }
}
