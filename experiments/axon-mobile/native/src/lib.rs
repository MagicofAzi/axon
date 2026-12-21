//! Local fixture only. One fresh PRNS client and one synthetic responder per call.

use personal_rns::identity::{in_memory::InMemoryNodeIdentity, IdentityHash, IdentitySigner};
use personal_rns::prelude::*;
use personal_rns::units::ByteLimit;
use std::{cell::Cell, net::Ipv4Addr, sync::Mutex, time::Duration};
use tokio::sync::mpsc;

pub(crate) const LIMIT: usize = 160;
const DEADLINE: Duration = Duration::from_secs(10);
const RESPONSE: &str = "Hello from the synthetic PRNS peer 👋";
const ENDPOINT: &str = "/axon/lab/v1";
static SESSION: Mutex<()> = Mutex::new(());

#[repr(i32)]
#[derive(Debug, Eq, PartialEq)]
pub(crate) enum Failure {
    Invalid = -1,
    Deadline = -2,
    Unconfirmed = -3,
    Internal = -4,
    Full = -5,
    Storage = -6,
}

pub(crate) fn valid_text(bytes: &[u8]) -> bool {
    bytes.len() <= LIMIT && std::str::from_utf8(bytes).is_ok_and(|s| !s.trim().is_empty())
}

struct Inbox {
    expected: IdentityHash,
    identified: mpsc::Sender<()>,
    observed: mpsc::Sender<Vec<u8>>,
    accepted: Cell<bool>,
}

struct ReceiveText;
impl RequestEndpoint<Inbox> for ReceiveText {
    const ENDPOINT_ID: &'static str = ENDPOINT;
    const POLICY: RequestEndpointPolicy = RequestEndpointPolicy::RequireIdentified;

    async fn handle(
        mut context: RequestContext<'_, Inbox>,
        _: &impl PrnsNodeApi,
    ) -> Result<(), Decline> {
        if context.requester != Some(context.state.expected)
            || context.state.accepted.get()
            || !valid_text(context.data)
        {
            return Err(Decline::Ignore);
        }
        // Only queue the reply after the receiving application has accepted the exact text in RAM.
        context
            .state
            .observed
            .try_send(context.data.to_vec())
            .map_err(|_| Decline::Ignore)?;
        context.state.accepted.set(true);
        context.respond(RESPONSE.as_bytes())
    }
}

fn destination(
    secret: Zeroizing<[u8; IDENTITY_SECRET_KEY_LEN]>,
    serve: ServeMyRequestEndpoints,
) -> PreConfiguredDestination<'static> {
    PreConfiguredDestination::Single {
        identity: secret,
        app_name: "axon-lab",
        aspects: &["chat"],
        announce_app_data: b"",
        proof: ProofStrategy::ProveAll,
        link_requests: LinkRequestPolicy::AcceptAll,
        ratchet: RatchetPolicy::NoRatchets,
        resource_strategy: ResourceStrategy::AcceptNone,
        maximum_request_bytes: ByteLimit::Maximum(LIMIT as u64),
        request_endpoints: serve,
    }
}

pub(crate) fn secret() -> Result<Zeroizing<[u8; IDENTITY_SECRET_KEY_LEN]>, Failure> {
    try_generate_identity_secret().map_err(|_| Failure::Internal)
}

pub(crate) fn management() -> Result<RemoteControlNodeSetup<'static>, Failure> {
    let identity_secrets = RemoteControlNodeIdentitySecrets::new(
        RemoteControlControllerIdentitySecret::from(
            personal_rns::identity::vault::IdentitySecretKey::new(*secret()?),
        ),
        RemoteControlTargetIdentitySecret::from(
            personal_rns::identity::vault::IdentitySecretKey::new(*secret()?),
        ),
    )
    .map_err(|_| Failure::Internal)?;
    Ok(RemoteControlService::new(
        identity_secrets,
        RemoteControlInitialControllerGrants::Nobody,
        RemoteControlSelfAnnouncement::Unavailable,
    )
    .into())
}

