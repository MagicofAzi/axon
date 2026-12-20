//! Long-lived localhost-only synthetic peers with an optional local journal.

use super::*;
use crate::journal::{status_code, CommitPoint, Journal, SNAPSHOT_CAP};
use peer_chat::{Admission, FRAME_LIMIT};
use personal_rns::engine::RequestResponseTimeout;
use personal_rns::interfaces::{ConnectionState, InterfaceId};
use personal_rns::routing::links::LinkId;
use personal_rns::runtime::RequestOptions;
use personal_rns::units::DurationMillis;
use std::future::Future;
use std::net::SocketAddr;
use std::path::Path;
use tokio::time::Instant;

use std::sync::{
    atomic::{AtomicU16, Ordering},
    mpsc as blocking, Arc,
};

const CHAT_PATH: &str = "/axon/lab/peer/v1";

struct PeerInbox {
    expected: IdentityHash,
    journal: Arc<Mutex<Journal>>,
    fault: Arc<AtomicU16>,
    events: mpsc::Sender<Event>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
    Announce(DestinationHash, InterfaceId),
    Identified(LinkId, IdentityHash),
    Closed(LinkId),
}

fn publish(event: PrnsEvent<'_>, state: &PeerInbox) {
    let observed = match event {
        PrnsEvent::Diagnostic(Diagnostic::AnnounceHeard {
            destination,
            source_interface,
            ..
        }) => Event::Announce(destination, source_interface),
        PrnsEvent::Diagnostic(Diagnostic::PeerIdentified { link_id, identity }) => {
            Event::Identified(link_id, identity)
        }
        PrnsEvent::Diagnostic(Diagnostic::LinkClosed { link_id, .. }) => Event::Closed(link_id),
        _ => return,
    };
    let _ = state.events.try_send(observed);
}

struct ChatEndpoint;
impl RequestEndpoint<PeerInbox> for ChatEndpoint {
    const ENDPOINT_ID: &'static str = CHAT_PATH;
    const POLICY: RequestEndpointPolicy = RequestEndpointPolicy::RequireIdentified;

    async fn handle(
        mut ctx: RequestContext<'_, PeerInbox>,
        _: &impl PrnsNodeApi,
    ) -> Result<(), Decline> {
        if ctx.requester != Some(ctx.state.expected) {
            return Err(Decline::Ignore);
        }
        let armed = ctx.state.fault.load(Ordering::Relaxed);
        let fault = if ctx.data.get(1).copied() == Some(armed as u8) {
            (armed >> 8) as u8
        } else {
            0
        };
        let added = Cell::new(false);
        // No sender journal access here: pin, frame and this inbox decide admission.
        let accepted = ctx
            .state
            .journal
            .lock()
            .map_err(|_| Decline::Ignore)?
            .transact_at(
                |state| {
                    let admission = state.inbox.admit(ctx.data).map_err(map_chat)?;
                    added.set(matches!(admission, Admission::Added(_)));
                    Ok(admission)
                },
                |point| {
                    if added.get() {
                        interrupt_fixture(fault, point);
                    }
                    Ok(())
                },
            )
            .map_err(|_| Decline::Ignore)?;
        match accepted {
            Admission::Added(_) if fault == 1 => Err(Decline::Ignore),
            Admission::Added(receipt) | Admission::Duplicate(receipt) => ctx.respond(receipt),
        }
    }
}

// Compiled only into the disposable simulator build. The controller kills the
// process at the marker; returning would falsely simulate a rollback after rename.
#[cfg(feature = "sim-interrupt")]
fn interrupt_fixture(fault: u8, point: CommitPoint) {
    let marker = match (fault, point) {
        (2, CommitPoint::SyncedBeforeRename) => "synced-before-rename",
        (3, CommitPoint::Renamed) => "renamed-before-receipt",
        _ => return,
    };
    eprintln!("AXON_PEER_INTERRUPT {marker}");
    loop {
        std::thread::park();
    }
}

#[cfg(not(feature = "sim-interrupt"))]
fn interrupt_fixture(_: u8, _: CommitPoint) {}

