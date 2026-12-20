//! Integration fixture; the app's one-shot native entry point is deliberately unchanged.

use super::*;
use peer_chat::{Admission, Inbox, Outbox, Status, FRAME_LIMIT};
use personal_rns::engine::{RequestResponseTimeout, SendRequestFailure};
use personal_rns::interfaces::{ConnectionState, InterfaceId};
use personal_rns::routing::links::LinkId;
use personal_rns::runtime::RequestOptions;
use personal_rns::units::DurationMillis;
use std::sync::Arc;

const CHAT_PATH: &str = "/axon/lab/peer/v1";
const LOST_RECEIPT_ID: u8 = 2;

struct PeerInbox {
    expected: IdentityHash,
    accepted: Arc<Mutex<Inbox>>,
    withhold_on_first_admission: Option<u8>,
    events: mpsc::Sender<Event>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
    Announce(DestinationHash, InterfaceId),
    Identified(LinkId, IdentityHash),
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
        let accepted = ctx
            .state
            .accepted
            .lock()
            .map_err(|_| Decline::Ignore)?
            .admit(ctx.data)
            .map_err(|_| Decline::Ignore)?;
        match accepted {
            Admission::Added(receipt)
                if ctx.state.withhold_on_first_admission == Some(receipt[1]) =>
            {
                Err(Decline::Ignore)
            }
            Admission::Added(receipt) | Admission::Duplicate(receipt) => ctx.respond(receipt),
        }
    }
}

struct Side {
    node: PrnsNodeHandle,
    identity: IdentityHash,
    destination: DestinationHash,
    events: mpsc::Receiver<Event>,
    inbox: Arc<Mutex<Inbox>>,
    outbox: Outbox,
}

async fn discover(remote: &Side, local: &mut Side, interface: InterfaceId) {
    while local.events.try_recv().is_ok() {}
    loop {
        assert!(remote
            .node
            .issue(PrnsCommand::AnnounceNow(AnnounceNow {
                destination: remote.destination,
                target: AnnounceTarget::AllInterfaces,
                app_data: AnnounceAppData::Registered,
            }))
            .is_some());
        if let Ok(Some(Event::Announce(hash, source))) =
            tokio::time::timeout(Duration::from_millis(60), local.events.recv()).await
        {
            if hash == remote.destination && source == interface {
                return;
            }
        }
    }
}

async fn establish(local: &Side, remote: &mut Side) -> LinkId {
    let link = local
        .node
        .establish_link(remote.destination)
        .await
        .expect("establish link");
    local
        .node
        .identify(link, local.identity)
        .await
        .expect("send identity");
    loop {
        if remote.events.recv().await.expect("peer event stream")
            == Event::Identified(link, local.identity)
        {
            break;
        }
    }
    link
}

async fn transmit(side: &mut Side, link: LinkId, id: u8, frame: &[u8]) -> bool {
    let result = side
        .node
        .request_with_options(
            link,
            RequestEndpointId::of(CHAT_PATH),
            frame,
            RequestOptions {
                response_timeout: RequestResponseTimeout::Exact(DurationMillis(550)),
                maximum_response_bytes: ByteLimit::Maximum(2),
            },
        )
        .await;
    match result {
        Ok((receipt, _)) => {
            side.outbox
                .accept(id, &receipt)
                .expect("matching application receipt");
            true
        }
        Err(SendError::Failed(SendRequestFailure::Timeout)) => {
            side.outbox.unconfirmed(id);
            false
        }
        Err(other) => panic!("unexpected transport failure: {other:?}"),
    }
}

