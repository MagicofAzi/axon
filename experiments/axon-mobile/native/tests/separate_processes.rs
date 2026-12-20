//! Integration tests driving separate synthetic peer OS processes over localhost TCP.

use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn bin_path() -> PathBuf {
    std::env::var_os("AXON_PEER_BIN")
        .map(PathBuf::from)
        .expect("AXON_PEER_BIN must point to axon-peer-node")
}

fn test_root(label: &str) -> PathBuf {
    let root = std::env::var_os("AXON_TEST_JOURNAL_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = root.join(format!("axon-mp-{label}-{}-{nonce}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    dir
}

fn hex_decode(hex: &str) -> Vec<u8> {
    assert!(hex.len().is_multiple_of(2), "odd hex length: {hex}");
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect()
}

fn parse_kv(tokens: &[&str]) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for token in tokens {
        if let Some((k, v)) = token.split_once('=') {
            map.insert(k.to_owned(), v.to_owned());
        }
    }
    map
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct StatusView {
    online: bool,
    outbound: String,
    inbound: String,
    inbox: usize,
    outbox: usize,
    in_rows: Vec<(u8, String)>,
    out_rows: Vec<(u8, String, String)>,
}

fn parse_status(line: &str) -> StatusView {
    let rest = line
        .strip_prefix("OK STATUS ")
        .unwrap_or_else(|| panic!("expected OK STATUS, got: {line}"));
    let tokens: Vec<&str> = rest.split_whitespace().collect();
    let kv = parse_kv(&tokens);
    let in_raw = kv["in"]
        .strip_prefix('[')
        .unwrap()
        .strip_suffix(']')
        .unwrap();
    let out_raw = kv["out"]
        .strip_prefix('[')
        .unwrap()
        .strip_suffix(']')
        .unwrap();
    let in_rows = if in_raw.is_empty() {
        Vec::new()
    } else {
        in_raw
            .split(',')
            .map(|entry| {
                let (id, hex) = entry.split_once(':').unwrap();
                (
                    id.parse().unwrap(),
                    String::from_utf8(hex_decode(hex)).unwrap(),
                )
            })
            .collect()
    };
    let out_rows = if out_raw.is_empty() {
        Vec::new()
    } else {
        out_raw
            .split(',')
            .map(|entry| {
                let mut parts = entry.splitn(3, ':');
                let id: u8 = parts.next().unwrap().parse().unwrap();
                let st = parts.next().unwrap().to_owned();
                let text = String::from_utf8(hex_decode(parts.next().unwrap())).unwrap();
                (id, st, text)
            })
            .collect()
    };
    StatusView {
        online: kv["online"] == "1",
        outbound: kv["outbound"].clone(),
        inbound: kv["inbound"].clone(),
        inbox: kv["inbox"].parse().unwrap(),
        outbox: kv["outbox"].parse().unwrap(),
        in_rows,
        out_rows,
    }
}

fn spawn_line_reader(
    reader: impl std::io::Read + Send + 'static,
) -> (mpsc::Receiver<String>, JoinHandle<()>) {
    let (tx, rx) = mpsc::channel();
    let handle = std::thread::spawn(move || {
        let mut buf = BufReader::new(reader);
        let mut line = String::new();
        while let Ok(n) = buf.read_line(&mut line) {
            if n == 0 {
                break;
            }
            let trimmed = line.trim_end_matches(&['\r', '\n'][..]).to_owned();
            if tx.send(trimmed).is_err() {
                break;
            }
            line.clear();
        }
    });
    (rx, handle)
}

struct PeerProc {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout_rx: mpsc::Receiver<String>,
    stderr_rx: mpsc::Receiver<String>,
    _out_thread: JoinHandle<()>,
    _err_thread: JoinHandle<()>,
    pid: u32,
    addr: String,
    reaped: bool,
}

impl PeerProc {
    fn spawn(journal: &Path, role: &str, addr: &str) -> Self {
        let mut child = Command::new(bin_path())
            .arg("run")
            .arg("--journal")
            .arg(journal)
            .arg("--role")
            .arg(role)
            .arg("--addr")
            .arg(addr)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take();
        let (stdout_rx, out_thread) = spawn_line_reader(child.stdout.take().unwrap());
        let (stderr_rx, err_thread) = spawn_line_reader(child.stderr.take().unwrap());

        let ready = stdout_rx
            .recv_timeout(Duration::from_secs(10))
            .unwrap_or_else(|e| {
                let mut errs = Vec::new();
                while let Ok(line) = stderr_rx.try_recv() {
                    errs.push(line);
                }
                panic!("missing READY line ({e}); stderr={errs:?}");
            });
        let rest = ready
            .strip_prefix("READY ")
            .unwrap_or_else(|| panic!("unexpected startup line: {ready}"));
        let tokens: Vec<&str> = rest.split_whitespace().collect();
        let kv = parse_kv(&tokens);
        let pid: u32 = kv["pid"].parse().unwrap();
        assert_eq!(pid, child.id());
        assert_eq!(kv["role"], role);

        Self {
            child,
            stdin,
            stdout_rx,
            stderr_rx,
            _out_thread: out_thread,
            _err_thread: err_thread,
            pid,
            addr: kv["addr"].clone(),
            reaped: false,
        }
    }

    fn cmd(&mut self, line: &str) -> String {
        let stdin = self.stdin.as_mut().expect("stdin still open");
        writeln!(stdin, "{line}").unwrap();
        stdin.flush().unwrap();
        self.stdout_rx
            .recv_timeout(Duration::from_secs(15))
            .unwrap_or_else(|e| panic!("command '{line}' timed out waiting for reply: {e}"))
    }

    fn send_line_nonblocking(&mut self, line: &str) {
        let stdin = self.stdin.as_mut().expect("stdin still open");
        writeln!(stdin, "{line}").unwrap();
        stdin.flush().unwrap();
    }

    fn read_reply(&mut self, label: &str) -> String {
        self.stdout_rx
            .recv_timeout(Duration::from_secs(15))
            .unwrap_or_else(|e| panic!("waiting for '{label}' reply failed: {e}"))
    }

    fn status(&mut self) -> StatusView {
        let reply = self.cmd("STATUS");
        parse_status(&reply)
    }

    fn wait_connected(&mut self) -> (String, String) {
        let reply = self.cmd("WAIT_CONNECTED 12000");
        let rest = reply
            .strip_prefix("OK CONNECTED ")
            .unwrap_or_else(|| panic!("expected OK CONNECTED, got: {reply}"));
        let tokens: Vec<&str> = rest.split_whitespace().collect();
        let kv = parse_kv(&tokens);
        (kv["outbound"].clone(), kv["inbound"].clone())
    }

    fn wait_disconnected(&mut self) {
        let reply = self.cmd("WAIT_DISCONNECTED 8000");
        assert_eq!(reply, "OK DISCONNECTED");
    }

    fn wait_stderr(&mut self, expected: &str) {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let mut seen = Vec::new();
        while let Some(rem) = deadline.checked_duration_since(std::time::Instant::now()) {
            match self.stderr_rx.recv_timeout(rem) {
                Ok(line) => {
                    if line == expected {
                        return;
                    }
                    seen.push(line);
                }
                Err(_) => break,
            }
        }
        panic!("missing stderr line '{expected}'; saw={seen:?}");
    }

    fn quit(mut self) {
        let reply = self.cmd("QUIT");
        assert_eq!(reply, "OK QUIT");
        drop(self.stdin.take());
        let status = self.child.wait().unwrap();
        assert!(status.success(), "clean quit failed: {status}");
        self.reaped = true;
    }

    fn sigkill(mut self) {
        drop(self.stdin.take());
        self.child.kill().unwrap();
        let status = self.child.wait().unwrap();
        assert_eq!(status.signal(), Some(9), "expected SIGKILL, got: {status}");
        self.reaped = true;
    }
}

impl Drop for PeerProc {
    fn drop(&mut self) {
        if !self.reaped {
            drop(self.stdin.take());
            let _ = self.child.kill();
            let _ = self.child.wait();
            self.reaped = true;
        }
    }
}

fn init_pair(dir_a: &Path, dir_b: &Path) {
    let output = Command::new(bin_path())
        .arg("init-pair")
        .arg(dir_a)
        .arg(dir_b)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "init-pair failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.starts_with("PAIRED a="),
        "unexpected stdout: {stdout}"
    );
}