struct Side {
    node: PrnsNodeHandle,
    identity: IdentityHash,
    destination: DestinationHash,
    events: mpsc::Receiver<Event>,
    fault: Arc<AtomicU16>,
    journal: Arc<Mutex<Journal>>,
}

async fn discover(remote: &Side, local: &mut Side, interface: InterfaceId) -> Result<(), Failure> {
    while local.events.try_recv().is_ok() {}
    loop {
        remote
            .node
            .issue(PrnsCommand::AnnounceNow(AnnounceNow {
                destination: remote.destination,
                target: AnnounceTarget::AllInterfaces,
                app_data: AnnounceAppData::Registered,
            }))
            .ok_or(Failure::Unconfirmed)?;
        match tokio::time::timeout(Duration::from_millis(80), local.events.recv()).await {
            Ok(Some(Event::Announce(hash, source)))
                if hash == remote.destination && source == interface =>
            {
                return Ok(())
            }
            Ok(None) => return Err(Failure::Unconfirmed),
            _ => {}
        }
    }
}

async fn establish(local: &Side, remote: &mut Side) -> Result<LinkId, Failure> {
    let link = local
        .node
        .establish_link(remote.destination)
        .await
        .map_err(|_| Failure::Unconfirmed)?;
    local
        .node
        .identify(link, local.identity)
        .await
        .map_err(|_| Failure::Unconfirmed)?;
    loop {
        if remote.events.recv().await.ok_or(Failure::Unconfirmed)?
            == Event::Identified(link, local.identity)
        {
            return Ok(link);
        }
    }
}

fn make_side(
    key: Zeroizing<[u8; IDENTITY_SECRET_KEY_LEN]>,
    identity: IdentityHash,
    expected: IdentityHash,
    journal: Arc<Mutex<Journal>>,
) -> Result<(impl Future<Output = ()>, Side), Failure> {
    let destination = PreConfiguredDestination::Single {
        identity: key,
        app_name: "axon-peer-lab",
        aspects: &["chat"],
        announce_app_data: b"",
        proof: ProofStrategy::ProveAll,
        link_requests: LinkRequestPolicy::AcceptAll,
        ratchet: RatchetPolicy::NoRatchets,
        resource_strategy: ResourceStrategy::AcceptNone,
        maximum_request_bytes: ByteLimit::Maximum(FRAME_LIMIT as u64),
        request_endpoints: ServeMyRequestEndpoints::Yes,
    };
    let hash = destination
        .destination_hash()
        .map_err(|_| Failure::Internal)?;
    let (events, observed) = mpsc::channel(32);
    let fault = Arc::new(AtomicU16::new(0));
    let node = PrnsNode::new(PrnsNodeRecipe {
        transport_identity: None,
        remote_control: management()?,
        pre_configured_destinations: [destination],
        app_state: PeerInbox {
            expected,
            journal: journal.clone(),
            events,
            fault: fault.clone(),
        },
        storage: GrowableHeap,
        request_endpoints: request_endpoints![ChatEndpoint],
        on_event: publish,
        interfaces: ManuallyAttached,
        persistence: NoPersistence,
    });
    let side = Side {
        node: node.handle(),
        identity,
        destination: hash,
        events: observed,
        fault,
        journal,
    };
    Ok((
        async move {
            let _ = node.run().await;
        },
        side,
    ))
}

struct Pair {
    sides: [Side; 2],
    address: SocketAddr,
    generation: u32,
    client: Option<AttachedInterface>,
    links: Option<[LinkId; 2]>,
    retired: Option<(InterfaceId, Option<InterfaceId>)>,
    server_peer: Option<InterfaceId>,
    next_order: u8,
    desired_online: bool,
    next_dial: Instant,
    backoff: Duration,
}