async fn connected_server_peer(side: &Side) -> InterfaceId {
    loop {
        if let Some(status) = side.node.interfaces().into_iter().find(|i| {
            i.id.kind() == Some(InterfaceKind::TcpServerPeer)
                && i.connection == ConnectionState::Connected
        }) {
            return status.id;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn exercise() {
    let a_secret = secret().unwrap();
    let b_secret = secret().unwrap();
    let a_identity = InMemoryNodeIdentity::from_secret_key_bytes(&a_secret).identity_hash();
    let b_identity = InMemoryNodeIdentity::from_secret_key_bytes(&b_secret).identity_hash();
    let make = |secret, identity, expected, withhold| {
        let destination = PreConfiguredDestination::Single {
            identity: secret,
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
        let hash = destination.destination_hash().unwrap();
        let (send, recv) = mpsc::channel(16);
        let inbox = Arc::new(Mutex::new(Inbox::default()));
        let node = PrnsNode::new(PrnsNodeRecipe {
            transport_identity: None,
            remote_control: management().unwrap(),
            pre_configured_destinations: [destination],
            app_state: PeerInbox {
                expected,
                accepted: inbox.clone(),
                withhold_on_first_admission: withhold,
                events: send,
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
            events: recv,
            inbox,
            outbox: Outbox::default(),
        };
        (node, side)
    };
    let (a, mut alice) = make(a_secret, a_identity, b_identity, None);
    let (b, mut bob) = make(b_secret, b_identity, a_identity, Some(LOST_RECEIPT_ID));
    let server = TcpServer::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let address = server.local_addr().unwrap();
    let _server = bob.node.supervise(server);
    let a_client = alice
        .node
        .attach(TcpClientInterface::new(address.to_string()));
    let scenario = async {
        let b_child = connected_server_peer(&bob).await;
        discover(&alice, &mut bob, b_child).await;
        discover(&bob, &mut alice, a_client.id()).await;
        let a_link = establish(&alice, &mut bob).await;
        let b_link = establish(&bob, &mut alice).await;
        assert_ne!(a_link, b_link);
        let (aid, a1) = alice.outbox.queue("Alice initiates 🟦").unwrap();
        let (bid, b1) = bob.outbox.queue("Bob independently initiates 🟩").unwrap();
        assert_eq!((aid, bid), (1, 1));
        let (a_received, b_received) = tokio::join!(
            transmit(&mut alice, a_link, aid, &a1),
            transmit(&mut bob, b_link, bid, &b1)
        );
        assert!(a_received && b_received);
        assert_eq!(
            bob.inbox.lock().unwrap().text(aid),
            Some("Alice initiates 🟦".as_bytes())
        );
        assert_eq!(
            alice.inbox.lock().unwrap().text(bid),
            Some("Bob independently initiates 🟩".as_bytes())
        );
        println!("A→B and B→A: independent PRNS links, exact text, application receipts");

        let (id, frame) = alice
            .outbox
            .queue("Accepted even if the reply is lost 👋")
            .unwrap();
        assert_eq!(id, LOST_RECEIPT_ID);
        assert!(!transmit(&mut alice, a_link, id, &frame).await);
        assert_eq!(alice.outbox.status(id), Some(Status::Unconfirmed));
        assert_eq!(bob.inbox.lock().unwrap().count(), 2);
        assert_eq!(
            bob.inbox.lock().unwrap().text(id),
            Some("Accepted even if the reply is lost 👋".as_bytes())
        );
        println!("B admitted ID 2, withheld application receipt; A observed PRNS request timeout and kept it unconfirmed");

        let old_client = a_client.id();
        a_client.teardown();
        while alice.node.interfaces().iter().any(|i| i.id == old_client)
            || bob
                .node
                .interfaces()
                .iter()
                .any(|i| i.id == b_child && i.connection.is_online())
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let new_client = alice.node.attach(TcpClientInterface::new_with_id(
            InterfaceId::from_channel_tag(InterfaceKind::TcpClient, b"axon-reconnect-fixture"),
            address.to_string(),
            BitrateBps::guess(1_000_000),
            ReconnectPolicy::STANDARD,
        ));
        assert_ne!(old_client, new_client.id());
        let new_b_child = connected_server_peer(&bob).await;
        assert_ne!(b_child, new_b_child);
        discover(&bob, &mut alice, new_client.id()).await;
        let retry_link = establish(&alice, &mut bob).await;
        assert_ne!(a_link, retry_link);
        let retry = alice.outbox.retry(id).unwrap();
        assert_eq!(retry, frame);
        assert!(transmit(&mut alice, retry_link, id, &retry).await);
        assert_eq!(alice.outbox.status(id), Some(Status::Accepted));
        assert_eq!(bob.inbox.lock().unwrap().count(), 2);
        println!(
            "TCP detached/reconnected, fresh PRNS link; same ID confirmed, no duplicate inbox row"
        );

        // Bob, the listening side, can still initiate on the replacement TCP path.
        discover(&alice, &mut bob, new_b_child).await;
        let renewed_reverse_link = establish(&bob, &mut alice).await;
        assert_ne!(b_link, renewed_reverse_link);
        let (next_bid, b2) = bob
            .outbox
            .queue("Bob sends again after reconnect 🟩")
            .unwrap();
        assert!(transmit(&mut bob, renewed_reverse_link, next_bid, &b2).await);
        assert_eq!(
            alice.inbox.lock().unwrap().text(next_bid),
            Some("Bob sends again after reconnect 🟩".as_bytes())
        );
        println!("B independently initiated again over the new TCP path");
    };
    tokio::select! {
        result = tokio::time::timeout(Duration::from_secs(10), scenario) => result.expect("peer exercise deadline"),
        _ = a.run() => panic!("A stopped early"),
        _ = b.run() => panic!("B stopped early"),
    }
}

#[test]
fn independent_prns_peers_retry_lost_application_receipt_after_tcp_reconnect() {
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(exercise());
        })
        .unwrap()
        .join()
        .unwrap();
}