#[test]
fn separate_processes_two_way_lost_receipt_tcp_cut_and_dedup() {
    let root = test_root("two-way");
    let dir_a = root.join("peer-a");
    let dir_b = root.join("peer-b");
    init_pair(&dir_a, &dir_b);

    let mut proc_b = PeerProc::spawn(&dir_b, "server", "127.0.0.1:0");
    let addr = proc_b.addr.clone();
    let mut proc_a = PeerProc::spawn(&dir_a, "client", &addr);
    let pid_a = proc_a.pid;
    let pid_b = proc_b.pid;
    assert_ne!(pid_a, pid_b);

    let (out_a1, _) = proc_a.wait_connected();
    let (out_b1, _) = proc_b.wait_connected();

    let a_bytes_before_lock = fs::read(dir_a.join("session.axon")).unwrap();
    let lock_probe = Command::new(bin_path())
        .arg("run")
        .arg("--journal")
        .arg(&dir_a)
        .arg("--role")
        .arg("client")
        .arg("--addr")
        .arg(&addr)
        .output()
        .unwrap();
    assert_eq!(lock_probe.status.code(), Some(6));
    assert_eq!(
        String::from_utf8_lossy(&lock_probe.stderr).trim(),
        "ERROR storage"
    );
    assert_eq!(
        fs::read(dir_a.join("session.axon")).unwrap(),
        a_bytes_before_lock
    );

    assert_eq!(
        proc_a.cmd("SEND Process A opens 👋"),
        "OK SEND id=1 status=accepted"
    );
    assert_eq!(
        proc_b.cmd("SEND Process B replies independently 🟩"),
        "OK SEND id=1 status=accepted"
    );
    let st_a = proc_a.status();
    let st_b = proc_b.status();
    assert_eq!(st_a.inbox, 1);
    assert_eq!(st_b.inbox, 1);
    assert_eq!(st_b.in_rows, vec![(1, "Process A opens 👋".to_owned())]);
    assert_eq!(
        st_a.in_rows,
        vec![(1, "Process B replies independently 🟩".to_owned())]
    );

    assert_eq!(proc_b.cmd("ARM_RECV_FAULT 2 withhold"), "OK");
    assert_eq!(
        proc_a.cmd("SEND Admitted without receipt"),
        "OK SEND id=2 status=unconfirmed"
    );
    let st_a_lost = proc_a.status();
    let st_b_lost = proc_b.status();
    assert_eq!(
        st_a_lost.out_rows[1],
        (2, "unconfirmed".into(), "Admitted without receipt".into())
    );
    assert_eq!(st_b_lost.inbox, 2);
    assert_eq!(st_b_lost.in_rows[1], (2, "Admitted without receipt".into()));

    assert_eq!(proc_a.cmd("CUT_TRANSPORT"), "OK");
    proc_a.wait_disconnected();
    proc_b.wait_disconnected();

    let (out_a2, _) = proc_a.wait_connected();
    let (out_b2, _) = proc_b.wait_connected();
    assert_ne!(out_a1, out_a2);
    assert_ne!(out_b1, out_b2);
    assert_eq!(proc_a.status().out_rows[1].1, "unconfirmed");

    assert_eq!(proc_a.cmd("RETRY 2"), "OK RETRY id=2 status=accepted");
    let st_b_dedup = proc_b.status();
    assert_eq!(st_b_dedup.inbox, 2);
    assert_eq!(proc_a.status().out_rows[1].1, "accepted");

    assert_eq!(
        proc_b.cmd("SEND B sends after reconnect"),
        "OK SEND id=2 status=accepted"
    );
    assert_eq!(proc_a.status().inbox, 2);

    proc_a.quit();
    proc_b.quit();
    println!(
        "two-way separate processes: pid_a={pid_a} pid_b={pid_b} lock_refused=6 links_a={out_a1}->{out_a2} links_b={out_b1}->{out_b2}"
    );
}