impl Pair {
    async fn maintain(&mut self) {
        if !self.desired_online {
            return;
        }
        if let Some(links) = self.links {
            let closed = self
                .sides
                .iter_mut()
                .zip(links)
                .fold(false, |closed, (side, link)| {
                    let mut matched = false;
                    while let Ok(event) = side.events.try_recv() {
                        matched |= event == Event::Closed(link);
                    }
                    closed || matched
                });
            let client_online = self.client.as_ref().is_some_and(|c| {
                self.sides[0]
                    .node
                    .interfaces()
                    .iter()
                    .any(|i| i.id == c.id() && i.connection.is_online())
            });
            let peer_online = self.sides[1]
                .node
                .interfaces()
                .iter()
                .any(|i| Some(i.id) == self.server_peer && i.connection.is_online());
            if !closed && client_online && peer_online {
                return;
            }
            let _ = self.disconnect().await;
            self.next_dial = Instant::now() + self.backoff;
        }
        if Instant::now() >= self.next_dial {
            let _ = self.dial().await;
        }
    }

    async fn dial(&mut self) -> Result<(), Failure> {
        let result = self.connect().await;
        if result.is_ok() {
            self.backoff = Duration::from_millis(250);
        } else {
            self.next_dial = Instant::now() + self.backoff;
            self.backoff = (self.backoff * 2).min(Duration::from_secs(2));
        }
        result
    }

    async fn connect(&mut self) -> Result<(), Failure> {
        if self.links.is_some() {
            return Ok(());
        }
        let result = tokio::time::timeout(Duration::from_secs(3), self.attach()).await;
        match result {
            Ok(Ok(())) => Ok(()),
            other => {
                let _ = self.disconnect().await;
                other.unwrap_or(Err(Failure::Deadline))
            }
        }
    }

    async fn wait_retired(&mut self) {
        if let Some((old_client, old_peer)) = self.retired {
            while self.sides[0]
                .node
                .interfaces()
                .iter()
                .any(|i| i.id == old_client)
                || self.sides[1].node.interfaces().iter().any(|i| {
                    (Some(i.id) == old_peer
                        || (old_peer.is_none()
                            && i.id.kind() == Some(InterfaceKind::TcpServerPeer)))
                        && i.connection.is_online()
                })
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            self.retired = None;
        }
    }

