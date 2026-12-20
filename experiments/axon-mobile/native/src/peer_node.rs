//! Single-peer PRNS engine; the public lab entry point is loopback-only.

use crate::journal::{status_code, CommitPoint, Journal};
use crate::peer_chat::{Admission, FRAME_LIMIT};
use crate::{management, valid_text, Failure, LIMIT};
use personal_rns::engine::{RequestResponseTimeout, SendRequestFailure};
use personal_rns::identity::{IdentityHash, Zeroizing, IDENTITY_SECRET_KEY_LEN};
use personal_rns::interfaces::{ConnectionState, InterfaceId};
use personal_rns::prelude::*;
use personal_rns::routing::links::LinkId;
use personal_rns::runtime::RequestOptions;
use personal_rns::units::{ByteLimit, DurationMillis};
use std::cell::Cell;
use std::fmt::Write as _;
use std::future::Future;
use std::io::ErrorKind;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::Path;
use std::sync::{
    atomic::{AtomicU16, Ordering},
    mpsc as blocking, Arc, Mutex,
};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::time::Instant;

const APP_NAME: &str = "axon-peer-lab";
const ASPECTS: &[&str] = &["chat"];
const CHAT_PATH: &str = "/axon/lab/peer/v1";
const READY_PATH: &str = "/axon/lab/ready/v1";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PeerError {
    Invalid,
    Deadline,
    Unconfirmed,
    Internal,
    Full,
    Storage,
}

impl From<Failure> for PeerError {
    fn from(value: Failure) -> Self {
        match value {
            Failure::Invalid => Self::Invalid,
            Failure::Deadline => Self::Deadline,
            Failure::Unconfirmed => Self::Unconfirmed,
            Failure::Internal => Self::Internal,
            Failure::Full => Self::Full,
            Failure::Storage => Self::Storage,
        }
    }
}