#[test]
fn separate_processes_sigkill_receiver_at_commit_boundaries_while_sender_stays_alive() {
    let root = test_root("kill-recv");
    let dir_a = root.join("peer-a");
    let dir_b = root.join("peer-b");
    init_pair(&dir_a, &dir_b);

    let mut proc_b1 = PeerProc::spawn(&dir_b, "server", "127.0.0.1:0");
    let addr = proc_b1.addr.clone();
    let mut proc_a1 = PeerProc::spawn(&dir_a, "client", &addr);
    let pid_a1 = proc_a1.pid;
    let pid_b1 = proc_b1.pid;
    assert_ne!(pid_a1, pid_b1);
    let (out_a1, _) = proc_a1.wait_connected();
    proc_b1.wait_connected();

    assert_eq!(
        proc_a1.cmd("SEND Baseline A1"),
        "OK SEND id=1 status=accepted"
    );
    assert_eq!(
        proc_b1.cmd("SEND Baseline B1"),
        "OK SEND id=1 status=accepted"
    );

    // 1. SIGKILL receiver after staging sync, before rename (sender stays alive).
    assert_eq!(proc_b1.cmd("ARM_RECV_FAULT 2 synced-before-rename"), "OK");
    let b_bytes_before = fs::read(dir_b.join("session.axon")).unwrap();
    proc_a1.send_line_nonblocking("SEND Before-rename kill target");
    proc_b1.wait_stderr("EVENT INTERRUPT synced-before-rename");
    assert!(dir_b.join("session.next").is_file());
    assert_eq!(
        fs::read(dir_b.join("session.axon")).unwrap(),
        b_bytes_before
    );
    assert!(!dir_a.join("session.next").exists());

    proc_b1.sigkill();
    assert_eq!(
        proc_a1.read_reply("SEND 2 unconfirmed"),
        "OK SEND id=2 status=unconfirmed"
    );
    proc_a1.wait_disconnected();

    let mut proc_b2 = PeerProc::spawn(&dir_b, "server", &addr);
    let pid_b2 = proc_b2.pid;
    assert_ne!(pid_b2, pid_b1);
    let (out_a2, _) = proc_a1.wait_connected();
    proc_b2.wait_connected();
    assert_ne!(out_a1, out_a2);

    assert_eq!(proc_b2.status().inbox, 1);
    assert_eq!(proc_a1.status().out_rows[1].1, "unconfirmed");
    assert_eq!(proc_a1.cmd("RETRY 2"), "OK RETRY id=2 status=accepted");
    let st_b2 = proc_b2.status();
    assert_eq!(st_b2.inbox, 2);
    assert_eq!(st_b2.in_rows[1], (2, "Before-rename kill target".into()));

    // 2. SIGKILL receiver after rename, before receipt (sender STILL same pid_a1).
    assert_eq!(proc_b2.cmd("ARM_RECV_FAULT 3 renamed-before-receipt"), "OK");
    let b_bytes_before_rename2 = fs::read(dir_b.join("session.axon")).unwrap();
    proc_a1.send_line_nonblocking("SEND After-rename kill target");
    proc_b2.wait_stderr("EVENT INTERRUPT renamed-before-receipt");
    assert!(!dir_b.join("session.next").exists());
    let b_bytes_after_rename2 = fs::read(dir_b.join("session.axon")).unwrap();
    assert_ne!(b_bytes_after_rename2, b_bytes_before_rename2);

    proc_b2.sigkill();
    assert_eq!(
        proc_a1.read_reply("SEND 3 unconfirmed"),
        "OK SEND id=3 status=unconfirmed"
    );
    proc_a1.wait_disconnected();

    let mut proc_b3 = PeerProc::spawn(&dir_b, "server", &addr);
    let pid_b3 = proc_b3.pid;
    assert_ne!(pid_b3, pid_b2);
    assert_ne!(pid_b3, pid_b1);
    let (out_a3, _) = proc_a1.wait_connected();
    proc_b3.wait_connected();
    assert_ne!(out_a2, out_a3);

    let st_b3_before_retry = proc_b3.status();
    assert_eq!(st_b3_before_retry.inbox, 3);
    assert_eq!(
        st_b3_before_retry.in_rows[2],
        (3, "After-rename kill target".into())
    );
    assert_eq!(proc_a1.status().out_rows[2].1, "unconfirmed");

    assert_eq!(proc_a1.cmd("RETRY 3"), "OK RETRY id=3 status=accepted");
    assert_eq!(proc_b3.status().inbox, 3);
    assert_eq!(proc_a1.status().out_rows[2].1, "accepted");

    assert_eq!(
        proc_b3.cmd("SEND Post-recovery B2"),
        "OK SEND id=2 status=accepted"
    );
    assert_eq!(proc_a1.status().inbox, 2);
    assert_eq!(proc_a1.pid, pid_a1);

    proc_a1.quit();
    proc_b3.quit();
    println!(
        "receiver SIGKILL recovery: sender_pid={pid_a1} receiver_pids={pid_b1}->{pid_b2}->{pid_b3} sender_links={out_a1}->{out_a2}->{out_a3}"
    );
}

