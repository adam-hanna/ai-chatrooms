//! The network of the phone on `iroh` (`IrohNetwork`), on 127.0.0.1 only:
//! no relay, no lookup service and no other address (issue 1.2;
//! `docs/design-phone.md`, sections 7 and 10). The computer is a plain
//! `iroh` endpoint in the test. Each step has a time limit.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "A test fails with a panic; the lints of the crate are for its code."
)]

mod common;

use std::net::SocketAddr;
use std::sync::Arc;

use aichatrooms_remote::client::{
    EndpointPlan, IrohNetwork, Link, LinkConfig, LinkEvent, PairError, SystemClock, begin_pairing,
    pairing_secret_key,
};
use aichatrooms_remote::identity;
use aichatrooms_remote::paired::PairedList;
use aichatrooms_remote::pairing::{PairFromComputer, PairFromPhone, PairRefusal, PairingText};
use aichatrooms_remote::view::{LinkState, Reason};
use aichatrooms_remote::wire::{
    self, CALL_FRAME_MAX, CONTROL_FRAME_MAX, Call, CloseCode, FromComputer, FromPhone,
    PAIR_FRAME_MAX, PROTOCOL, PUSH_FRAME_MAX, Push, REPLY_FRAME_MAX, Reply,
};
use common::{COMPUTER_APP, PHONE_APP, guard};
use iroh::endpoint::VarInt;
use serde_json::json;

/// The computer: an endpoint on 127.0.0.1 with no relay and no lookup.
async fn computer_endpoint() -> (iroh::Endpoint, SocketAddr) {
    let endpoint = iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
        .secret_key(iroh::SecretKey::from_bytes(&[42; 32]))
        .alpns(vec![wire::REMOTE_ALPN.to_vec(), wire::PAIR_ALPN.to_vec()])
        .relay_mode(iroh::RelayMode::Disabled)
        .clear_ip_transports()
        .bind_addr(SocketAddr::from(([127, 0, 0, 1], 0)))
        .unwrap()
        .bind()
        .await
        .unwrap();
    let addr = endpoint
        .bound_sockets()
        .into_iter()
        .find(SocketAddr::is_ipv4)
        .unwrap();
    assert!(addr.ip().is_loopback(), "{addr}");
    (endpoint, addr)
}

/// The network of a phone with a new device key, on 127.0.0.1.
async fn phone(computer: SocketAddr) -> (Arc<IrohNetwork>, [u8; 32]) {
    let (store, public) = common::device_key();
    let (key, _) = identity::load_or_make_device_key(&store).unwrap();
    let net = IrohNetwork::bind(&key, EndpointPlan::loopback(computer), Arc::new(|| true))
        .await
        .unwrap();
    (Arc::new(net), public)
}