impl PeerError {
    pub fn label(self) -> &'static str {
        match self {
            Self::Invalid => "invalid",
            Self::Deadline => "deadline",
            Self::Unconfirmed => "unconfirmed",
            Self::Internal => "internal",
            Self::Full => "full",
            Self::Storage => "storage",
        }
    }

    pub fn exit_code(self) -> i32 {
        match self {
            Self::Storage => 6,
            Self::Invalid => 2,
            _ => 4,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PeerRole {
    Server(SocketAddr),
    Client(SocketAddr),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CommitSide {
    Receiver,
    Sender,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CommitBoundary {
    PartialWrite,
    SyncedBeforeRename,
    Renamed,
}

impl From<CommitPoint> for CommitBoundary {
    fn from(point: CommitPoint) -> Self {
        match point {
            CommitPoint::PartialWrite => Self::PartialWrite,
            CommitPoint::SyncedBeforeRename => Self::SyncedBeforeRename,
            CommitPoint::Renamed => Self::Renamed,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RecvFault {
    None = 0,
    WithholdReceipt = 1,
    SyncedBeforeRename = 2,
    RenamedBeforeReceipt = 3,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SendFault {
    None = 0,
    SyncedBeforeRename = 2,
    RenamedAfterCommit = 3,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SendOutcome {
    Accepted,
    Unconfirmed,
}

impl SendOutcome {
    pub fn label(self) -> &'static str {
        match self {
            Self::Accepted => "accepted",
            Self::Unconfirmed => "unconfirmed",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OutboxRow {
    pub id: u8,
    pub status: u8,
    pub text: Vec<u8>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InboxRow {
    pub id: u8,
    pub text: Vec<u8>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PeerStatus {
    pub online: bool,
    pub outbound_link: Option<[u8; 16]>,
    pub inbound_link: Option<[u8; 16]>,
    pub inbox: Vec<InboxRow>,
    pub outbox: Vec<OutboxRow>,
    pub timeline: Vec<(u8, u8)>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PeerCommand {
    Status,
    WaitConnected(Duration),
    WaitDisconnected(Duration),
    Send(String),
    Retry(u8),
    ArmRecvFault(u8, RecvFault),
    ArmSendFault(u8, SendFault),
    CutTransport,
    Disconnect,
    Connect,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PeerReply {
    Status(PeerStatus),
    Connected {
        outbound: [u8; 16],
        inbound: [u8; 16],
    },
    Disconnected,
    Send {
        id: u8,
        outcome: SendOutcome,
    },
    Retry {
        id: u8,
        outcome: SendOutcome,
    },
    Ack,
}

pub type CommitHook = Arc<dyn Fn(CommitSide, u8, CommitBoundary) + Send + Sync>;

pub fn parse_loopback_addr(raw: &str) -> Result<SocketAddr, PeerError> {
    let addr: SocketAddr = raw.parse().map_err(|_| PeerError::Invalid)?;
    if addr.ip() != IpAddr::V4(Ipv4Addr::LOCALHOST) {
        return Err(PeerError::Invalid);
    }
    Ok(addr)
}

pub fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

pub fn provision_pair(dir_a: &Path, dir_b: &Path) -> Result<([u8; 16], [u8; 16]), PeerError> {
    let (id_a, id_b) = Journal::provision_pair(dir_a, dir_b).map_err(PeerError::from)?;
    Ok((*id_a.as_bytes(), *id_b.as_bytes()))
}

struct PeerAppState {
    expected: IdentityHash,
    journal: Arc<Mutex<Journal>>,
    recv_fault: Arc<AtomicU16>,
    on_commit: CommitHook,
    events: mpsc::Sender<Event>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
    Announce(DestinationHash, InterfaceId),
    Identified(LinkId, IdentityHash),
    Closed(LinkId),
}

fn publish(event: PrnsEvent<'_>, state: &PeerAppState) {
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

struct ReadyEndpoint;
impl RequestEndpoint<PeerAppState> for ReadyEndpoint {
    const ENDPOINT_ID: &'static str = READY_PATH;
    const POLICY: RequestEndpointPolicy = RequestEndpointPolicy::RequireIdentified;

    async fn handle(
        mut ctx: RequestContext<'_, PeerAppState>,
        _: &impl PrnsNodeApi,
    ) -> Result<(), Decline> {
        if ctx.requester != Some(ctx.state.expected) {
            return Err(Decline::Ignore);
        }
        ctx.respond(b"ok")
    }
}

struct ChatEndpoint;
impl RequestEndpoint<PeerAppState> for ChatEndpoint {
    const ENDPOINT_ID: &'static str = CHAT_PATH;
    const POLICY: RequestEndpointPolicy = RequestEndpointPolicy::RequireIdentified;

    async fn handle(
        mut ctx: RequestContext<'_, PeerAppState>,
        _: &impl PrnsNodeApi,
    ) -> Result<(), Decline> {
        if ctx.requester != Some(ctx.state.expected) {
            return Err(Decline::Ignore);
        }
        let armed = ctx.state.recv_fault.load(Ordering::Relaxed);
        let msg_id = ctx.data.get(1).copied().unwrap_or(0);
        let fault = if msg_id != 0 && msg_id == (armed as u8) {
            (armed >> 8) as u8
        } else {
            0
        };
        let added = Cell::new(false);
        let hook = ctx.state.on_commit.clone();
        let accepted = ctx
            .state
            .journal
            .lock()
            .map_err(|_| Decline::Ignore)?
            .transact_at(
                |state| {
                    let admission = state.inbox.admit(ctx.data).map_err(|_| Failure::Invalid)?;
                    added.set(matches!(admission, Admission::Added(_)));
                    if added.get() {
                        state.timeline.push((1, msg_id));
                    }
                    Ok(admission)
                },
                |point| {
                    if added.get() && (fault == 2 || fault == 3) {
                        hook(CommitSide::Receiver, msg_id, CommitBoundary::from(point));
                    }
                    Ok(())
                },
            )
            .map_err(|_| Decline::Ignore)?;
        match accepted {
            Admission::Added(_) if fault == RecvFault::WithholdReceipt as u8 => {
                let _ = ctx.state.recv_fault.compare_exchange(
                    armed,
                    0,
                    Ordering::Relaxed,
                    Ordering::Relaxed,
                );
                Err(Decline::Ignore)
            }
            Admission::Added(receipt) | Admission::Duplicate(receipt) => ctx.respond(receipt),
        }
    }
}

fn make_node(
    key: Zeroizing<[u8; IDENTITY_SECRET_KEY_LEN]>,
    expected: IdentityHash,
    journal: Arc<Mutex<Journal>>,
    recv_fault: Arc<AtomicU16>,
    on_commit: CommitHook,
) -> Result<
    (
        impl Future<Output = ()>,
        PrnsNodeHandle,
        DestinationHash,
        mpsc::Receiver<Event>,
    ),
    PeerError,
> {
    let destination = PreConfiguredDestination::Single {
        identity: key,
        app_name: APP_NAME,
        aspects: ASPECTS,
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
        .map_err(|_| PeerError::Internal)?;
    let (events, observed) = mpsc::channel(128);
    let node = PrnsNode::new(PrnsNodeRecipe {
        transport_identity: None,
        remote_control: management().map_err(PeerError::from)?,
        pre_configured_destinations: [destination],
        app_state: PeerAppState {
            expected,
            journal,
            recv_fault,
            on_commit,
            events,
        },
        storage: GrowableHeap,
        request_endpoints: request_endpoints![ChatEndpoint, ReadyEndpoint],
        on_event: publish,
        interfaces: ManuallyAttached,
        persistence: NoPersistence,
    });
    let handle = node.handle();
    Ok((
        async move {
            let _ = node.run().await;
        },
        handle,
        hash,
        observed,
    ))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum WaitKind {
    Connected,
    Disconnected,
}

struct PendingWait {
    kind: WaitKind,
    until: Instant,
    reply: blocking::SyncSender<Result<PeerReply, PeerError>>,
}

enum WorkerRole {
    Ip(PeerRole),
    Bluetooth(crate::ble::BleInterface),
}

enum RoleState {
    Bluetooth(AttachedInterface),
    Server {
        retired_peers: Vec<InterfaceId>,
    },
    Client {
        target: SocketAddr,
        client: Option<AttachedInterface>,
        retired_client: Option<InterfaceId>,
        generation: u32,
        next_dial: Instant,
    },
}

struct PeerRuntime {
    node: PrnsNodeHandle,
    local_identity: IdentityHash,
    local_destination: DestinationHash,
    remote_identity: IdentityHash,
    remote_destination: DestinationHash,
    journal: Arc<Mutex<Journal>>,
    recv_fault: Arc<AtomicU16>,
    send_fault: Arc<AtomicU16>,
    on_commit: CommitHook,
    events: mpsc::Receiver<Event>,
    role: RoleState,
    desired_online: bool,
    active_interface: Option<InterfaceId>,
    was_online: bool,
    heard_remote_on: Option<InterfaceId>,
    outbound_link: Option<LinkId>,
    inbound_link: Option<LinkId>,
    needs_recheck: bool,
    last_announce: Option<Instant>,
    next_link_attempt: Instant,
    waits: Vec<PendingWait>,
}

impl PeerRuntime {
    fn reset_link_state(&mut self) {
        if let Some(link) = self.outbound_link.take() {
            self.node.close_link(link);
        }
        self.inbound_link = None;
        self.heard_remote_on = None;
        self.needs_recheck = false;
        self.last_announce = None;
    }

    fn client_reconnect_policy() -> ReconnectPolicy {
        ReconnectPolicy::new(
            Duration::from_millis(200),
            Duration::from_millis(500),
            Duration::from_secs(10),
        )
        .expect("valid reconnect policy")
    }

    fn sync_interface(&mut self) {
        let interfaces = self.node.interfaces();
        match &mut self.role {
            RoleState::Bluetooth(attached) => {
                if self.desired_online {
                    self.active_interface = Some(attached.id());
                    self.was_online = true;
                } else {
                    self.active_interface = None;
                    self.was_online = false;
                    self.reset_link_state();
                }
            }
            RoleState::Client {
                target,
                client,
                retired_client,
                generation,
                next_dial,
            } => {
                if let Some(old_id) = *retired_client {
                    if !interfaces.iter().any(|i| i.id == old_id) {
                        *retired_client = None;
                    }
                }
                if !self.desired_online {
                    if let Some(attached) = client.take() {
                        *retired_client = Some(attached.id());
                        attached.teardown();
                    }
                    self.active_interface = None;
                    self.was_online = false;
                    self.reset_link_state();
                    return;
                }
                if client.is_none() && retired_client.is_none() && Instant::now() >= *next_dial {
                    *generation = generation.saturating_add(1);
                    let mut tag = [0u8; 8];
                    tag[..4].copy_from_slice(&std::process::id().to_be_bytes());
                    tag[4..].copy_from_slice(&generation.to_be_bytes());
                    let id = InterfaceId::from_channel_tag(InterfaceKind::TcpClient, &tag);
                    let attached = self.node.attach(TcpClientInterface::new_with_id(
                        id,
                        target.to_string(),
                        BitrateBps::guess(1_000_000),
                        Self::client_reconnect_policy(),
                    ));
                    self.active_interface = Some(attached.id());
                    *client = Some(attached);
                    self.was_online = false;
                }
                let online = client.as_ref().is_some_and(|c| {
                    interfaces
                        .iter()
                        .any(|i| i.id == c.id() && i.connection.is_online())
                });
                if self.was_online && !online {
                    self.was_online = false;
                    self.reset_link_state();
                } else if !self.was_online && online {
                    self.was_online = true;
                    self.last_announce = None;
                }
            }
            RoleState::Server { retired_peers } => {
                retired_peers.retain(|id| {
                    interfaces
                        .iter()
                        .any(|i| i.id == *id && i.connection == ConnectionState::Connected)
                });
                let current_connected = self.active_interface.is_some_and(|active| {
                    interfaces
                        .iter()
                        .any(|i| i.id == active && i.connection == ConnectionState::Connected)
                });
                let fresh_peer = interfaces
                    .iter()
                    .find(|i| {
                        i.id.kind() == Some(InterfaceKind::TcpServerPeer)
                            && i.connection == ConnectionState::Connected
                            && Some(i.id) != self.active_interface
                            && !retired_peers.contains(&i.id)
                    })
                    .map(|i| i.id);

                if !self.desired_online {
                    if let Some(old) = self.active_interface.take() {
                        if current_connected && !retired_peers.contains(&old) {
                            retired_peers.push(old);
                        }
                    }
                    self.was_online = false;
                    self.reset_link_state();
                    return;
                }

                if let Some(new_peer) = fresh_peer {
                    if let Some(old) = self.active_interface.replace(new_peer) {
                        if current_connected && !retired_peers.contains(&old) {
                            if retired_peers.len() >= 64 {
                                retired_peers.remove(0);
                            }
                            retired_peers.push(old);
                        }
                    }
                    self.was_online = true;
                    self.reset_link_state();
                } else if !current_connected && self.active_interface.is_some() {
                    self.active_interface = None;
                    self.was_online = false;
                    self.reset_link_state();
                } else if self.active_interface.is_none() {
                    self.was_online = false;
                }
            }
        }
    }

    fn drain_events(&mut self) {
        while let Ok(event) = self.events.try_recv() {
            match event {
                Event::Announce(dest, source) => {
                    if dest == self.remote_destination
                        && self.was_online
                        && Some(source) == self.active_interface
                    {
                        self.heard_remote_on = Some(source);
                    }
                }
                Event::Identified(link, identity) => {
                    if identity == self.remote_identity && self.was_online {
                        if self.inbound_link.is_some_and(|old| old != link)
                            && self.outbound_link.is_some()
                        {
                            self.needs_recheck = true;
                        }
                        self.inbound_link = Some(link);
                    }
                }
                Event::Closed(link) => {
                    if self.outbound_link == Some(link) {
                        self.outbound_link = None;
                    }
                    if self.inbound_link == Some(link) {
                        self.inbound_link = None;
                    }
                }
            }
        }
    }

    fn medium_ms(&self, ordinary: u64, bluetooth: u64) -> u64 {
        if matches!(self.role, RoleState::Bluetooth(_)) {
            bluetooth
        } else {
            ordinary
        }
    }

    async fn probe_ready(&self, link: LinkId) -> bool {
        matches!(
            tokio::time::timeout(
                Duration::from_millis(self.medium_ms(300, 3300)),
                self.node.request_with_options(
                    link,
                    RequestEndpointId::of(READY_PATH),
                    b"?",
                    RequestOptions {
                        response_timeout: RequestResponseTimeout::Exact(DurationMillis(self.medium_ms(250, 3000))),
                        maximum_response_bytes: ByteLimit::Maximum(2),
                    },
                ),
            )
            .await,
            Ok(Ok((bytes, _))) if bytes.as_slice() == b"ok"
        )
    }

    async fn establish_outbound(&mut self) {
        let Ok(Ok(link)) = tokio::time::timeout(
            Duration::from_millis(self.medium_ms(800, 6500)),
            self.node.establish_link(self.remote_destination),
        )
        .await
        else {
            self.next_link_attempt = Instant::now() + Duration::from_millis(150);
            return;
        };
        let Ok(Ok(())) = tokio::time::timeout(
            Duration::from_millis(self.medium_ms(500, 3500)),
            self.node.identify(link, self.local_identity),
        )
        .await
        else {
            self.node.close_link(link);
            self.next_link_attempt = Instant::now() + Duration::from_millis(150);
            return;
        };
        for attempt in 0..5 {
            if self.probe_ready(link).await {
                self.outbound_link = Some(link);
                return;
            }
            if attempt < 4 {
                tokio::time::sleep(Duration::from_millis(40)).await;
            }
        }
        self.node.close_link(link);
        self.next_link_attempt = Instant::now() + Duration::from_millis(150);
    }

    async fn maintain(&mut self) {
        self.sync_interface();
        self.drain_events();

        if self.needs_recheck {
            self.needs_recheck = false;
            if let Some(link) = self.outbound_link {
                if !self.probe_ready(link).await {
                    self.node.close_link(link);
                    self.outbound_link = None;
                }
            }
        }

        if self.desired_online
            && self.was_online
            && self.active_interface.is_some()
            && (self.outbound_link.is_none() || self.inbound_link.is_none())
        {
            let should_announce = self
                .last_announce
                .is_none_or(|t| t.elapsed() >= Duration::from_millis(self.medium_ms(200, 1300)));
            if should_announce {
                let _ = self.node.issue(PrnsCommand::AnnounceNow(AnnounceNow {
                    destination: self.local_destination,
                    target: AnnounceTarget::AllInterfaces,
                    app_data: AnnounceAppData::Registered,
                }));
                self.last_announce = Some(Instant::now());
            }
        }

        if self.desired_online
            && self.was_online
            && self.active_interface.is_some()
            && self.heard_remote_on == self.active_interface
            && self.outbound_link.is_none()
            && Instant::now() >= self.next_link_attempt
        {
            self.establish_outbound().await;
            self.drain_events();
        }
    }

    fn is_fully_connected(&self) -> Option<([u8; 16], [u8; 16])> {
        if self.was_online && self.active_interface.is_some() {
            if let (Some(out_link), Some(in_link)) = (self.outbound_link, self.inbound_link) {
                return Some((*out_link.as_bytes(), *in_link.as_bytes()));
            }
        }
        None
    }

    fn is_disconnected(&self) -> bool {
        !self.was_online && self.outbound_link.is_none() && self.inbound_link.is_none()
    }

    fn resolve_waits(&mut self) {
        let now = Instant::now();
        let connected = self.is_fully_connected();
        let disconnected = self.is_disconnected();
        let mut idx = 0;
        while idx < self.waits.len() {
            let outcome = match self.waits[idx].kind {
                WaitKind::Connected => connected
                    .map(|(outbound, inbound)| Ok(PeerReply::Connected { outbound, inbound })),
                WaitKind::Disconnected => {
                    if disconnected {
                        Some(Ok(PeerReply::Disconnected))
                    } else {
                        None
                    }
                }
            };
            let result = if let Some(res) = outcome {
                Some(res)
            } else if now >= self.waits[idx].until {
                Some(Err(PeerError::Deadline))
            } else {
                None
            };
            if let Some(res) = result {
                let wait = self.waits.swap_remove(idx);
                let _ = wait.reply.send(res);
            } else {
                idx += 1;
            }
        }
    }

    fn status(&self) -> Result<PeerStatus, PeerError> {
        let journal = self.journal.lock().map_err(|_| PeerError::Storage)?;
        journal_status(
            &journal,
            self.is_fully_connected().is_some(),
            self.outbound_link.map(|id| *id.as_bytes()),
            self.inbound_link.map(|id| *id.as_bytes()),
        )
    }

    async fn send(&mut self, text: &str) -> Result<(u8, SendOutcome), PeerError> {
        if !valid_text(text.as_bytes()) {
            return Err(PeerError::Invalid);
        }
        let link = self
            .outbound_link
            .filter(|_| self.is_fully_connected().is_some())
            .ok_or(PeerError::Unconfirmed)?;
        let (id, frame) = self
            .journal
            .lock()
            .map_err(|_| PeerError::Storage)?
            .transact(|state| {
                let (id, frame) = state.outbox.queue(text).map_err(|err| {
                    if err == crate::peer_chat::Error::Full {
                        Failure::Full
                    } else {
                        Failure::Invalid
                    }
                })?;
                state.order.push(id);
                state.timeline.push((0, id));
                Ok((id, frame))
            })
            .map_err(PeerError::from)?;
        let outcome = self.deliver(link, id, frame).await?;
        Ok((id, outcome))
    }

    async fn retry(&mut self, id: u8) -> Result<(u8, SendOutcome), PeerError> {
        let link = self
            .outbound_link
            .filter(|_| self.is_fully_connected().is_some())
            .ok_or(PeerError::Unconfirmed)?;
        let frame = self
            .journal
            .lock()
            .map_err(|_| PeerError::Storage)?
            .transact(|state| state.outbox.retry(id).map_err(|_| Failure::Invalid))
            .map_err(PeerError::from)?;
        let outcome = self.deliver(link, id, frame).await?;
        Ok((id, outcome))
    }

    async fn deliver(
        &mut self,
        link: LinkId,
        id: u8,
        frame: Vec<u8>,
    ) -> Result<SendOutcome, PeerError> {
        let response = tokio::time::timeout(
            Duration::from_millis(self.medium_ms(1400, 9500)),
            self.node.request_with_options(
                link,
                RequestEndpointId::of(CHAT_PATH),
                &frame,
                RequestOptions {
                    response_timeout: RequestResponseTimeout::Exact(DurationMillis(
                        self.medium_ms(750, 8500),
                    )),
                    maximum_response_bytes: ByteLimit::Maximum(2),
                },
            ),
        )
        .await;

        let link_failed = matches!(
            response,
            Ok(Err(SendError::NodeStopped | SendError::PayloadTooLarge))
        ) || matches!(
            response,
            Ok(Err(SendError::Failed(failure))) if failure != SendRequestFailure::Timeout
        );
        if link_failed {
            self.node.close_link(link);
            if self.outbound_link == Some(link) {
                self.outbound_link = None;
            }
        }

        let receipt_bytes = match response {
            Ok(Ok((bytes, _))) => Some(bytes),
            _ => None,
        };
        let armed = self.send_fault.load(Ordering::Relaxed);
        let armed_fault = if id != 0 && id == (armed as u8) {
            (armed >> 8) as u8
        } else {
            0
        };
        let hook = self.on_commit.clone();
        let outcome = self
            .journal
            .lock()
            .map_err(|_| PeerError::Storage)?
            .transact_at(
                |state| {
                    if let Some(ref bytes) = receipt_bytes {
                        if state.outbox.accept(id, bytes).is_ok() {
                            return Ok(SendOutcome::Accepted);
                        }
                    }
                    state.outbox.unconfirmed(id);
                    Ok(SendOutcome::Unconfirmed)
                },
                |point| {
                    if receipt_bytes.is_some() && (armed_fault == 2 || armed_fault == 3) {
                        hook(CommitSide::Sender, id, CommitBoundary::from(point));
                    }
                    Ok(())
                },
            )
            .map_err(PeerError::from)?;
        Ok(outcome)
    }

    fn cut_transport(&mut self) -> Result<(), PeerError> {
        match &mut self.role {
            RoleState::Client {
                client,
                retired_client,
                next_dial,
                ..
            } => {
                if !self.desired_online {
                    return Err(PeerError::Unconfirmed);
                }
                let Some(attached) = client.take() else {
                    return Err(PeerError::Unconfirmed);
                };
                *retired_client = Some(attached.id());
                attached.teardown();
                *next_dial = Instant::now() + Duration::from_millis(250);
                self.active_interface = None;
                self.was_online = false;
                self.reset_link_state();
                Ok(())
            }
            RoleState::Server { .. } | RoleState::Bluetooth(_) => Err(PeerError::Invalid),
        }
    }
}

pub struct PeerStarted {
    pub pid: u32,
    pub bound_addr: SocketAddr,
    pub local_identity: [u8; 16],
    pub remote_identity: [u8; 16],
}

pub(crate) fn journal_status(
    journal: &Journal,
    online: bool,
    outbound_link: Option<[u8; 16]>,
    inbound_link: Option<[u8; 16]>,
) -> Result<PeerStatus, PeerError> {
    let mut outbox = Vec::with_capacity(journal.state.order.len());
    for (index, _) in journal.state.order.iter().enumerate() {
        let id = (index + 1) as u8;
        let text = journal
            .state
            .outbox
            .text(id)
            .ok_or(PeerError::Internal)?
            .to_vec();
        let status = status_code(journal.state.outbox.status(id).ok_or(PeerError::Internal)?);
        outbox.push(OutboxRow { id, status, text });
    }
    let inbox = journal
        .state
        .inbox
        .entries()
        .map(|(id, text)| InboxRow {
            id,
            text: text.to_vec(),
        })
        .collect();
    Ok(PeerStatus {
        online,
        outbound_link,
        inbound_link,
        inbox,
        outbox,
        timeline: journal.state.timeline.clone(),
    })
}

type Request = (
    PeerCommand,
    blocking::SyncSender<Result<PeerReply, PeerError>>,
);

pub struct PeerHandle {
    requests: Option<mpsc::Sender<Request>>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl PeerHandle {
    pub fn spawn(
        journal_dir: &Path,
        role: PeerRole,
        on_commit: CommitHook,
    ) -> Result<(Self, PeerStarted), PeerError> {
        match role {
            PeerRole::Server(addr) => {
                if addr.ip() != IpAddr::V4(Ipv4Addr::LOCALHOST) {
                    return Err(PeerError::Invalid);
                }
            }
            PeerRole::Client(addr) => {
                if addr.ip() != IpAddr::V4(Ipv4Addr::LOCALHOST) || addr.port() == 0 {
                    return Err(PeerError::Invalid);
                }
            }
        }
        let journal = Journal::open_single(journal_dir).map_err(PeerError::from)?;
        Self::spawn_journal(journal, role, on_commit)
    }

    pub(crate) fn spawn_journal(
        journal: Journal,
        role: PeerRole,
        on_commit: CommitHook,
    ) -> Result<(Self, PeerStarted), PeerError> {
        Self::spawn_worker(journal, WorkerRole::Ip(role), on_commit)
    }

    pub(crate) fn spawn_bluetooth(
        journal: Journal,
        interface: crate::ble::BleInterface,
    ) -> Result<Self, PeerError> {
        Self::spawn_worker(
            journal,
            WorkerRole::Bluetooth(interface),
            Arc::new(|_, _, _| {}),
        )
        .map(|(peer, _)| peer)
    }

    fn spawn_worker(
        mut journal: Journal,
        role: WorkerRole,
        on_commit: CommitHook,
    ) -> Result<(Self, PeerStarted), PeerError> {
        journal.state.ensure_timeline();
        let key = journal.key();
        let local_identity = journal.identity_hash();
        let remote_identity = journal.pin();
        let name_hash = personal_rns::routing::announce::expand_name(APP_NAME, ASPECTS)
            .map_err(|_| PeerError::Internal)?;
        let remote_destination =
            personal_rns::routing::announce::derive_destination_hash(&remote_identity, &name_hash);

        let (tx, rx) = mpsc::channel(16);
        let (init_tx, init_rx) = blocking::sync_channel::<Result<PeerStarted, PeerError>>(1);
        let journal_arc = Arc::new(Mutex::new(journal));

        let worker = std::thread::Builder::new()
            .name("axon-peer-node".into())
            .stack_size(16 * 1024 * 1024)
            .spawn(move || {
                let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    let _ = init_tx.send(Err(PeerError::Internal));
                    return;
                };
                runtime.block_on(run_worker(
                    rx,
                    init_tx,
                    journal_arc,
                    key,
                    local_identity,
                    remote_identity,
                    remote_destination,
                    role,
                    on_commit,
                ));
            })
            .map_err(|_| PeerError::Internal)?;

        let started = init_rx
            .recv_timeout(Duration::from_secs(10))
            .map_err(|_| PeerError::Internal)??;
        Ok((
            Self {
                requests: Some(tx),
                worker: Some(worker),
            },
            started,
        ))
    }

    pub(crate) fn submit(
        &self,
        command: PeerCommand,
    ) -> Result<blocking::Receiver<Result<PeerReply, PeerError>>, PeerError> {
        let (tx, rx) = blocking::sync_channel(1);
        self.requests
            .as_ref()
            .ok_or(PeerError::Internal)?
            .try_send((command, tx))
            .map_err(|_| PeerError::Internal)?;
        Ok(rx)
    }

    pub fn call(&self, command: PeerCommand, timeout: Duration) -> Result<PeerReply, PeerError> {
        self.submit(command)?
            .recv_timeout(timeout)
            .map_err(|err| match err {
                blocking::RecvTimeoutError::Timeout => PeerError::Deadline,
                blocking::RecvTimeoutError::Disconnected => PeerError::Internal,
            })?
    }

    pub fn shutdown(mut self) {
        drop(self.requests.take());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Drop for PeerHandle {
    fn drop(&mut self) {
        drop(self.requests.take());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

async fn bind_peer_server(addr: SocketAddr) -> Result<TcpServer, PeerError> {
    for attempt in 0..20 {
        match TcpServer::bind(addr).await {
            Ok(server) => return Ok(server),
            Err(err) if err.kind() == ErrorKind::AddrInUse && attempt < 19 => {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            Err(_) => return Err(PeerError::Internal),
        }
    }
    Err(PeerError::Internal)
}

#[allow(clippy::too_many_arguments)]
async fn run_worker(
    mut requests: mpsc::Receiver<Request>,
    init_tx: blocking::SyncSender<Result<PeerStarted, PeerError>>,
    journal: Arc<Mutex<Journal>>,
    key: Zeroizing<[u8; IDENTITY_SECRET_KEY_LEN]>,
    local_identity: IdentityHash,
    remote_identity: IdentityHash,
    remote_destination: DestinationHash,
    role: WorkerRole,
    on_commit: CommitHook,
) {
    let recv_fault = Arc::new(AtomicU16::new(0));
    let send_fault = Arc::new(AtomicU16::new(0));
    let (node_fut, node, local_destination, events) = match make_node(
        key,
        remote_identity,
        journal.clone(),
        recv_fault.clone(),
        on_commit.clone(),
    ) {
        Ok(parts) => parts,
        Err(err) => {
            let _ = init_tx.send(Err(err));
            return;
        }
    };

    let (server_supervisor, bound_addr, role_state) = match role {
        WorkerRole::Bluetooth(interface) => (
            None,
            SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)),
            RoleState::Bluetooth(node.add_interface(interface)),
        ),
        WorkerRole::Ip(PeerRole::Server(addr)) => match bind_peer_server(addr).await {
            Ok(server) => match server.local_addr() {
                Ok(bound) => {
                    let sup = node.supervise(server);
                    (
                        Some(sup),
                        bound,
                        RoleState::Server {
                            retired_peers: Vec::new(),
                        },
                    )
                }
                Err(_) => {
                    let _ = init_tx.send(Err(PeerError::Internal));
                    return;
                }
            },
            Err(err) => {
                let _ = init_tx.send(Err(err));
                return;
            }
        },
        WorkerRole::Ip(PeerRole::Client(target)) => (
            None,
            target,
            RoleState::Client {
                target,
                client: None,
                retired_client: None,
                generation: 0,
                next_dial: Instant::now(),
            },
        ),
    };

    let _ = init_tx.send(Ok(PeerStarted {
        pid: std::process::id(),
        bound_addr,
        local_identity: *local_identity.as_bytes(),
        remote_identity: *remote_identity.as_bytes(),
    }));

    let mut runtime = PeerRuntime {
        node,
        local_identity,
        local_destination,
        remote_identity,
        remote_destination,
        journal,
        recv_fault,
        send_fault,
        on_commit,
        events,
        role: role_state,
        desired_online: true,
        active_interface: None,
        was_online: false,
        heard_remote_on: None,
        outbound_link: None,
        inbound_link: None,
        needs_recheck: false,
        last_announce: None,
        next_link_attempt: Instant::now(),
        waits: Vec::new(),
    };

    let commands = async {
        let mut timer = tokio::time::interval(Duration::from_millis(40));
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            let request = tokio::select! {
                request = requests.recv() => request,
                _ = timer.tick() => {
                    runtime.maintain().await;
                    runtime.resolve_waits();
                    continue;
                }
            };
            let Some((command, response)) = request else {
                break;
            };
            match command {
                PeerCommand::WaitConnected(dur) => {
                    runtime.waits.push(PendingWait {
                        kind: WaitKind::Connected,
                        until: Instant::now() + dur.min(Duration::from_secs(60)),
                        reply: response,
                    });
                    runtime.resolve_waits();
                }
                PeerCommand::WaitDisconnected(dur) => {
                    runtime.waits.push(PendingWait {
                        kind: WaitKind::Disconnected,
                        until: Instant::now() + dur.min(Duration::from_secs(60)),
                        reply: response,
                    });
                    runtime.resolve_waits();
                }
                PeerCommand::Status => {
                    let _ = response.send(runtime.status().map(PeerReply::Status));
                }
                PeerCommand::Send(text) => {
                    let res = runtime
                        .send(&text)
                        .await
                        .map(|(id, outcome)| PeerReply::Send { id, outcome });
                    let _ = response.send(res);
                }
                PeerCommand::Retry(id) => {
                    let res = runtime
                        .retry(id)
                        .await
                        .map(|(id, outcome)| PeerReply::Retry { id, outcome });
                    let _ = response.send(res);
                }
                PeerCommand::ArmRecvFault(id, fault) => {
                    if id == 0 || id > 32 {
                        let _ = response.send(Err(PeerError::Invalid));
                    } else {
                        runtime.recv_fault.store(
                            (u16::from(fault as u8) << 8) | u16::from(id),
                            Ordering::Relaxed,
                        );
                        let _ = response.send(Ok(PeerReply::Ack));
                    }
                }
                PeerCommand::ArmSendFault(id, fault) => {
                    if id == 0 || id > 32 {
                        let _ = response.send(Err(PeerError::Invalid));
                    } else {
                        runtime.send_fault.store(
                            (u16::from(fault as u8) << 8) | u16::from(id),
                            Ordering::Relaxed,
                        );
                        let _ = response.send(Ok(PeerReply::Ack));
                    }
                }
                PeerCommand::CutTransport => {
                    let _ = response.send(runtime.cut_transport().map(|()| PeerReply::Ack));
                }
                PeerCommand::Disconnect => {
                    runtime.desired_online = false;
                    runtime.sync_interface();
                    runtime.resolve_waits();
                    let _ = response.send(Ok(PeerReply::Ack));
                }
                PeerCommand::Connect => {
                    runtime.desired_online = true;
                    if let RoleState::Client { next_dial, .. } = &mut runtime.role {
                        *next_dial = Instant::now();
                    }
                    runtime.sync_interface();
                    runtime.resolve_waits();
                    let _ = response.send(Ok(PeerReply::Ack));
                }
            }
        }
        runtime.desired_online = false;
        runtime.sync_interface();
        if let Some(sup) = server_supervisor {
            sup.teardown();
        }
    };

    tokio::select! {
        _ = commands => {}
        _ = node_fut => {}
    }
}

pub fn valid_message_len(bytes: &[u8]) -> bool {
    bytes.len() <= LIMIT && valid_text(bytes)
}