#[test]
fn separate_processes_sigkill_sender_at_receipt_commit_and_cold_restart() {
    let root = test_root("kill-send");
    let dir_a = root.join("peer-a");
    let dir_b = root.join("peer-b");
    init_pair(&dir_a, &dir_b);

    let mut proc_b1 = PeerProc::spawn(&dir_b, "server", "127.0.0.1:0");
    let addr = proc_b1.addr.clone();
    let mut proc_a1 = PeerProc::spawn(&dir_a, "client", &addr);
    let pid_a1 = proc_a1.pid;
    let pid_b1 = proc_b1.pid;
    proc_a1.wait_connected();
    let (out_b1, _) = proc_b1.wait_connected();

    assert_eq!(
        proc_a1.cmd("SEND Baseline A1"),
        "OK SEND id=1 status=accepted"
    );

    // SIGKILL sender during receipt commit (synced-before-rename) while receiver stays alive.
    assert_eq!(proc_a1.cmd("ARM_SEND_FAULT 2 synced-before-rename"), "OK");
    proc_a1.send_line_nonblocking("SEND Sender killed before accepting receipt");
    proc_a1.wait_stderr("EVENT INTERRUPT sender-synced-before-rename");
    assert!(dir_a.join("session.next").is_file());
    assert!(!dir_b.join("session.next").exists());
    let st_b_while_parked = proc_b1.status();
    assert_eq!(st_b_while_parked.inbox, 2);
    assert_eq!(
        st_b_while_parked.in_rows[1],
        (2, "Sender killed before accepting receipt".into())
    );

    proc_a1.sigkill();
    proc_b1.wait_disconnected();

    let mut proc_a2 = PeerProc::spawn(&dir_a, "client", &addr);
    let pid_a2 = proc_a2.pid;
    assert_ne!(pid_a2, pid_a1);
    proc_a2.wait_connected();
    let (out_b2, _) = proc_b1.wait_connected();
    assert_ne!(out_b1, out_b2);

    let st_a2_before_retry = proc_a2.status();
    assert_eq!(st_a2_before_retry.outbox, 2);
    assert_eq!(
        st_a2_before_retry.out_rows[1],
        (
            2,
            "unconfirmed".into(),
            "Sender killed before accepting receipt".into()
        )
    );
    assert_eq!(proc_a2.cmd("RETRY 2"), "OK RETRY id=2 status=accepted");
    assert_eq!(proc_b1.status().inbox, 2);
    assert_eq!(proc_a2.status().out_rows[1].1, "accepted");

    assert_eq!(
        proc_b1.cmd("SEND B1 while alive"),
        "OK SEND id=1 status=accepted"
    );
    assert_eq!(proc_a2.status().inbox, 1);
    assert_eq!(proc_b1.pid, pid_b1);

    proc_a2.quit();
    proc_b1.quit();

    // Full cold restart of both processes on a new ephemeral port.
    let mut proc_b2 = PeerProc::spawn(&dir_b, "server", "127.0.0.1:0");
    let addr2 = proc_b2.addr.clone();
    let mut proc_a3 = PeerProc::spawn(&dir_a, "client", &addr2);
    let pid_b2 = proc_b2.pid;
    let pid_a3 = proc_a3.pid;
    assert_ne!(pid_b2, pid_b1);
    assert_ne!(pid_a3, pid_a2);
    proc_a3.wait_connected();
    proc_b2.wait_connected();

    let cold_a = proc_a3.status();
    let cold_b = proc_b2.status();
    assert_eq!(cold_a.outbox, 2);
    assert_eq!(cold_a.inbox, 1);
    assert_eq!(cold_b.inbox, 2);
    assert_eq!(cold_b.outbox, 1);

    assert_eq!(
        proc_a3.cmd("SEND Cold restart A3"),
        "OK SEND id=3 status=accepted"
    );
    assert_eq!(
        proc_b2.cmd("SEND Cold restart B2"),
        "OK SEND id=2 status=accepted"
    );
    assert_eq!(proc_b2.status().inbox, 3);
    assert_eq!(proc_a3.status().inbox, 2);

    proc_a3.quit();
    proc_b2.quit();

    // Fail-closed checks: corrupt journal, missing journal, non-loopback address.
    let corrupt_dir = root.join("corrupt");
    fs::create_dir(&corrupt_dir).unwrap();
    fs::write(corrupt_dir.join("session.axon"), b"bad-journal").unwrap();
    let corrupt_out = Command::new(bin_path())
        .arg("run")
        .arg("--journal")
        .arg(&corrupt_dir)
        .arg("--role")
        .arg("server")
        .arg("--addr")
        .arg("127.0.0.1:0")
        .output()
        .unwrap();
    assert_eq!(corrupt_out.status.code(), Some(6));
    assert_eq!(
        fs::read(corrupt_dir.join("session.axon")).unwrap(),
        b"bad-journal"
    );

    let missing_dir = root.join("missing");
    fs::create_dir(&missing_dir).unwrap();
    let missing_out = Command::new(bin_path())
        .arg("run")
        .arg("--journal")
        .arg(&missing_dir)
        .arg("--role")
        .arg("server")
        .arg("--addr")
        .arg("127.0.0.1:0")
        .output()
        .unwrap();
    assert_eq!(missing_out.status.code(), Some(6));
    assert!(!missing_dir.join("session.lock").exists());
    assert!(!missing_dir.join("session.axon").exists());

    let non_loopback = Command::new(bin_path())
        .arg("run")
        .arg("--journal")
        .arg(&dir_a)
        .arg("--role")
        .arg("client")
        .arg("--addr")
        .arg("8.8.8.8:4242")
        .output()
        .unwrap();
    assert_eq!(non_loopback.status.code(), Some(2));
    println!(
        "sender SIGKILL & cold restart: sender_pids={pid_a1}->{pid_a2}->{pid_a3} receiver_pids={pid_b1}->{pid_b2} receiver_links={out_b1}->{out_b2}"
    );
}