async fn exchange(text: &[u8]) -> Result<Vec<u8>, Failure> {
    let server = TcpServer::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .map_err(|_| Failure::Unconfirmed)?;
    let server_addr = server.local_addr().map_err(|_| Failure::Unconfirmed)?;
    let a_secret = secret()?;
    let a_identity = InMemoryNodeIdentity::from_secret_key_bytes(&a_secret).identity_hash();
    let b_destination = destination(secret()?, ServeMyRequestEndpoints::Yes);
    let b_hash = b_destination
        .destination_hash()
        .map_err(|_| Failure::Internal)?;
    let (identified, mut b_identified) = mpsc::channel(1);
    let (observed, mut b_observed) = mpsc::channel(1);
    let b = PrnsNode::new(PrnsNodeRecipe {
        transport_identity: None,
        remote_control: management()?,
        pre_configured_destinations: [b_destination],
        app_state: Inbox {
            expected: a_identity,
            identified,
            observed,
            accepted: Cell::new(false),
        },
        storage: GrowableHeap,
        request_endpoints: request_endpoints![ReceiveText],
        on_event: |event, state| {
            if let PrnsEvent::Diagnostic(Diagnostic::PeerIdentified { identity, .. }) = event {
                if identity == state.expected {
                    let _ = state.identified.try_send(());
                }
            }
        },
        interfaces: ManuallyAttached,
        persistence: NoPersistence,
    });
    let b_handle = b.handle();
    let _server = b_handle.supervise(server);

    let (announced, mut a_announced) = mpsc::channel(1);
    let a = PrnsNode::new(PrnsNodeRecipe {
        transport_identity: None,
        remote_control: management()?,
        pre_configured_destinations: [destination(a_secret, ServeMyRequestEndpoints::No)],
        app_state: (),
        storage: GrowableHeap,
        request_endpoints: request_endpoints![],
        on_event: move |event, _| {
            if let PrnsEvent::Diagnostic(Diagnostic::AnnounceHeard {
                destination,
                source_interface,
                ..
            }) = event
            {
                if destination == b_hash
                    && source_interface.kind() == Some(InterfaceKind::TcpClient)
                {
                    let _ = announced.try_send(());
                }
            }
        },
        interfaces: move |node: &PrnsNodeHandle| {
            node.attach(TcpClientInterface::new(server_addr.to_string()));
        },
        persistence: NoPersistence,
    });
    let a_handle = a.handle();
    let announce = async {
        let mut ticker = tokio::time::interval(Duration::from_millis(200));
        loop {
            ticker.tick().await;
            if b_handle
                .issue(PrnsCommand::AnnounceNow(AnnounceNow {
                    destination: b_hash,
                    target: AnnounceTarget::AllInterfaces,
                    app_data: AnnounceAppData::Registered,
                }))
                .is_none()
            {
                return Err(Failure::Unconfirmed);
            }
        }
    };
    let round_trip = async {
        a_announced.recv().await.ok_or(Failure::Unconfirmed)?;
        let link = a_handle
            .establish_link(b_hash)
            .await
            .map_err(|_| Failure::Unconfirmed)?;
        a_handle
            .identify(link, a_identity)
            .await
            .map_err(|_| Failure::Unconfirmed)?;
        b_identified.recv().await.ok_or(Failure::Unconfirmed)?;
        let (response, _) = a_handle
            .request(link, RequestEndpointId::of(ENDPOINT), text)
            .await
            .map_err(|_| Failure::Unconfirmed)?;
        if b_observed.try_recv().as_deref() != Ok(text)
            || response.as_slice() != RESPONSE.as_bytes()
        {
            return Err(Failure::Unconfirmed);
        }
        Ok(response.as_slice().to_vec())
    };
    tokio::select! {
        result = round_trip => result,
        result = announce => result,
        _ = a.run() => Err(Failure::Unconfirmed),
        _ = b.run() => Err(Failure::Unconfirmed),
    }
}

fn run_fixture(text: Vec<u8>) -> Result<Vec<u8>, Failure> {
    // Do not rely on the platform caller's thread stack for the PRNS engine.
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|_| Failure::Internal)?;
            runtime.block_on(async {
                tokio::time::timeout(DEADLINE, exchange(&text))
                    .await
                    .map_err(|_| Failure::Deadline)?
            })
        })
        .map_err(|_| Failure::Internal)?
        .join()
        .map_err(|_| Failure::Internal)?
}

/// # Safety
/// The bounded input and output ranges must reference live, non-overlapping caller buffers.
#[no_mangle]
pub unsafe extern "C" fn axon_lab_exchange(
    text: *const u8,
    text_len: usize,
    reply: *mut u8,
    reply_cap: usize,
) -> i32 {
    if text.is_null()
        || reply.is_null()
        || !(1..=LIMIT).contains(&text_len)
        || reply_cap < RESPONSE.len()
    {
        return Failure::Invalid as i32;
    }
    // SAFETY: caller guarantees the live input range, whose length is checked above.
    let text = unsafe { std::slice::from_raw_parts(text, text_len) };
    if !valid_text(text) {
        return Failure::Invalid as i32;
    }
    // A recreated UI must not start another pair while its old call finishes.
    let Ok(_session) = SESSION.try_lock() else {
        return Failure::Unconfirmed as i32;
    };
    match run_fixture(text.to_vec()) {
        Ok(received) => {
            // SAFETY: caller guarantees the destination is writable; exchange checks exact reply.
            unsafe {
                std::ptr::copy_nonoverlapping(received.as_ptr(), reply, received.len());
            }
            received.len() as i32
        }
        Err(failure) => failure as i32,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ffi_rejects_invalid_inputs_without_writing_output() {
        let mut out = [0xA5; LIMIT];
        for bad in [b" ".as_slice(), &[0xff], &[b'a'; LIMIT + 1], &[]] {
            assert_eq!(
                unsafe { axon_lab_exchange(bad.as_ptr(), bad.len(), out.as_mut_ptr(), out.len()) },
                -1
            );
            assert_eq!(out, [0xA5; LIMIT]);
        }
        let text = b"a";
        assert_eq!(
            unsafe { axon_lab_exchange(text.as_ptr(), text.len(), out.as_mut_ptr(), 1) },
            -1
        );
        assert_eq!(out, [0xA5; LIMIT]);
    }

    #[test]
    fn ffi_round_trips_synthetic_text_over_prns() {
        let text = "Synthetic Axon text → PRNS 👋".as_bytes();
        let mut out = [0xA5; LIMIT];
        let got =
            unsafe { axon_lab_exchange(text.as_ptr(), text.len(), out.as_mut_ptr(), out.len()) };
        assert_eq!(got, RESPONSE.len() as i32);
        assert_eq!(&out[..got as usize], RESPONSE.as_bytes());
        assert_eq!(&out[got as usize..], &[0xA5; LIMIT - RESPONSE.len()]);
    }
}

pub mod peer_chat;
#[cfg(test)]
mod peer_chat_prns;
pub mod peer_node;

mod journal;
mod ble;
mod nearby;
pub mod room;
mod session;

mod mobile_peer;