    async fn attach(&mut self) -> Result<(), Failure> {
        self.wait_retired().await;
        self.generation = self.generation.checked_add(1).ok_or(Failure::Internal)?;
        let id =
            InterfaceId::from_channel_tag(InterfaceKind::TcpClient, &self.generation.to_be_bytes());
        let [a, b] = &mut self.sides;
        self.client = Some(a.node.attach(TcpClientInterface::new_with_id(
            id,
            self.address.to_string(),
            BitrateBps::guess(1_000_000),
            ReconnectPolicy::STANDARD,
        )));
        let server_peer = loop {
            if let Some(peer) = b.node.interfaces().iter().find(|i| {
                i.id.kind() == Some(InterfaceKind::TcpServerPeer)
                    && i.connection == ConnectionState::Connected
            }) {
                break peer.id;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        self.server_peer = Some(server_peer);
        discover(a, b, server_peer).await?;
        discover(b, a, id).await?;
        let outbound_a = establish(a, b).await?;
        let outbound_b = establish(b, a).await?;
        self.links = Some([outbound_a, outbound_b]);
        Ok(())
    }

    async fn disconnect(&mut self) -> Result<(), Failure> {
        if let Some(links) = self.links.take() {
            for (side, link) in self.sides.iter().zip(links) {
                side.node.close_link(link);
            }
        }
        if let Some(client) = self.client.take() {
            let client_id = client.id();
            self.retired = Some((client_id, self.server_peer.take()));
            client.teardown();
        }
        tokio::time::timeout(Duration::from_millis(800), self.wait_retired())
            .await
            .map_err(|_| Failure::Deadline)
    }

    async fn send(&mut self, side: usize, text: &str, fault: u8) -> Result<u8, Failure> {
        let link = self.links.ok_or(Failure::Unconfirmed)?[side];
        let (id, frame) = self.sides[side]
            .journal
            .lock()
            .map_err(|_| Failure::Storage)?
            .transact(|state| {
                let (id, frame) = state.outbox.queue(text).map_err(map_chat)?;
                state.order.push(self.next_order);
                Ok((id, frame))
            })?;
        self.next_order += 1;
        self.deliver(side, link, id, frame, fault).await?;
        Ok(id)
    }

    async fn retry(&mut self, side: usize, id: u8) -> Result<u8, Failure> {
        let link = self.links.ok_or(Failure::Unconfirmed)?[side];
        let frame = self.sides[side]
            .journal
            .lock()
            .map_err(|_| Failure::Storage)?
            .transact(|state| state.outbox.retry(id).map_err(map_chat))?;
        self.deliver(side, link, id, frame, 0).await?;
        Ok(id)
    }

    async fn deliver(
        &mut self,
        side: usize,
        link: LinkId,
        id: u8,
        frame: Vec<u8>,
        fault: u8,
    ) -> Result<(), Failure> {
        self.sides[1 - side]
            .fault
            .store((u16::from(fault) << 8) | u16::from(id), Ordering::Relaxed);
        let response = tokio::time::timeout(
            Duration::from_millis(1250),
            self.sides[side].node.request_with_options(
                link,
                RequestEndpointId::of(CHAT_PATH),
                &frame,
                RequestOptions {
                    response_timeout: RequestResponseTimeout::Exact(DurationMillis(550)),
                    maximum_response_bytes: ByteLimit::Maximum(2),
                },
            ),
        )
        .await;
        self.sides[1 - side].fault.store(0, Ordering::Relaxed);
        self.sides[side].journal.lock().map_err(|_| Failure::Storage)?.transact(|state| {
            if !matches!(response, Ok(Ok((ref bytes,_))) if state.outbox.accept(id,bytes).is_ok()) {
                state.outbox.unconfirmed(id);
            }
            Ok(())
        })
    }

    fn snapshot(&self) -> Result<Vec<u8>, Failure> {
        // The UI intentionally observes both peers; the endpoint observes only itself.
        let a = self.sides[0].journal.lock().map_err(|_| Failure::Storage)?;
        let b = self.sides[1].journal.lock().map_err(|_| Failure::Storage)?;
        let states = [&a.state, &b.state];
        let mut rows: Vec<_> = states
            .iter()
            .enumerate()
            .flat_map(|(side, state)| {
                state
                    .order
                    .iter()
                    .enumerate()
                    .map(move |(index, order)| (*order, side, (index + 1) as u8))
            })
            .collect();
        rows.sort_unstable();
        let mut data = vec![
            u8::from(self.links.is_some()),
            a.state.inbox.count() as u8,
            b.state.inbox.count() as u8,
        ];
        for (_, side, id) in rows {
            let outbox = &states[side].outbox;
            let text = outbox.text(id).ok_or(Failure::Internal)?;
            let code = status_code(outbox.status(id).ok_or(Failure::Internal)?);
            data.extend([
                side as u8,
                id,
                code,
                u8::from(states[1 - side].inbox.text(id) == Some(text)),
                text.len() as u8,
            ]);
            data.extend_from_slice(text);
        }
        Ok(data)
    }
}

fn map_chat(error: peer_chat::Error) -> Failure {
    if error == peer_chat::Error::Full {
        Failure::Full
    } else {
        Failure::Invalid
    }
}

enum Command {
    Connect,
    Disconnect,
    Send(usize, String, u8),
    Retry(usize, u8),
    Snapshot,
    CutLocalTransport,
}

enum Reply {
    Code(i32),
    Packet(Vec<u8>),
}
type Request = (Command, blocking::SyncSender<Result<Reply, Failure>>);

async fn run(mut requests: mpsc::Receiver<Request>, journals: [Journal; 2]) -> Result<(), Failure> {
    let [first, second] = journals;
    let next_order = (first.state.order.len() + second.state.order.len() + 1) as u8;
    let a_key = first.key();
    let b_key = second.key();
    let a_id = InMemoryNodeIdentity::from_secret_key_bytes(&a_key).identity_hash();
    let b_id = InMemoryNodeIdentity::from_secret_key_bytes(&b_key).identity_hash();
    let pin_a = first.pin();
    let pin_b = second.pin();
    let (a, alice) = make_side(a_key, a_id, pin_a, Arc::new(Mutex::new(first)))?;
    let (b, bob) = make_side(b_key, b_id, pin_b, Arc::new(Mutex::new(second)))?;
    let server = TcpServer::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .map_err(|_| Failure::Internal)?;
    let address = server.local_addr().map_err(|_| Failure::Internal)?;
    let server = bob.node.supervise(server);
    let mut pair = Pair {
        sides: [alice, bob],
        address,
        generation: 0,
        client: None,
        links: None,
        retired: None,
        server_peer: None,
        next_order,
        desired_online: false,
        next_dial: Instant::now(),
        backoff: Duration::from_millis(250),
    };
    let commands = async {
        let mut timer = tokio::time::interval(Duration::from_millis(120));
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            let request = tokio::select! {
                request = requests.recv() => request,
                _ = timer.tick() => { pair.maintain().await; continue; }
            };
            let Some((command, response)) = request else {
                break;
            };
            let result = match command {
                Command::Connect => {
                    pair.desired_online = true;
                    pair.dial().await.map(|()| Reply::Code(0))
                }
                Command::Disconnect => {
                    pair.desired_online = false;
                    pair.disconnect().await.map(|()| Reply::Code(0))
                }
                Command::Send(side, text, fault) => pair
                    .send(side, &text, fault)
                    .await
                    .map(|id| Reply::Code(i32::from(id))),
                Command::Retry(side, id) => pair
                    .retry(side, id)
                    .await
                    .map(|id| Reply::Code(i32::from(id))),
                Command::Snapshot => pair.snapshot().map(Reply::Packet),
                Command::CutLocalTransport => {
                    // Fixture-only: detach just the client; leave current link IDs and online intent.
                    // The next monitor tick must discover the failure and remove stale state itself.
                    match pair.client.take() {
                        Some(client) if pair.desired_online => {
                            pair.retired = Some((client.id(), pair.server_peer.take()));
                            client.teardown();
                            Ok(Reply::Code(0))
                        }
                        _ => Err(Failure::Unconfirmed),
                    }
                }
            };
            let _ = response.send(result);
        }
        let _ = pair.disconnect().await;
        server.teardown();
        Ok(())
    };
    tokio::select! {
        result = commands => result,
        _ = a => Err(Failure::Unconfirmed),
        _ = b => Err(Failure::Unconfirmed),
    }
}

/// Managed by exactly one wrapper. Serialize calls and don't free an in-flight handle.
pub struct Session {
    requests: Option<mpsc::Sender<Request>>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl Session {
    fn open() -> Result<Self, Failure> {
        Self::open_at(None)
    }

    fn open_at(path: Option<&Path>) -> Result<Self, Failure> {
        let journals = Journal::open_pair(path)?;
        let (tx, rx) = mpsc::channel(1);
        let worker = std::thread::Builder::new()
            .name("axon-loopback".into())
            .stack_size(16 * 1024 * 1024)
            .spawn(move || {
                if let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    let _ = runtime.block_on(run(rx, journals));
                }
            })
            .map_err(|_| Failure::Internal)?;
        Ok(Self {
            requests: Some(tx),
            worker: Some(worker),
        })
    }