async fn accept(endpoint: &iroh::Endpoint) -> iroh::endpoint::Connection {
    let incoming = guard("a connection", endpoint.accept()).await.unwrap();
    guard("the handshake", incoming.into_future())
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_session_and_a_close_code_of_the_computer_reach_the_phone_over_iroh() {
    let (computer, addr) = computer_endpoint().await;
    let (net, device) = phone(addr).await;
    let side = computer.clone();
    let script = tokio::spawn(async move {
        let conn = accept(&side).await;
        assert_eq!(conn.alpn(), wire::REMOTE_ALPN);
        assert_eq!(*conn.remote_id().as_bytes(), device, "the device key");
        let (mut control, mut hello_stream) = conn.accept_bi().await.unwrap();
        let hello: FromPhone = wire::read_frame(&mut hello_stream, CONTROL_FRAME_MAX)
            .await
            .unwrap();
        wire::write_frame(
            &mut control,
            &FromComputer::Welcome {
                protocol: PROTOCOL,
                app_version: COMPUTER_APP.to_owned(),
                computer_name: "Desk".to_owned(),
                boot_id: "boot-1".to_owned(),
            },
            CONTROL_FRAME_MAX,
        )
        .await
        .unwrap();
        // The one event stream: the phone permits exactly one.
        let mut events = conn.open_uni().await.unwrap();
        wire::write_frame(
            &mut events,
            &Push::Event {
                seq: 1,
                name: "room://changed".into(),
                payload: json!({}),
            },
            PUSH_FRAME_MAX,
        )
        .await
        .unwrap();
        // The phone permits no bidirectional stream and no second
        // unidirectional stream from the computer (design 7.1): each open
        // waits for a credit that never comes. A short real wait; a stream
        // that the limits permit opens with no network step at all.
        let short = std::time::Duration::from_millis(300);
        assert!(
            tokio::time::timeout(short, conn.open_bi()).await.is_err(),
            "the computer opened a bidirectional stream"
        );
        assert!(
            tokio::time::timeout(short, conn.open_uni()).await.is_err(),
            "the computer opened a second unidirectional stream"
        );
        // One call.
        let (mut send, mut recv) = conn.accept_bi().await.unwrap();
        let call: Call = wire::read_frame(&mut recv, CALL_FRAME_MAX).await.unwrap();
        wire::write_frame(
            &mut send,
            &Reply::Done {
                value: json!("rooms"),
            },
            REPLY_FRAME_MAX,
        )
        .await
        .unwrap();
        send.finish().unwrap();
        // The computer removed this phone.
        let (mut send, mut recv) = conn.accept_bi().await.unwrap();
        let _: Call = wire::read_frame(&mut recv, CALL_FRAME_MAX).await.unwrap();
        conn.close(VarInt::from_u32(CloseCode::NotPaired.code()), b"");
        let _ = send.finish();
        (hello, call)
    });
    let (link, mut events) = Link::start(
        LinkConfig {
            computer: *computer.id().as_bytes(),
            relay: None,
            app_version: PHONE_APP.to_owned(),
        },
        net.clone(),
        Arc::new(SystemClock),
    );
    let welcome = guard("the Welcome event", events.recv()).await.unwrap();
    assert!(matches!(
        welcome,
        LinkEvent::Welcome {
            restarted: false,
            ..
        }
    ));
    assert_eq!(
        *link.state().borrow(),
        LinkState::Connected { relayed: false }
    );
    assert_eq!(link.relay(), None);
    let event = guard("an event", events.recv()).await.unwrap();
    assert!(matches!(event, LinkEvent::Push(Push::Event { seq: 1, .. })));

    let args = json!({});
    let read = aichatrooms_remote::surface::COMMANDS
        .iter()
        .find(|rule| {
            rule.phone()
                && rule.effect == aichatrooms_remote::surface::Effect::Read
                && !aichatrooms_remote::client::OWN_LIMIT_READS.contains(&rule.name)
                && !aichatrooms_remote::surface::needs_proof(rule.name, &args)
        })
        .unwrap()
        .name;
    let request = aichatrooms_remote::client::CallRequest::new(read, args.clone()).unwrap();
    assert_eq!(
        guard("a read", link.call(request)).await,
        Ok(json!("rooms"))
    );
    // The close code and its reason reach `reason_for`.
    let request = aichatrooms_remote::client::CallRequest::new(read, args).unwrap();
    let _ = guard("a read at the close", link.call(request)).await;
    let mut state = link.state();
    let stopped = guard(
        "stopped",
        state.wait_for(|state| matches!(state, LinkState::Stopped { .. })),
    )
    .await
    .unwrap()
    .clone();
    assert_eq!(
        stopped,
        LinkState::Stopped {
            reason: Reason::NotPaired
        }
    );
    let (hello, call) = guard("the computer", script).await.unwrap();
    assert_eq!(
        hello,
        FromPhone::Hello {
            protocol: PROTOCOL,
            app_version: PHONE_APP.to_owned()
        }
    );
    assert_eq!(call.command, read);
    guard("the stop", link.stop()).await;
    assert_eq!(link.live_tasks(), 0);
    guard("the phone endpoint", net.close()).await;
    guard("the computer endpoint", computer.close()).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_version_close_on_the_hello_gives_its_reason_bytes_to_the_phone_over_iroh() {
    let (computer, addr) = computer_endpoint().await;
    let (net, _device) = phone(addr).await;
    let side = computer.clone();
    let script = tokio::spawn(async move {
        let conn = accept(&side).await;
        let (_send, mut recv) = conn.accept_bi().await.unwrap();
        let _: FromPhone = wire::read_frame(&mut recv, CONTROL_FRAME_MAX)
            .await
            .unwrap();
        // The computer is older: it speaks only protocols below this phone.
        let reason = serde_json::to_vec(&wire::ComputerVersion {
            oldest_protocol: 0,
            protocol: PROTOCOL - 1,
            app_version: "0.1.0".to_owned(),
        })
        .unwrap();
        conn.close(VarInt::from_u32(CloseCode::Version.code()), &reason);
        guard("the close", conn.closed()).await;
    });
    let (link, _events) = Link::start(
        LinkConfig {
            computer: *computer.id().as_bytes(),
            relay: None,
            app_version: PHONE_APP.to_owned(),
        },
        net.clone(),
        Arc::new(SystemClock),
    );
    let mut state = link.state();
    let stopped = guard(
        "stopped",
        state.wait_for(|state| matches!(state, LinkState::Stopped { .. })),
    )
    .await
    .unwrap()
    .clone();
    assert_eq!(
        stopped,
        LinkState::Stopped {
            reason: Reason::Version {
                side: aichatrooms_remote::view::UpdateSide::Computer
            }
        }
    );
    guard("the computer", script).await.unwrap();
    guard("the stop", link.stop()).await;
    guard("the phone endpoint", net.close()).await;
    guard("the computer endpoint", computer.close()).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pairing_endpoint_binds_with_the_pairing_key_and_closes_over_iroh() {
    let (computer, addr) = computer_endpoint().await;
    let (net, device) = phone(addr).await;
    let text = PairingText {
        computer: *computer.id().as_bytes(),
        secret: [5; 32],
        relay: None,
        computer_name: Some("Desk".to_owned()),
    };
    let pairing_public = *pairing_secret_key(&text).unwrap().public().as_bytes();
    assert_ne!(pairing_public, device);
    let side = computer.clone();
    let script = tokio::spawn(async move {
        let conn = accept(&side).await;
        assert_eq!(conn.alpn(), wire::PAIR_ALPN);
        let remote = *conn.remote_id().as_bytes();
        let (mut send, mut recv) = conn.accept_bi().await.unwrap();
        let hello: PairFromPhone = wire::read_frame(&mut recv, PAIR_FRAME_MAX).await.unwrap();
        wire::write_frame(
            &mut send,
            &PairFromComputer::Refused {
                reason: PairRefusal::CodeUsed,
            },
            PAIR_FRAME_MAX,
        )
        .await
        .unwrap();
        send.finish().unwrap();
        // The phone closes the pairing connection after the answer.
        let ended = guard("the close of the phone", conn.closed()).await;
        (remote, hello, ended)
    });
    let dir = tempfile::tempdir().unwrap();
    let list = PairedList::in_dir(dir.path());
    let result = guard(
        "the pairing",
        begin_pairing(
            &*net,
            &SystemClock,
            &list,
            &text.to_text(),
            "Phone",
            PHONE_APP,
        ),
    )
    .await;
    assert_eq!(result.unwrap_err(), PairError::Reason(Reason::CodeUsed));
    let (remote, hello, ended) = guard("the computer", script).await.unwrap();
    assert_eq!(
        remote, pairing_public,
        "the pairing key, not the device key"
    );
    let PairFromPhone::Hello { device_key, .. } = hello;
    assert_eq!(device_key, aichatrooms_remote::hex::encode(&device));
    assert!(
        matches!(ended, iroh::endpoint::ConnectionError::ApplicationClosed(_)),
        "{ended:?}"
    );
    assert!(list.read().unwrap().computers.is_empty());
    guard("the phone endpoint", net.close()).await;
    guard("the computer endpoint", computer.close()).await;
}
