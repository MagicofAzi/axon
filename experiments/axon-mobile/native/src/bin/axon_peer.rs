use axon_mobile_lab::peer_node::{
    hex_encode, parse_loopback_addr, provision_pair, CommitBoundary, CommitSide, PeerCommand,
    PeerError, PeerHandle, PeerReply, PeerRole, RecvFault, SendFault,
};
use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicU8, Ordering},
    Arc,
};
use std::time::Duration;

fn usage() -> ! {
    eprintln!("usage: axon-peer-node init-pair <dir-a> <dir-b> | run --journal <dir> --role <server|client> --addr <127.0.0.1:port>");
    std::process::exit(2);
}

fn format_status(status: &axon_mobile_lab::peer_node::PeerStatus) -> String {
    let out_link = status
        .outbound_link
        .map(|b| hex_encode(&b))
        .unwrap_or_else(|| "none".into());
    let in_link = status
        .inbound_link
        .map(|b| hex_encode(&b))
        .unwrap_or_else(|| "none".into());
    let in_rows: Vec<String> = status
        .inbox
        .iter()
        .map(|r| format!("{}:{}", r.id, hex_encode(&r.text)))
        .collect();
    let out_rows: Vec<String> = status
        .outbox
        .iter()
        .map(|r| {
            let label = match r.status {
                2 => "accepted",
                1 => "unconfirmed",
                _ => "pending",
            };
            format!("{}:{}:{}", r.id, label, hex_encode(&r.text))
        })
        .collect();
    format!(
        "OK STATUS online={} outbound={} inbound={} inbox={} outbox={} in=[{}] out=[{}]",
        u8::from(status.online),
        out_link,
        in_link,
        status.inbox.len(),
        status.outbox.len(),
        in_rows.join(","),
        out_rows.join(",")
    )
}

fn parse_command(line: &str) -> Result<Option<(PeerCommand, Duration)>, PeerError> {
    if line == "QUIT" {
        return Ok(None);
    }
    if line == "STATUS" {
        return Ok(Some((PeerCommand::Status, Duration::from_secs(10))));
    }
    if line == "CUT_TRANSPORT" {
        return Ok(Some((PeerCommand::CutTransport, Duration::from_secs(10))));
    }
    if line == "DISCONNECT" {
        return Ok(Some((PeerCommand::Disconnect, Duration::from_secs(10))));
    }
    if line == "CONNECT" {
        return Ok(Some((PeerCommand::Connect, Duration::from_secs(10))));
    }
    if let Some(rest) = line.strip_prefix("WAIT_CONNECTED ") {
        let ms: u64 = rest.trim().parse().map_err(|_| PeerError::Invalid)?;
        let capped = Duration::from_millis(ms.min(60_000));
        return Ok(Some((
            PeerCommand::WaitConnected(capped),
            capped + Duration::from_secs(2),
        )));
    }
    if let Some(rest) = line.strip_prefix("WAIT_DISCONNECTED ") {
        let ms: u64 = rest.trim().parse().map_err(|_| PeerError::Invalid)?;
        let capped = Duration::from_millis(ms.min(60_000));
        return Ok(Some((
            PeerCommand::WaitDisconnected(capped),
            capped + Duration::from_secs(2),
        )));
    }
    if let Some(text) = line.strip_prefix("SEND ") {
        return Ok(Some((
            PeerCommand::Send(text.to_owned()),
            Duration::from_secs(10),
        )));
    }
    if let Some(rest) = line.strip_prefix("RETRY ") {
        let id: u8 = rest.trim().parse().map_err(|_| PeerError::Invalid)?;
        return Ok(Some((PeerCommand::Retry(id), Duration::from_secs(10))));
    }
    if let Some(rest) = line.strip_prefix("ARM_RECV_FAULT ") {
        let mut parts = rest.split_whitespace();
        let id: u8 = parts
            .next()
            .ok_or(PeerError::Invalid)?
            .parse()
            .map_err(|_| PeerError::Invalid)?;
        let mode = match parts.next() {
            Some("none") => RecvFault::None,
            Some("withhold") => RecvFault::WithholdReceipt,
            Some("synced-before-rename") => RecvFault::SyncedBeforeRename,
            Some("renamed-before-receipt") => RecvFault::RenamedBeforeReceipt,
            _ => return Err(PeerError::Invalid),
        };
        if parts.next().is_some() {
            return Err(PeerError::Invalid);
        }
        return Ok(Some((
            PeerCommand::ArmRecvFault(id, mode),
            Duration::from_secs(10),
        )));
    }
    if let Some(rest) = line.strip_prefix("ARM_SEND_FAULT ") {
        let mut parts = rest.split_whitespace();
        let id: u8 = parts
            .next()
            .ok_or(PeerError::Invalid)?
            .parse()
            .map_err(|_| PeerError::Invalid)?;
        let mode = match parts.next() {
            Some("none") => SendFault::None,
            Some("synced-before-rename") => SendFault::SyncedBeforeRename,
            Some("renamed-after-commit") => SendFault::RenamedAfterCommit,
            _ => return Err(PeerError::Invalid),
        };
        if parts.next().is_some() {
            return Err(PeerError::Invalid);
        }
        return Ok(Some((
            PeerCommand::ArmSendFault(id, mode),
            Duration::from_secs(10),
        )));
    }
    Err(PeerError::Invalid)
}