    fn call(&self, command: Command) -> Result<Reply, Failure> {
        let (tx, rx) = blocking::sync_channel(1);
        self.requests
            .as_ref()
            .ok_or(Failure::Internal)?
            .try_send((command, tx))
            .map_err(|_| Failure::Internal)?;
        rx.recv_timeout(Duration::from_secs(6))
            .map_err(|error| match error {
                blocking::RecvTimeoutError::Timeout => Failure::Deadline,
                blocking::RecvTimeoutError::Disconnected => Failure::Internal,
            })?
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        drop(self.requests.take());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[no_mangle]
pub extern "C" fn axon_session_open() -> *mut Session {
    Session::open()
        .map(|s| Box::into_raw(Box::new(s)))
        .unwrap_or(std::ptr::null_mut())
}

/// # Safety
/// The directory path bytes must be readable for `len` bytes. The caller owns
/// the existing app-private directory and must not concurrently edit its files.
#[no_mangle]
pub unsafe extern "C" fn axon_session_open_local(path: *const u8, len: usize) -> *mut Session {
    if path.is_null() || !(1..=4096).contains(&len) {
        return std::ptr::null_mut();
    }
    let bytes = unsafe { std::slice::from_raw_parts(path, len) };
    let Ok(path) = std::str::from_utf8(bytes) else {
        return std::ptr::null_mut();
    };
    Session::open_at(Some(Path::new(path)))
        .map(|s| Box::into_raw(Box::new(s)))
        .unwrap_or(std::ptr::null_mut())
}

/// # Safety
/// The pointer must be null or a live, uniquely owned handle from `axon_session_open`.
#[no_mangle]
pub unsafe extern "C" fn axon_session_close(session: *mut Session) {
    if !session.is_null() {
        unsafe {
            drop(Box::from_raw(session));
        }
    }
}

/// # Safety
/// The handle must be live for the call. A send requires a readable input range.
/// Serialize calls through a wrapper and never call concurrently with close.
#[no_mangle]
pub unsafe extern "C" fn axon_session_command(
    session: *const Session,
    op: u8,
    side: u8,
    arg: u8,
    text: *const u8,
    len: usize,
) -> i32 {
    let Some(session) = (unsafe { session.as_ref() }) else {
        return Failure::Invalid as i32;
    };
    let command = match op {
        1 => Command::Connect,
        2 => Command::Disconnect,
        3 if side <= 1
            && (arg <= 1 || (cfg!(feature = "sim-interrupt") && (2..=3).contains(&arg)))
            && !text.is_null()
            && (1..=LIMIT).contains(&len) =>
        {
            let bytes = unsafe { std::slice::from_raw_parts(text, len) };
            if !valid_text(bytes) {
                return Failure::Invalid as i32;
            }
            let Ok(text) = std::str::from_utf8(bytes) else {
                return Failure::Invalid as i32;
            };
            Command::Send(side as usize, text.to_owned(), arg)
        }
        4 if side <= 1 && arg > 0 => Command::Retry(side as usize, arg),
        5 => Command::CutLocalTransport,
        _ => return Failure::Invalid as i32,
    };
    match session.call(command) {
        Ok(Reply::Code(code)) => code,
        Ok(_) => Failure::Internal as i32,
        Err(error) => error as i32,
    }
}

/// # Safety
/// The handle must be live and `out` must be writable for `cap` bytes; serialize calls.
#[no_mangle]
pub unsafe extern "C" fn axon_session_snapshot(
    session: *const Session,
    out: *mut u8,
    cap: usize,
) -> i32 {
    let Some(session) = (unsafe { session.as_ref() }) else {
        return Failure::Invalid as i32;
    };
    if out.is_null() || cap < SNAPSHOT_CAP {
        return Failure::Invalid as i32;
    }
    match session.call(Command::Snapshot) {
        Ok(Reply::Packet(bytes)) if bytes.len() <= SNAPSHOT_CAP => {
            unsafe {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len());
            }
            bytes.len() as i32
        }
        Ok(_) => Failure::Internal as i32,
        Err(error) => error as i32,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command(session: &Session, cmd: Command) -> Result<i32, Failure> {
        session.call(cmd).map(|r| match r {
            Reply::Code(code) => code,
            _ => panic!("command response"),
        })
    }
    fn snapshot(session: &Session) -> Vec<u8> {
        match session.call(Command::Snapshot).unwrap() {
            Reply::Packet(bytes) => bytes,
            _ => panic!("snapshot response"),
        }
    }

    #[test]
    fn owned_session_retains_two_inboxes_across_pause_retry_and_reconnect_but_not_close() {
        let session = Session::open().unwrap();
        assert_eq!(snapshot(&session), [0, 0, 0]);
        assert_eq!(command(&session, Command::Connect), Ok(0));
        assert_eq!(command(&session, Command::Connect), Ok(0));
        assert_eq!(command(&session, Command::Send(0, "a".into(), 0)), Ok(1));
        assert_eq!(command(&session, Command::Send(1, "b".into(), 0)), Ok(1));
        assert_eq!(
            command(&session, Command::Retry(1, 1)),
            Err(Failure::Invalid)
        );
        assert_eq!(command(&session, Command::Send(0, "c".into(), 1)), Ok(2));
        let mut expected = vec![
            1, 1, 2, 0, 1, 2, 1, 1, b'a', 1, 1, 2, 1, 1, b'b', 0, 2, 1, 1, 1, b'c',
        ];
        assert_eq!(snapshot(&session), expected);
        assert_eq!(command(&session, Command::Disconnect), Ok(0));
        assert_eq!(command(&session, Command::Disconnect), Ok(0));
        assert_eq!(
            command(&session, Command::Send(1, "paused".into(), 0)),
            Err(Failure::Unconfirmed)
        );
        assert_eq!(
            command(&session, Command::Retry(0, 2)),
            Err(Failure::Unconfirmed)
        );
        expected[0] = 0;
        assert_eq!(snapshot(&session), expected);
        assert_eq!(command(&session, Command::Connect), Ok(0));
        assert_eq!(command(&session, Command::Retry(0, 2)), Ok(2));
        expected[0] = 1;
        expected[17] = 2;
        assert_eq!(snapshot(&session), expected);
        assert_eq!(command(&session, Command::Send(1, "d".into(), 0)), Ok(2));
        expected[1] = 2;
        expected.extend([1, 2, 2, 1, 1, b'd']);
        assert_eq!(snapshot(&session), expected);
        drop(session);
        let fresh = Session::open().unwrap();
        assert_eq!(snapshot(&fresh), [0, 0, 0]);
        assert_eq!(command(&fresh, Command::Connect), Ok(0));
        assert_eq!(snapshot(&fresh), [1, 0, 0]);
        println!("live session: two directions, admitted without receipt, paused send refused, retried same ID with unchanged inbox count, reverse link restored, fresh owner empty");
    }
    #[test]
    fn automatic_redial_then_restart_and_retry_preserves_both_synthetic_inboxes() {
        let path = crate::journal::test_dir("restart");
        let session = Session::open_at(Some(&path)).unwrap();
        assert_eq!(command(&session, Command::Connect), Ok(0));
        assert_eq!(command(&session, Command::Send(0, "a".into(), 0)), Ok(1));
        assert_eq!(command(&session, Command::Send(1, "b".into(), 0)), Ok(1));
        assert_eq!(command(&session, Command::Send(0, "c".into(), 1)), Ok(2));
        let before = vec![
            1, 1, 2, 0, 1, 2, 1, 1, b'a', 1, 1, 2, 1, 1, b'b', 0, 2, 1, 1, 1, b'c',
        ];
        assert_eq!(snapshot(&session), before);
        assert_eq!(command(&session, Command::CutLocalTransport), Ok(0));
        let start = std::time::Instant::now();
        let mut saw_down = false;
        loop {
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "automatic reconnect deadline"
            );
            let view = snapshot(&session);
            if saw_down && view[0] == 1 {
                assert_eq!(view, before);
                break;
            }
            saw_down |= view[0] == 0;
            std::thread::sleep(Duration::from_millis(25));
        }
        println!(
            "unexpected TCP loss detected; transport recovered without a connect or retry command"
        );
        drop(session);
        let session = Session::open_at(Some(&path)).unwrap();
        let mut expected = before;
        expected[0] = 0;
        assert_eq!(snapshot(&session), expected);
        assert_eq!(command(&session, Command::Connect), Ok(0));
        assert_eq!(command(&session, Command::Retry(0, 2)), Ok(2));
        expected[0] = 1;
        expected[17] = 2;
        assert_eq!(snapshot(&session), expected);
        assert_eq!(command(&session, Command::Send(1, "d".into(), 0)), Ok(2));
        expected[1] = 2;
        expected.extend([1, 2, 2, 1, 1, b'd']);
        assert_eq!(snapshot(&session), expected);
        println!("reopened on-disk journal restored an unconfirmed ID and both inboxes; retry acknowledged with no second admission");
    }
}