fn run_command(args: &[String]) -> i32 {
    if args.is_empty() {
        usage();
    }
    match args[0].as_str() {
        "init-pair" => {
            if args.len() != 3 {
                usage();
            }
            let dir_a = PathBuf::from(&args[1]);
            let dir_b = PathBuf::from(&args[2]);
            match provision_pair(&dir_a, &dir_b) {
                Ok((id_a, id_b)) => {
                    println!("PAIRED a={} b={}", hex_encode(&id_a), hex_encode(&id_b));
                    let _ = io::stdout().flush();
                    0
                }
                Err(err) => {
                    eprintln!("ERROR {}", err.label());
                    err.exit_code()
                }
            }
        }
        "run" => {
            let mut journal: Option<PathBuf> = None;
            let mut role_str: Option<String> = None;
            let mut addr_str: Option<String> = None;
            let mut idx = 1;
            while idx < args.len() {
                match args[idx].as_str() {
                    "--journal" => {
                        idx += 1;
                        journal = args.get(idx).map(PathBuf::from);
                    }
                    "--role" => {
                        idx += 1;
                        role_str = args.get(idx).cloned();
                    }
                    "--addr" => {
                        idx += 1;
                        addr_str = args.get(idx).cloned();
                    }
                    _ => usage(),
                }
                idx += 1;
            }
            let (Some(journal_dir), Some(role_name), Some(raw_addr)) =
                (journal, role_str, addr_str)
            else {
                usage();
            };
            let Ok(addr) = parse_loopback_addr(&raw_addr) else {
                eprintln!("ERROR invalid");
                return 2;
            };
            let role = match role_name.as_str() {
                "server" => PeerRole::Server(addr),
                "client" => {
                    if addr.port() == 0 {
                        eprintln!("ERROR invalid");
                        return 2;
                    }
                    PeerRole::Client(addr)
                }
                _ => usage(),
            };

            let recv_park = Arc::new(AtomicU8::new(0));
            let send_park = Arc::new(AtomicU8::new(0));
            let recv_park_hook = recv_park.clone();
            let send_park_hook = send_park.clone();

            let hook = Arc::new(move |side: CommitSide, _id: u8, boundary: CommitBoundary| {
                let marker = match (side, boundary) {
                    (CommitSide::Receiver, CommitBoundary::SyncedBeforeRename)
                        if recv_park_hook.load(Ordering::Relaxed)
                            == RecvFault::SyncedBeforeRename as u8 =>
                    {
                        "synced-before-rename"
                    }
                    (CommitSide::Receiver, CommitBoundary::Renamed)
                        if recv_park_hook.load(Ordering::Relaxed)
                            == RecvFault::RenamedBeforeReceipt as u8 =>
                    {
                        "renamed-before-receipt"
                    }
                    (CommitSide::Sender, CommitBoundary::SyncedBeforeRename)
                        if send_park_hook.load(Ordering::Relaxed)
                            == SendFault::SyncedBeforeRename as u8 =>
                    {
                        "sender-synced-before-rename"
                    }
                    (CommitSide::Sender, CommitBoundary::Renamed)
                        if send_park_hook.load(Ordering::Relaxed)
                            == SendFault::RenamedAfterCommit as u8 =>
                    {
                        "sender-renamed-after-commit"
                    }
                    _ => return,
                };
                eprintln!("EVENT INTERRUPT {marker}");
                let _ = io::stderr().flush();
                loop {
                    std::thread::park();
                }
            });

            let (handle, started) = match PeerHandle::spawn(&journal_dir, role, hook) {
                Ok(pair) => pair,
                Err(err) => {
                    eprintln!("ERROR {}", err.label());
                    return err.exit_code();
                }
            };

            println!(
                "READY pid={} role={} addr={} id={} pin={}",
                started.pid,
                role_name,
                started.bound_addr,
                hex_encode(&started.local_identity),
                hex_encode(&started.remote_identity),
            );
            let _ = io::stdout().flush();

            let stdin = io::stdin();
            let mut raw = String::new();
            let mut locked = stdin.lock();
            loop {
                raw.clear();
                match locked.read_line(&mut raw) {
                    Ok(0) => break,
                    Ok(_) => {
                        let line = raw.trim_end_matches(&['\r', '\n'][..]);
                        let parsed = match parse_command(line) {
                            Ok(Some(pair)) => pair,
                            Ok(None) => {
                                println!("OK QUIT");
                                let _ = io::stdout().flush();
                                break;
                            }
                            Err(err) => {
                                println!("ERR {}", err.label());
                                let _ = io::stdout().flush();
                                continue;
                            }
                        };
                        match &parsed.0 {
                            PeerCommand::ArmRecvFault(_, mode) => {
                                recv_park.store(*mode as u8, Ordering::Relaxed);
                            }
                            PeerCommand::ArmSendFault(_, mode) => {
                                send_park.store(*mode as u8, Ordering::Relaxed);
                            }
                            _ => {}
                        }
                        match handle.call(parsed.0, parsed.1) {
                            Ok(PeerReply::Status(st)) => println!("{}", format_status(&st)),
                            Ok(PeerReply::Connected { outbound, inbound }) => {
                                println!(
                                    "OK CONNECTED outbound={} inbound={}",
                                    hex_encode(&outbound),
                                    hex_encode(&inbound)
                                );
                            }
                            Ok(PeerReply::Disconnected) => println!("OK DISCONNECTED"),
                            Ok(PeerReply::Send { id, outcome }) => {
                                println!("OK SEND id={id} status={}", outcome.label());
                            }
                            Ok(PeerReply::Retry { id, outcome }) => {
                                println!("OK RETRY id={id} status={}", outcome.label());
                            }
                            Ok(PeerReply::Ack) => println!("OK"),
                            Err(err) => println!("ERR {}", err.label()),
                        }
                        let _ = io::stdout().flush();
                    }
                    Err(_) => break,
                }
            }
            handle.shutdown();
            0
        }
        _ => usage(),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(run_command(&args));
}
